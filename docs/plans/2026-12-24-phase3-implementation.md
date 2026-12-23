# Phase 3 Implementation Plan — Git Canvas + Real-time State Integration

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** A Tauri 2 + React/TS/Vite desktop app that opens a repo, renders the git commit graph + worktrees/lanes on a pan/zoomable canvas, streams engine events and live PTY output over a WebSocket, and hosts conversations/runs in an embedded xterm terminal.

**Architecture:** Engine gains a loopback WebSocket gateway (`GET /ws`) multiplexing event push (replay + broadcast) and per-run PTY output/input/resize, plus lane-display and profile-list RPCs. Frontend `apps/web` consumes only `PlatformBridge` (HTTP JSON-RPC + WS); canvas layout is pure TS (`canvas/layout.ts`); Zustand stores apply events strictly by `seq` with gap→resync. `apps/desktop/src-tauri` is a thin Tauri 2 shell providing engine connection info + native folder picker.

**Tech Stack:** Rust (axum 0.7 `ws`, tokio broadcast, base64), React 19, TypeScript 7, Vite 8, Zustand 5, @xterm/xterm 6, Vitest 5 + jsdom, Tauri 2 (CLI 2.13, `@tauri-apps/plugin-dialog`), pnpm workspace.

**Spec:** `docs/MVP_SCOPE.md` §Phase 3, `docs/DOMAIN_MODEL.md` §2.1–2.5/2.6–2.7, `docs/EVENT_SPEC.md` §2/§3/§7, `docs/GIT_ENGINE_SPEC.md` §7/§9, `docs/superpowers/specs/2026-12-23-basaka-design.md` §9/§13.

## Global Constraints

- Worktree root: `F:/kakuns开源项目/Basaka/.worktrees/phase3` (branch `feat/phase3-canvas`, base `25a20cb`).
- Every shell command running cargo: `export RUSTUP_HOME=/d/Rust/.rustup CARGO_HOME=/d/Rust/.cargo`.
- Node 26 / pnpm 11 available; npm registry is already npmmirror (`https://registry.npmmirror.com`). Use pnpm workspace at repo root; commit `pnpm-lock.yaml`.
- Rust edition 2021; ASCII-only source; comments only where non-obvious; mark unverified assumptions `[pending verification]`.
- Engine is the single source of truth: frontend never computes git results or invents agent state; only layout/display is computed client-side (DOMAIN_MODEL I8).
- UI core code (`apps/web/src/**` except `bridge/DesktopBridge.ts` and `bridge/selectBridge.ts`) MUST NOT import `@tauri-apps/*`.
- Security: WS binds loopback only, validates Host/Origin like existing endpoints, authenticates with engine bearer token (`?token=` query param or `Authorization: Bearer`). Never put token in logs/events.
- Event envelope wire shape is `basaka_core::event::EventEnvelope` as serialized by existing `events.subscribe` RPC; seq is globally monotonic; client applies strictly by seq.
- PTY bytes travel base64 in JSON text frames (never in event log). `session.output` events stay as-is (throttled excerpts).
- No new git write operations, no merge UI (Phase 4), no Codex, no multi-repo.
- Existing 312 Rust tests must stay green; new tests required for every task.
- Commit per task with `Co-Authored-By: Claude Opus 5 <noreply@anthropic.com>`; do not push.
- Test-only fixture agent: `crates/basaka-engine/tests/support/fake_agent.rs` (`basaka-fixture-agent` binary; `FAKE_AGENT_MODE=interactive` echoes `ping` → `PONG`, `quit` exits). Never invoke real `claude` in Phase 3 tests.

## Review Focus

- **WS reconnect mid-burst**: client disconnects while engine appends events; reconnect with `since_seq=lastSeq` must replay the gap exactly once, no duplicates, no drop (tested in Task 2 Rust WS + Task 3/5 TS + Task 8 E2E).
- **PTY snapshot/follow race**: output emitted between `run.follow` snapshot and first chunk must not be lost or duplicated; `end_offset` monotonic ordering (Task 2 + Task 7 `TerminalController`).
- **Non-UTF-8 / split multibyte PTY bytes**: base64 transport preserves raw bytes; xterm receives decoded `Uint8Array`, no `String.fromCharCode` corruption for >0xFF (Task 2 + Task 3 + Task 7).
- **Branchy graphs**: fork/merge/octopus and multiple worktrees on the same commit must lay out without overlapping columns or dropping edges (Task 4).
- **Stale UI on engine restart / repo switch**: `resync_required` and `repo.open` to a different repo must reset stores and re-subscribe from the new `latest_seq` (Task 5 + Task 8).

---

### Task 1: Engine lane-display RPCs, `lanes.list`, `profiles.list`

**Files:**
- Modify: `crates/basaka-engine/src/service.rs` (add `lanes_list`)
- Modify: `crates/basaka-engine/src/runs.rs` (add `ProfileSummary`, `RunManager::list_profiles`)
- Modify: `crates/basaka-engine/src/server.rs` (dispatch arms)
- Create: `crates/basaka-engine/tests/phase3_rpc.rs`

**Interfaces:**
- Consumes: `basaka_core::lane::{derive_lanes, Lane, LaneDisplayConfig}`, `EventStore::lane_display_configs(repo_id)`, `EventStore::set_lane_display(repo_id, &config)`, `EventStore::clear_lane_display(repo_id, key)` (see `store.rs:705-745`), existing `RepoService::refs_list/worktree_list`, `RunManagerConfig.profiles`.
- Produces:
  - `RepoService::lanes_list(&self) -> Result<Vec<Lane>>`
  - `RunManager::list_profiles(&self) -> Vec<ProfileSummary>` where `pub struct ProfileSummary { pub id: String, pub provider_id: String, pub model: Option<String>, pub isolation: Option<IsolationMode>, pub is_default: bool }` (Serialize, snake_case; NO env values).
  - RPC `lanes.list {}` → `Lane[]`; `lane.display_set { key, title?, color?, order?, hidden }` → `LaneDisplayConfig`; `lane.display_clear { key }` → `{ "cleared": true }`; `profiles.list {}` → `ProfileSummary[]`.
  - `lane.display_set` request struct fields: `key: String`, `title: Option<String>`, `color: Option<String>`, `order: Option<i32>`, `#[serde(default)] hidden: bool`; missing optional fields mean "clear that override" (store as NULL).

- [ ] **Step 1: Write failing RPC tests** in `crates/basaka-engine/tests/phase3_rpc.rs` using `mod common;` (see `tests/phase2_rpc.rs` for `start_server` + `http_request` harness pattern):
  - open a `TestRepo` with main + branch `feat/x` and one extra worktree; assert `lanes.list` returns a `wt:<id>+ref:refs/heads/main` lane first and `wt:<id>+ref:refs/heads/feat/x` lane with `tip_oid` = branch tip;
  - `lane.display_set` with `{key, color:"#ff8800", order:1, hidden:true}` → returned config echoed; subsequent `lanes.list` shows that lane `display.color == "#ff8800"` and `display.hidden == true` and ordered before unconfigured lanes;
  - `lane.display_clear` removes override; `lanes.list` shows `display.hidden == false`;
  - `profiles.list` returns exactly `[{ id: "claude-default", provider_id: "claude", model: null, isolation: null, is_default: true }]` and serialized result contains no env keys.
- [ ] **Step 2: Run tests, confirm fail** (`cargo test -p basaka-engine --test phase3_rpc` → UNKNOWN_METHOD / compile error).
- [ ] **Step 3: Implement** `lanes_list` as `refs_list` + `worktree_list` + `store().lane_display_configs(self.repo_id())` → `derive_lanes(self.repo_id(), &worktrees, &refs, &configs)`; add the four dispatch arms (all use `require_service` + `check_repo_id`). `lane.display_set` validates `key` non-empty.
- [ ] **Step 4: Run `cargo test -p basaka-engine --test phase3_rpc` and full `cargo test --workspace -j 4`; all green.**
- [ ] **Step 5: Commit** `feat(engine): add lanes.list, lane display and profiles.list RPCs`.

---

### Task 2: Engine WebSocket gateway (`/ws`) + live run output streaming

**Files:**
- Modify: `Cargo.toml` (`axum = { version = "0.7", features = ["ws"] }`; add `base64 = "0.22"` to workspace deps), `crates/basaka-engine/Cargo.toml` (add `base64`, dev-dep `tokio-tungstenite = "0.24"`, `futures-util = "0.3"`)
- Modify: `crates/basaka-engine/src/runs.rs` (output broadcast, `output_total_bytes`)
- Create: `crates/basaka-engine/src/ws.rs`
- Modify: `crates/basaka-engine/src/lib.rs` (`pub mod ws;` and re-exports), `crates/basaka-engine/src/server.rs` (route `.route("/ws", get(crate::ws::ws_handler))`, pass `port`/state)
- Create: `crates/basaka-engine/tests/phase3_ws.rs`

**Interfaces:**
- Produces (engine):
  - `pub struct RunOutputChunk { pub run_id: String, pub end_offset: u64, pub bytes: Vec<u8> }`
  - `RunManager::subscribe_output(&self) -> tokio::sync::broadcast::Receiver<RunOutputChunk>` (channel capacity 1024, created in `RunManager` `Inner`).
  - `AttachResult` gains `#[serde(default)] pub output_total_bytes: u64` (live: cumulative bytes observed by `on_output`; finished: `OutputRing::snapshot().total_bytes`).
  - `ws.rs` public items: `pub async fn ws_handler(State<Arc<AppState>>, ...)` — if `AppState` is private, move handler wiring into `server.rs` and keep protocol types/helpers in `ws.rs` (e.g. `pub(crate) mod protocol { ClientMessage, ServerMessage }` plus pure `pub(crate) fn replay_decision(since_seq: i64, first_available: Option<i64>, latest_seq: i64) -> ReplayDecision`).
- WS protocol (JSON text frames; exact field names):
  - Client→server:
    - `{"type":"subscribe","since_seq":<i64>}`
    - `{"type":"run.follow","run_id":"<id>"}` / `{"type":"run.unfollow","run_id":"<id>"}`
    - `{"type":"run.input","run_id":"<id>","text":"<utf8>","submit":<bool>}`
    - `{"type":"run.resize","run_id":"<id>","cols":<u16>,"rows":<u16>}`
    - `{"type":"ping"}`
  - Server→client:
    - `{"type":"hello","latest_seq":<i64>}` sent immediately on connect.
    - `{"type":"event","event":<EventEnvelope JSON>}`
    - `{"type":"error","code":"<CODE>","message":"<msg>"}` (codes: `INVALID_PARAMS`, `INVALID_MESSAGE`, `UNAUTHORIZED`, `RESYNC_REQUIRED`, `RUN_RESYNC_REQUIRED`, `UNKNOWN_RUN`, `INTERNAL`)
    - `RESYNC_REQUIRED` error frame MUST also carry `"latest_seq": <i64>`; `RUN_RESYNC_REQUIRED` error frame MUST also carry `"run_id": "<id>"`.
    - `{"type":"run.snapshot","run":<AttachResult JSON incl. output_total_bytes>}`
    - `{"type":"run.output","run_id":"<id>","end_offset":<u64>,"data":"<base64 standard with padding>"}`
    - `{"type":"pong"}`
  - Auth: `GET /ws?token=<engine token>` (also accept `Authorization: Bearer`); before upgrade enforce `host_allowed`/`origin_allowed` (403 on failure) and token compare in constant time (401).
  - `subscribe` semantics: subscribe the broadcast receiver BEFORE replaying `events_since(since_seq, 1000)` in a loop until exhausted; if `since_seq > 0` and the first replayed event seq != `since_seq + 1` → send `error{RESYNC_REQUIRED}` and do not start streaming; live events with `seq <= last_sent_seq` are skipped; on broadcast `Lagged` → send `error{RESYNC_REQUIRED}` and stop streaming.
  - `run.follow` semantics: subscribe output broadcast first, call `attach(run_id)`, send `run.snapshot`, then forward chunks for that run with `end_offset > snapshot.output_total_bytes`; on `Lagged` send `error{RUN_RESYNC_REQUIRED}`. `run.unfollow` stops forwarding that run. Multiple followed runs per connection allowed. `run.input`/`run.resize` delegate to existing `RunManager::input/resize`; failures send `error` (no process crash).
- [ ] **Step 1: Write failing tests** in `tests/phase3_ws.rs` (`#[tokio::test]`, `tokio_tungstenite::connect_async`):
  1. handshake: wrong token → non-101/401; missing Origin ok; `Origin: https://evil.example` → 403; valid token → hello with `latest_seq`.
  2. initial subscribe from 0 replays existing events in seq order, then a live `repo.scan` (external `git commit` in repo) pushes the new `commit.created`/`ref.updated` events on the same socket.
  3. reconnect with `since_seq = last seen` replays only events after it (no duplicates, contiguous seq).
  4. `ping` → `pong`; garbage frame → `error{INVALID_MESSAGE}` and socket stays usable.
  5. run output: start a run with fixture agent (`BASAKA_CLAUDE_BIN=env!("CARGO_BIN_EXE_basaka-fixture-agent")`, `FAKE_AGENT_MODE=interactive`), `run.follow` → `run.snapshot` with `live:true` and numeric `output_total_bytes`; `run.input {text:"ping", submit:true}` → at least one `run.output` frame whose base64-decoded bytes contain `PONG`, with strictly increasing `end_offset`; second `run.follow` for a finished/unknown run → `live:false` snapshot or `UNKNOWN_RUN` error.
  6. unit test `replay_decision`: (since_seq=0) → replay from start; (since_seq=5, first_available=5) → RESYNC_REQUIRED; (since_seq=5, first_available=6) → replay live; (since_seq=latest) → live only.
- [ ] **Step 2: Run tests, confirm fail.**
- [ ] **Step 3: Implement** `RunOutputChunk` + broadcast in `RunManager::on_output` (`st.output_total += bytes.len() as u64`, chunk `end_offset = st.output_total`, send outside lock) and `AttachResult.output_total_bytes`; implement `ws.rs` event/run tasks (tokio `select!` over ws incoming/outgoing, per-connection state, `futures_util::SinkExt`/`StreamExt`). Register route in `server.rs`.
- [ ] **Step 4: Run `cargo test -p basaka-engine --test phase3_ws`, then full `cargo test --workspace -j 4`; all green (update any `AttachResult` literal in tests).**
- [ ] **Step 5: Commit** `feat(engine): add /ws gateway with event push and live run output`.

---

### Task 3: Frontend workspace scaffold + `PlatformBridge` + `HttpBridge`

**Files:**
- Create: `pnpm-workspace.yaml`, root `package.json` (private, scripts `web:dev`, `web:build`, `web:test`, `web:typecheck`, `desktop:dev`, `desktop:build`), `.gitignore` additions (`node_modules/`, `apps/*/dist/`, `apps/desktop/src-tauri/target/`, `*.tsbuildinfo`)
- Create: `apps/web/package.json`, `tsconfig.json`, `vite.config.ts`, `vitest.config.ts`, `index.html`, `src/main.tsx`, `src/App.tsx`, `src/styles.css`
- Create: `apps/web/src/engine/types.ts` (TS mirrors of engine JSON; see Interfaces of Tasks 1–2 and existing serde shapes: `CommitInfo`, `RefEntry`, `RepositoryInfo`, `HeadState`, `WorktreeInfo`, `GraphPage`, `StatusResult`, `Lane`, `LaneDisplayConfig`, `ProfileSummary`, `Conversation`, `Run`, `SessionRecord`, `AttachResult` incl. `output_total_bytes`, `EventEnvelope` + payload interfaces, `MemoryChange`, `MemoryChanges`, `MergeGateRow`)
- Create: `apps/web/src/bridge/types.ts`, `src/bridge/HttpBridge.ts`, `src/bridge/index.ts`, `src/bridge/HttpBridge.test.ts`
- Create: `apps/web/src/engine/rpc.ts` (typed wrappers over `PlatformBridge.rpc`)

**Interfaces:**
- `apps/web/src/bridge/types.ts`:
  - `export interface EngineConnection { baseUrl: string; token: string }`
  - `export type ConnectionState = 'disconnected' | 'connecting' | 'connected' | 'reconnecting'`
  - `export interface RunOutputChunk { run_id: string; end_offset: number; data: Uint8Array }`
  - `export interface StreamHandlers { onHello(latestSeq: number): void; onEvent(e: EventEnvelope): void; onRunSnapshot(r: AttachResult): void; onRunOutput(c: RunOutputChunk): void; onResyncRequired(latestSeq: number, reason: string): void; onRunResyncRequired(runId: string): void; onConnectionState(s: ConnectionState): void; onProtocolError(op: string, code: string, message: string): void; }`
  - `export interface PlatformBridge { readonly kind: 'web' | 'desktop'; rpc<T = unknown>(method: string, params?: Record<string, unknown>): Promise<T>; connect(handlers: StreamHandlers): void; disconnect(): void; subscribeEvents(sinceSeq: number): void; followRun(runId: string): void; unfollowRun(runId: string): void; sendInput(runId: string, text: string, submit: boolean): void; resize(runId: string, cols: number, rows: number): void; pickRepoDirectory(): Promise<string | null>; }`
  - `export class RpcError extends Error { code: string }`
- `HttpBridge` constructor `(connection: EngineConnection, options?: { fetchImpl?: typeof fetch; WebSocketImpl?: typeof WebSocket; reconnectBaseMs?: number; reconnectMaxMs?: number })`. Behavior:
  - `rpc`: `POST {baseUrl}/rpc` headers `Authorization: Bearer <token>`, `Content-Type: application/json`, body `{"method":..., "params": params ?? {}}`; HTTP 200 `{ok:true,result}` → result; otherwise throw `RpcError(code, message)` from `{ok:false,code,message}` or HTTP status fallback.
  - `connect`: open `${wsUrl}?token=${encodeURIComponent(token)}`; queue `subscribeEvents`/`followRun` calls until `OPEN`; auto-reconnect with exponential backoff (`reconnectBaseMs=250`, `reconnectMaxMs=5000`); on open emit `onConnectionState('connected')` (store re-subscribes on `onHello`); on close emit `'reconnecting'` and retry; `disconnect()` stops reconnect permanently and emits `'disconnected'`.
  - Incoming frames: dispatch `hello` → `onHello(latest_seq)`; `event` → `onEvent`; `run.snapshot` → `onRunSnapshot`; `run.output` → base64 decode (correct for bytes > 0xFF) → `onRunOutput`; `error` with `RESYNC_REQUIRED` → `onResyncRequired(latest_seq, message)`; `RUN_RESYNC_REQUIRED` → `onRunResyncRequired(run_id)`; other `error` → `onProtocolError`; ignore `pong`.
- `engine/rpc.ts` wrappers (names fixed): `openRepo(bridge, path)`, `fetchSnapshot(bridge)` → parallel `refs.list`, `worktree.list`, `lanes.list`, `graphPage{before_oid:undefined, tip:undefined, limit:200}` returning `{refs, worktrees, lanes, page}`; `graphPage(bridge, {tip?, before_oid?, limit})`, `lanesList`, `setLaneDisplay`, `clearLaneDisplay`, `profilesList`, `createWorktree(bridge, {path, branch, start_ref?})`, `removeWorktree(bridge, {path, force?})`, `listConversations`, `createConversation(bridge, {worktree_id?, profile?})`, `startRun(bridge, conversation_id)`, `stopRun(bridge, run_id)`, `attachRun(bridge, run_id)`, `listRuns`, `listSessions`, `listMemoryChanges(bridge, conversation_id)`, `applyMemoryChanges(bridge, conversation_id, paths, apply)`, `archiveConversation(bridge, conversation_id)`, `scanRepo(bridge)`.
- [ ] **Step 1: create workspace files**; `pnpm install` succeeds and `pnpm --filter @basaka/web typecheck` passes on placeholder App.
- [ ] **Step 2: write failing `HttpBridge.test.ts`** with a fake `WebSocketImpl` class (records sent frames, lets test emit open/message/close) and fake `fetchImpl`:
  - rpc success/error mapping; Authorization header present; params default `{}`.
  - connect sends `{"type":"subscribe","since_seq":N}` after open; `followRun` frame after open; base64 `run.output` decodes `Uint8Array([0, 255, 128])` exactly; `error{RESYNC_REQUIRED}` calls `onResyncRequired` not `onProtocolError`.
  - close triggers reconnect after backoff (fake timers) and onConnectionState transitions `connecting → connected → reconnecting → connected`; `disconnect()` prevents further reconnects.
- [ ] **Step 3: run `pnpm --filter @basaka/web test` → fail; implement `HttpBridge.ts` + `types.ts`; tests pass; `pnpm --filter @basaka/web build` succeeds.**
- [ ] **Step 4: Commit** `feat(web): scaffold Vite React TS app with PlatformBridge and HttpBridge`.

---

### Task 4: Canvas layout module (pure TS) + lane derivation

**Files:**
- Create: `apps/web/src/canvas/types.ts`, `apps/web/src/canvas/layout.ts`, `apps/web/src/canvas/layout.test.ts`

**Interfaces:**
- `types.ts`: `GraphCommit` (= `CommitInfo`), `LayoutInput { commits; refs; worktrees; lanes; selectedOid?: string | null }`; `LayoutLane { key; column; refName?: string; worktreeId?: string; colorIndex: number; hidden: boolean; title?: string }`; `GraphEdge { fromOid; toOid; fromRow; toRow; fromCol; toCol }`; `LayoutNode { oid; row; col; commit; refs: string[]; headWorktreeIds: string[] }`; `GraphLayout { nodes; nodesByOid: Record<string, LayoutNode>; lanes: LayoutLane[]; edges: GraphEdge[]; maxColumn; rowCount }`.
- `layout.ts` exports:
  - `deriveLanes(repoId: string, worktrees: WorktreeInfo[], refs: RefEntry[], configs: LaneDisplayConfig[]): Lane[]` — mirror `crates/basaka-core/src/lane.rs` rules exactly (worktrees first in given order, `wt:<id>+ref:<name>` / `wt:<id>` keys, local branch `refs/heads/*` not checked out → `ref:<name>` sorted, configs applied by key, order: explicit `order` asc first then unconfigured derivation order; hidden lanes kept in result).
  - `computeLayout(input: LayoutInput): GraphLayout` — `commits` input is newest-first as returned by `graph.page`. Column assignment algorithm: maintain active tips `{oid, column}`; for each commit at row r: if any active tip targets it, take the leftmost such column and merge other tips into it (their edges converge), else take the lowest free column; remove consumed tips; for each parent in order: if no active tip targets that parent, assign first parent the commit's column and each additional parent the lowest free column; allocate new column when all are used. Produce an edge per (commit, parent) present in `commits` (parents outside the loaded page are omitted from edges). Build `lanes` from `deriveLanes` output mapped to column: match lane `tip_oid` to the node column of the commit that lane points at (first lane wins if shared); lanes with `tip_oid` not in loaded commits or hidden get `column: -1`/`hidden: true` and do not consume columns. `colorIndex` = lane index mod 8.
  - `layoutFor(state)` convenience selector helper.
- [ ] **Step 1: failing tests** in `layout.test.ts`:
  - `deriveLanes`: matches core rules (worktree+main first; second worktree branch; unchecked-out branch → `ref:`; config order/color/hidden applied).
  - linear history (3 commits, 1 col, 2 edges); fork (main + feature from root: 2 cols, edges converge at root row); merge commit (main with merged feature: commit row has 2 parents → 2 edges to distinct columns; feature lane continues to its tip); two worktrees on same commit (2 lanes, shared tip handled); 1000-commit synthetic linear+branch graph: every node assigned, no edge with out-of-range row/col, runtime < 500 ms.
- [ ] **Step 2: implement `layout.ts`; `pnpm --filter @basaka/web test` green.**
- [ ] **Step 3: Commit** `feat(web): add pure canvas layout and lane derivation module`.

---

### Task 5: Events reducer + Zustand stores + engine controller (reconnect/resync)

**Files:**
- Create: `apps/web/src/store/events.ts`, `events.test.ts`
- Create: `apps/web/src/store/graphStore.ts`, `runsStore.ts`, `uiStore.ts`, `engineController.ts`, `engineController.test.ts`

**Interfaces:**
- `events.ts`:
  - `export interface EventCursor { lastSeq: number }`
  - `export function applyEvents(cursor: EventCursor, batch: EventEnvelope[]): { cursor: EventCursor; applied: EventEnvelope[]; gap: boolean }` — sorts ascending by seq, drops `seq <= lastSeq`, accepts only contiguous `lastSeq+1, +2, ...`; first missing seq sets `gap: true` and stops (applied = contiguous prefix). Pure, never mutates inputs.
  - `export function eventType(e: EventEnvelope): string` (thin helper) and typed payload accessors.
- `graphStore.ts` (zustand `create<GraphState>()`):
  - state: `connection`, `repoPath`, `repoId`, `repository`, `commits`, `refs`, `worktrees`, `lanes`, `lastSeq`, `nextCursor`, `hasMore`, `selectedOid`, `loading`, `error`, `bridge: PlatformBridge | null`.
  - actions: `attachBridge(bridge)`, `openRepo(path)` (`rpc repo.open` → reset graph state → `setCursor(result.latest_seq)` → `refreshSnapshot`), `refreshSnapshot()` (parallel `refs.list`, `worktree.list`, `lanes.list`, `graph.page{limit:200}`; does NOT change `lastSeq`), `loadMore()` (`graph.page {before_oid: last oid, limit:200}`, append), `applyEvents(batch): { gap: boolean }` (uses `applyEvents` reducer; updates `lastSeq`; folds payloads: `ref.updated` upsert/remove by `payload.ref`/`payload.new_oid`; `commit.created` unshift if unseen + merge refs into the commit matching each ref target; `worktree.created`/`worktree.removed`/`repo.scan_completed` → schedule debounced `refreshSnapshot()` 150 ms; `worktree.head_changed`/`worktree.dirty_changed` patch local worktree), `setCursor(lastSeq)` (used by resync), `select(oid)`, `setConnection`.
  - `useGraphLayout` selector: memoized `computeLayout({commits, refs, worktrees, lanes, selectedOid})`.
- `runsStore.ts`: state `conversations`, `runs`, `sessions`, `profiles`, `activeRunId`, `memoryChanges: Record<string, MemoryChange[]>`, `error`; actions `loadAll()` (conversation.list/session.list/run.list/profiles.list), `applyEvents(batch)` (pure helper `applyRunEvents` exported for tests): `conversation.created` → debounced `conversation.list` refresh; `conversation.state_changed` patch state; `run.created` add `{id: run_id, conversation_id, worktree_id, state:'created', observation:'launch_only', pid:null,...}` if unseen; `run.started` patch pid; `run.state_changed` patch state; `run.exited` patch exit_code/ended_at; `session.bound` patch conversation provider_session_id; `session.observation_degraded`/`recovered` patch run observation; `memory.changed` → set `memoryChanges[conversation_id]` from payload.changes; `startConversation(worktreeId, profileId?)`, `startRun(conversationId)` (also sets `activeRunId`), `stopRun(runId)`, `archiveConversation(id)`, `selectRun(runId)`, `refreshMemory(conversationId)`, `applyMemory(conversationId, paths, apply)`.
- `engineController.ts`: `createEngineController(bridge, graphStore, runsStore)` returns `{ start(): void; stop(): void; ensureSubscribed(): void; handlers }`:
  - `handlers.onHello(latestSeq)`: record `connected = true`; if `graphStore.repoId` is set (reconnect after repo already open) → `ensureSubscribed()` (subscribe from `graphStore.lastSeq`; server replays any gap from the log; lag triggers `RESYNC_REQUIRED`); otherwise wait for the app to call `openRepo` (App calls `ensureSubscribed()` after `openRepo` resolves). `onHello` never fetches snapshots itself.
  - `ensureSubscribed()`: if not connected → no-op; if `graphStore.repoId` set → `bridge.subscribeEvents(graphStore.lastSeq)` (idempotent: bridge replaces the active subscription); if `runsStore.activeRunId` → `bridge.followRun(activeRunId)`.
  - `handlers.onEvent(e)`: pass single-event batch to `graphStore.applyEvents`; if graph returns `gap: true` → trigger `onResyncRequired(graphStore.lastSeq, 'seq gap')` path; else also call `runsStore.applyEvents` with applied events.
  - `handlers.onResyncRequired(latestSeq)`: refresh snapshots (`refreshSnapshot` + `runsStore.loadAll()`), `graphStore.setCursor(latestSeq)`, `bridge.subscribeEvents(latestSeq)`; `uiStore.resyncCount++`.
  - `handlers.onRunSnapshot/onRunOutput/onRunResyncRequired` forwarded to a registered terminal controller via uiStore event bus (`subscribeRunStream`).
  - `handlers.onProtocolError` → uiStore `lastError`.
  - `onConnectionState` → `uiStore.connection`.
- `uiStore.ts`: `connection`, `selectedWorktreeId`, `sidebarTab: 'commit'|'worktrees'|'conversations'|'lanes'`, `lastError`, `resyncCount`, `terminalEvent` (version counter), actions.
- [ ] **Step 1: failing tests** `events.test.ts`: empty batch; in-order; duplicate; out-of-order input; gap in middle → prefix applied + gap true; gap at start → nothing applied + gap true; `lastSeq` advances only over applied.
- [ ] **Step 2: failing tests** `engineController.test.ts` with fake bridge + real stores (reset between tests):
  - start → fake bridge emits hello → no subscribe until repo opened; openRepo (fake rpc repo.open returns latest_seq 10) + ensureSubscribed → `subscribeEvents(10)` called; emit events seq 11..13 → store commits/refs updated from payloads; duplicate seq 12 ignored;
  - emit seq 15 (gap) → controller triggers resync path (`refreshSnapshot` + `subscribeEvents(latestSeq)`) and resumes applying from new seq;
  - reconnect (hello again) → `subscribeEvents(lastSeq)` called with last applied seq;
  - `onResyncRequired(42)` → refreshes snapshot, sets cursor 42, subscribes from 42, resyncCount increments;
  - run.state_changed event updates runsStore state; `run.created` adds run; `memory.changed` stores changes.
- [ ] **Step 3: implement stores + controller; `pnpm --filter @basaka/web test` green; `typecheck` green.**
- [ ] **Step 4: Commit** `feat(web): add event reducer, graph/runs stores and reconnect-resync controller`.

---

### Task 6: Canvas renderer, viewport math, and app shell

**Files:**
- Create: `apps/web/src/canvas/viewport.ts`, `viewport.test.ts`, `apps/web/src/canvas/render.ts`
- Create: `apps/web/src/components/GraphCanvas.tsx`, `GraphCanvas.test.tsx`, `StatusBar.tsx`
- Modify: `apps/web/src/App.tsx`, `src/styles.css`, `src/main.tsx`

**Interfaces:**
- `viewport.ts` pure:
  - `export interface Viewport { panX: number; panY: number; zoom: number }` (zoom in `[0.25, 3]`, default 1)
  - `export interface CanvasMetrics { rowHeight: number; colWidth: number; laneGap: number; nodeRadius: number; headerHeight: number; labelWidth: number }` default `{rowHeight: 34, colWidth: 26, laneGap: 8, nodeRadius: 5, headerHeight: 44, labelWidth: 300}`
  - `screenToWorld(vp, x, y)`, `worldToScreen(vp, x, y)`, `zoomAt(vp, x, y, factor)` (keeps point under cursor fixed, clamps zoom), `visibleRows(vp, viewportHeight, rowCount, metrics, overscan=3) -> {start, end}`, `hitTestNode(layout, vp, x, y, metrics) -> string | null` (nearest node within radius+2 px in world space).
- `render.ts`: `export function drawGraph(ctx: CanvasRenderingContext2D, args: { layout: GraphLayout; viewport: Viewport; width: number; height: number; dpr: number; metrics: CanvasMetrics; theme: GraphTheme; runByWorktree: Record<string, {state: RunState; observation: ObservationLevel}>; dirtyByWorktree: Record<string, boolean> })`.
  - Draw only `visibleRows`; lane vertical lines/edges (bezier for column change), commit circles, selected ring highlight, ref badges (branch/tag/remote/HEAD; `HEAD` derived from worktrees' head branch), subject text truncated to available width, worktree lanes get dirty dot (amber) and run status badge color (running `#e0a000`, waiting_for_input `#d9534f`, needs_review `#3b82f6`, completed `#2f9e44`, failed `#c92a2a`, other gray) + observation short code (`FH`/`TR`/`PT`/`LO` tooltip).
- `GraphCanvas.tsx`: React component using `useRef<HTMLCanvasElement>` + `useEffect` to draw on store changes, `ResizeObserver` for sizing, dpr scaling, pointer drag pan, wheel zoom via `zoomAt`, click → `hitTestNode` → `select(oid)`; when `visibleRows.end >= rowCount-1 && hasMore && !loading` → `loadMore()`; renders nothing but a `<canvas>` (accessibility: `aria-label="Git graph canvas"`).
- `App.tsx`: top `StatusBar` (repo path, connection state, resync count, error toast, "Open repo" path input + button: `await graphStore.openRepo(path); controller.ensureSubscribed();`), main layout: `GraphCanvas` (left, flex 1) + `Sidebar` placeholder (filled in Task 7); `main.tsx` creates the bridge via `selectBridge()` (Task 6 exports a stub in `src/bridge/selectBridge.ts` returning `HttpBridge` from `import.meta.env.VITE_BASAKA_ENGINE_URL/TOKEN` with dev fallback `http://127.0.0.1:19876` + `#token=` hash; Task 8 replaces the stub body with Tauri detection), creates stores + `createEngineController`, calls `controller.start()` and `bridge.connect(controller.handlers)`.
- [ ] **Step 1: failing `viewport.test.ts`**: zoomAt keeps world point fixed; zoom clamps at 0.25/3; visibleRows for 1000 rows / 500px viewport returns only visible ± overscan; hitTest finds node at its screen position and returns null elsewhere.
- [ ] **Step 2: failing `GraphCanvas.test.tsx`** (jsdom; mock `HTMLCanvasElement.prototype.getContext` returning a recording 2D stub and stub `ResizeObserver`): renders canvas; with fake store data (2 commits, 1 lane), `drawGraph` is called and its stub records `fillText`/`arc` calls for both nodes; clicking a node's screen position selects it in store; wheel event changes zoom store/clamps.
- [ ] **Step 3: implement viewport/render/GraphCanvas/App/StatusBar; tests + typecheck + build green.**
- [ ] **Step 4: Commit** `feat(web): add canvas viewport math, renderer, graph canvas and app shell`.

---

### Task 7: Sidebar panels, xterm terminal, conversation/run/memory/lane controls

**Files:**
- Create: `apps/web/src/terminal/TerminalController.ts`, `TerminalController.test.ts`
- Create: `apps/web/src/components/Sidebar.tsx`, `CommitDetails.tsx`, `WorktreePanel.tsx`, `ConversationPanel.tsx`, `TerminalPanel.tsx`, `MemoryChangesPanel.tsx`, `LaneSettings.tsx`
- Create: `apps/web/src/components/Sidebar.test.tsx`
- Modify: `apps/web/src/App.tsx`, `src/styles.css`, `src/store/uiStore.ts`

**Interfaces:**
- `TerminalController`: pure-ish class, constructor `(write: (data: Uint8Array | string) => void, resize: (cols, rows) => void)`:
  - `onSnapshot(r: AttachResult)`: if `output_total_bytes < lastOffset` or `!r.live` resets terminal; else if first snapshot clears; writes `r.output`; records `lastOffset = r.output_total_bytes`; sets dimensions from `r.cols/rows`.
  - `onOutput(chunk: RunOutputChunk): boolean`: returns false when `chunk.end_offset <= lastOffset` (stale/duplicate) else writes decoded bytes and updates `lastOffset`.
  - `onResyncRequired(runId)`: sets `needsResync = true` (caller re-runs `attachRun`).
  - `cols/rows` updated via `onResize(cols, rows)` → calls `resize`. Input is wired by `TerminalPanel` directly: `term.onData((data) => bridge.sendInput(runId, data, false))`.
- `TerminalPanel.tsx`: lazy-imports `@xterm/xterm` + `@xterm/addon-fit` (dynamic `import()` to keep initial bundle small), mounts terminal in ref div when an active run exists, creates `TerminalController`, registers handler with uiStore run-stream bus, calls `attachRun` + `bridge.followRun(runId)`, wires `term.onData` to input and FitAddon resize observer; shows state/observation header; unmount calls `unfollowRun`. If run not live, shows snapshot output read-only.
- `WorktreePanel.tsx`: lists `worktrees` with branch/HEAD/dirty badge and Remove button (`removeWorktree force=false`; on error show message and offer force confirm); create form: path (text + optional `pickRepoDirectory()`/manual), branch mode select (new / existing / detached), branch name, start_ref optional → `createWorktree`; show errors inline.
- `ConversationPanel.tsx`: lists `conversations` (title, worktree, state, provider_session_id), profile select from `profiles` (default `claude-default`), "New conversation" (worktree select from `worktrees`, optional) → `startConversation`; per conversation "Start run" (`startRun`) / "Stop run" (`stopRun` active run) / "Archive" (`archiveConversation`); selecting an active/latest run sets `uiStore.activeRunId` and opens `TerminalPanel`; shows run state + observation level.
- `MemoryChangesPanel.tsx`: for selected conversation calls `refreshMemory`; lists `memoryChanges[convId]`; checkboxes; "Apply selected (dry-run)" → `applyMemory(..., false)` shows plan; "Confirm apply" → `applyMemory(..., true)`.
- `LaneSettings.tsx`: lists `lanes` from graphStore; per lane: color input, hidden checkbox, order number, title text → `setLaneDisplay`; "Reset" → `clearLaneDisplay`.
- `CommitDetails.tsx`: selected commit subject, oid (short + copy), author/committer time, parents, refs, worktree HEAD associations; button "Show diff" disabled placeholder (`Phase 4`).
- `Sidebar.tsx`: tabs `commit | worktrees | conversations | lanes` driven by `uiStore.sidebarTab`; renders panels; shows `MemoryChangesPanel` under conversations tab when a conversation selected.
- [ ] **Step 1: failing `TerminalController.test.ts`**: snapshot writes output and sets lastOffset; chunk with `end_offset <= lastOffset` returns false and is not written; in-order chunks written as exact bytes (including `[0, 0xff, 0x80]`); new snapshot after resync resets and writes; `onResize` forwards dims.
- [ ] **Step 2: failing `Sidebar.test.tsx`** (testing-library + jsdom, mocked bridge via `attachBridge` and mocked fetch): worktree list shows branch + dirty; create form calls `worktree.create` RPC with `{path, branch:{new:"feat/a"}, start_ref}`; conversation panel create calls `conversation.create` then start calls `run.start`; memory apply dry-run/confirm buttons call `memory.apply_to_user` with `apply:false` then `apply:true` and selected paths; lane settings hidden toggle calls `lane.display_set`.
- [ ] **Step 3: implement all components + terminal; tests + typecheck + build green.**
- [ ] **Step 4: Commit** `feat(web): add sidebar panels, xterm terminal and conversation/run/memory/lane controls`.

---

### Task 8: Tauri 2 desktop shell, integration E2E, docs

**Files:**
- Create: `apps/desktop/package.json`, `apps/desktop/src-tauri/Cargo.toml`, `build.rs`, `tauri.conf.json`, `capabilities/default.json`, `src/main.rs`, `src/lib.rs`, `icons/` (generate via `pnpm --filter @basaka/desktop tauri icon ../../apps/web/public/icon-source.png` from a generated 512×512 PNG)
- Create: `apps/web/src/bridge/DesktopBridge.ts`, `src/bridge/selectBridge.ts`, modify `src/main.tsx`
- Create: `apps/web/vitest.integration.config.ts`, `apps/web/tests/integration/engine.e2e.test.ts`
- Create: `docs/PHASE3_NOTES.md`; modify `README.md` (dev/run instructions)

**Interfaces:**
- Tauri commands (`src/lib.rs`):
  - `#[tauri::command] fn engine_connection() -> Result<EngineConnection, String>`: read addr from env `BASAKA_ENGINE_ADDR` (e.g. `127.0.0.1:3000`) else default `127.0.0.1:19876`; token from env `BASAKA_ENGINE_TOKEN` else read `~/.basaka/engine.token` (trim); return `{ baseUrl: "http://<addr>", token }`.
  - `#[tauri::command] async fn pick_repo_directory(app: AppHandle) -> Result<Option<String>, String>` using `tauri_plugin_dialog::DialogExt` blocking folder pick, returns path string.
  - `src/main.rs`: standard `basaka_desktop_lib::run()`; `tauri.conf.json`: `productName: "Basaka"`, `identifier: "top.yosak.basaka"`, `build.devUrl: "http://localhost:5173"`, `build.frontendDist: "../../web/dist"`, `app.windows[0]`: 1440×900, title "Basaka"; `bundle.active: false` for Phase 3 (installers are Phase 5); capabilities allow `core:default`, `dialog:default`.
  - `apps/desktop/package.json` scripts: `"tauri": "tauri"`, deps `@tauri-apps/api ^2.13.0`, `@tauri-apps/plugin-dialog ^2.9.0`, devDeps `@tauri-apps/cli ^2.13.1`.
- `DesktopBridge` wraps `HttpBridge` using `invoke('engine_connection')` lazily before first rpc/connect; `pickRepoDirectory` invokes the picker command. `selectBridge()`: if `'__TAURI_INTERNALS__' in window` → `DesktopBridge`; else `HttpBridge` from `import.meta.env.VITE_BASAKA_ENGINE_URL`/`VITE_BASAKA_ENGINE_TOKEN` (dev fallback `http://127.0.0.1:19876` + hash `#token=`).
- Integration test (`vitest --config vitest.integration.config.ts`, node environment, `testTimeout: 60000`):
  - `beforeAll`: resolve repo root; run `cargo build -p basaka-engine --bins` (with `RUSTUP_HOME`/`CARGO_HOME` env if unset, cwd repo root) — fail with clear message if it fails; locate `target/debug/basaka-engine(.exe)` and `basaka-fixture-agent(.exe)`.
  - Scenario A (graph): create temp repo via `git` CLI (main: 3 commits; branch `feat/a` from commit 2 with 1 commit; branch `feat/b` from main with 1 commit), spawn engine `--repo <repo> --port 0 --token-file <tmp>`, read stdout JSON `{address, port}`, create `HttpBridge` + connect, wait for `connected`, `repo.open`, fetch snapshot (`graphPage`, `refsList`, `worktreeList`, `lanesList`), assert layout `computeLayout` node oids equal `git rev-list --all --topo-order` set, refs match `git for-each-ref`, lanes include main worktree; create worktree via `createWorktree({path: tmp/wt-a2, branch:{new:"feat/a2"}, start_ref:"main"})` → appears in `worktree.list` and `lanes.list`;
  - Scenario B (external git update): in a worktree run `git commit` via CLI; assert `ref.updated` + `commit.created` events arrive over WS within 6 s and graphStore/layout includes the new commit;
  - Scenario C (reconnect): record `lastSeq`, `bridge.disconnect()`, create 2 external commits, new HttpBridge with same connection, subscribe from `lastSeq`, assert the two new commits' events arrive in contiguous seq order with no gaps and store applies them;
  - Scenario D (run + terminal stream): set engine child env `BASAKA_CLAUDE_BIN=<fixture agent path>`, `FAKE_AGENT_MODE=interactive`, `BASAKA_HOME=<tmp>`; `conversation.create` (worktree_id) → `run.start` → wait for `run.snapshot` via `followRun` → `sendInput(runId, "ping\r", false)` → assert a `run.output` chunk decoded contains `PONG` → `stopRun`.
  - `afterAll`: kill engine child, remove temp dirs.
- [ ] **Step 1: create Tauri shell files + icons; `cd apps/desktop/src-tauri && cargo check` (with RUSTUP/CARGO env; allow crates download) passes; `pnpm --filter @basaka/desktop tauri build --debug --no-bundle` (or `tauri dev` smoke) builds the debug binary linking `../../web/dist` after `web:build`.**
- [ ] **Step 2: write integration test; add root script `web:test:integration`; run it and confirm all 4 scenarios pass against the real engine binary.**
- [ ] **Step 3: write `docs/PHASE3_NOTES.md`** (WS protocol table, offsets/resync semantics, lane-derivation parity with core, Tauri IPC scope + deviation note that data plane stays loopback HTTP/WS while Tauri IPC supplies connection discovery + folder picker, known [pending verification]: WebView2 perf at 50k commits, animation 60fps target, PowerShell host notes unchanged) and update `README.md` with `pnpm install`, `cargo run -p basaka-engine -- --repo <path>`, `pnpm web:dev`, `pnpm desktop:dev` quick start.
- [ ] **Step 4: run full `cargo test --workspace -j 4` and `pnpm web:test` and `pnpm web:test:integration` and `pnpm web:build`; all green.**
- [ ] **Step 5: Commit** `feat(desktop): add Tauri 2 shell, engine integration e2e and phase 3 notes`.

---

## Self-Review Notes

- Spec coverage: Phase 3 functional bullets map to Tasks 3–8 (shell/bridge: 3/8; connection+reconnect: 2/3/5/8; canvas: 4/6; zoom/pan/virtualization: 6; node click/sidebar: 6/7; lane run status: 6/7; lane display override: 1/7; terminal + start entry: 7; incremental refresh: 5/8). Engine additions (WS gateway, lanes/profiles RPCs) are the minimal missing pieces from Phase 1/2 contracts.
- Deferred to Phase 4: diff viewer content, merge gate UI, conflict dashed-lane highlight (render hook reserved in `render.ts` theme).
- Deferred to Phase 5: Tauri installers/bundling, 50k-repo perf benchmarks, WebView2 matrix.
