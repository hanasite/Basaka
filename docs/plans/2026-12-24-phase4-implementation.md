# Phase 4 Implementation Plan — Diff Review + Human-Confirmed Secure Merge

**Goal:** A Diff Review + MergeGate UI in `apps/web` on top of the existing engine merge gate (`merge.*` RPCs + `merge_gate.*` events, already implemented and tested in Phase 1): choose source/target/strategy, run preflight, see clean/conflict results, review the branch diff, approve, execute, and see conflicts/stale/errors blocked or explained.

**Architecture:** Engine merge gate is complete — no Rust changes expected. Frontend adds diff/merge TS types + RPC wrappers, a `mergeStore` (zustand) + event folding, a pure diff summary model, `DiffView` and `MergeGatePanel` components wired into the sidebar, and dashed conflict-lane highlighting in the existing Canvas renderer.

**Tech Stack:** existing Phase 3 stack (React 19 + TS 7 + Vite 8 + Zustand 5 + Vitest 5 + jsdom).

**Spec:** `docs/MVP_SCOPE.md` §Phase 4, `docs/GIT_ENGINE_SPEC.md` §6/§8/§9, `docs/DOMAIN_MODEL.md` §2.8/§3.3, `docs/EVENT_SPEC.md` §3.5, design doc §12.

## Global Constraints

- Worktree root: `F:/kakuns开源项目/Basaka/.worktrees/phase4` (branch `feat/phase4-merge`, base `59affc4`).
- Node 26 / pnpm 11, registry npmmirror; pnpm store on F:, cargo home on F: (`export RUSTUP_HOME=/d/Rust/.rustup CARGO_HOME=/f/.cargo`). **Never write large data to C:/D:** (C: ~15G free); if something needs big installs, stop and report.
- Engine is single source of truth: UI never decides merge results; every state shown comes from RPC/event payloads.
- UI core still must not import `@tauri-apps/*` (only `bridge/DesktopBridge.ts` may).
- ASCII source; existing 98 web tests and 321 Rust tests must stay green; no Rust changes unless a genuine engine blocker is found (report it instead of patching silently).
- Commit per task with `Co-Authored-By: Claude Opus 5 <noreply@anthropic.com>`; do not push.
- Subagent report contract: status, files, test counts, concerns; no diffs.

## Review Focus

- **Conflict gate cannot be approved/executed from UI**: conflict/stale/merging states must never show an enabled Approve/Execute button (Task P2 tests).
- **Stale gate**: preflight Ready then external target move → approve/execute must surface the engine's Stale error/state and require re-preflight (Task P1 store + P3 E2E).
- **Branch diff is merge-base relative**: diff shown for a gate is `diff.branch { branch: source_ref, base: target_ref }` (`base...branch` three-dot).
- **Hidden/renamed/untracked files in diff view**: binary files render a notice, renames show `old_path -> path`, long hunks scroll without dropping lines (Task P2 tests).
- **Event vs RPC race**: `merge_gate.*` events may arrive before/after the RPC response; folding must be idempotent and the final state must match `merge.get` (Task P1 tests).

---

### Task P1: TS merge/diff types, RPC wrappers, `mergeStore`, pure diff model

**Files:**
- Modify: `apps/web/src/engine/types.ts` (add `PreflightSnapshot`, `MergeTreeResult`, `MergeGate`, `MergeFailure`, `DiffLine`, `Hunk`, `FileDiff`, `DiffScope`)
- Modify: `apps/web/src/engine/rpc.ts` (add merge/diff wrappers)
- Create: `apps/web/src/diff/model.ts`, `apps/web/src/diff/model.test.ts`
- Create: `apps/web/src/store/mergeStore.ts`, `apps/web/src/store/mergeStore.test.ts`

**Interfaces:**
- `engine/types.ts` exact shapes (mirror serde):
  - `MergeTreeResult { tree_oid: Sha; clean: boolean; conflicts: ConflictFile[] }`
  - `PreflightSnapshot { captured_at: string; source: { ref: RefName; oid: Sha; worktree?: unknown }; target: { ref: RefName; oid: Sha; checked_out_in?: WorktreeId | null; index: unknown; working: unknown }; merge_base: Sha; merge_tree: MergeTreeResult; config: unknown; merge_strategy: MergeStrategy }`
  - `MergeGate { id; repo_id; source_ref; source_oid: Sha | null; target_ref; target_oid: Sha | null; merge_base: Sha | null; strategy; snapshot: PreflightSnapshot | null; state: MergeGateState; created_at: string; updated_at: string; approved_by: string | null; result_oid: Sha | null; failure: { error_code: string; message: string } | null }`
  - `DiffLine { kind: 'ctx' | 'add' | 'del'; old_no: number | null; new_no: number | null; text: string }`
  - `Hunk { header: string; old_start: number; old_lines: number; new_start: number; new_lines: number; lines: DiffLine[] }`
  - `FileDiff { path: string; old_path?: string | null; binary: boolean; hunks: Hunk[] }`
  - `DiffScope = 'staged' | 'unstaged' | 'all'`
- `engine/rpc.ts` wrappers (fixed names):
  - `diffBranch(bridge, { branch, base? }): Promise<FileDiff[]>` → `diff.branch`; `diffCommit(bridge, { oid })`; `diffWorktree(bridge, { worktree_id, scope })`
  - `mergeList(bridge): Promise<MergeGate[]>` (`merge.list`); `mergeGet(bridge, gate_id): Promise<MergeGate | null>` (`merge.get`; engine may return `null`)
  - `mergePreflightNew(bridge, { source_ref, target_ref, strategy }): Promise<MergeGate>` (single-call `merge.preflight`)
  - `mergePreflight(bridge, gate_id): Promise<MergeGate>` (`merge.preflight {gate_id}`)
  - `mergeApprove(bridge, gate_id, approved_by = 'human')`, `mergeExecute(bridge, gate_id)`, `mergeCancel(bridge, gate_id)`, `mergeReject(bridge, gate_id, reason?)` — all return `MergeGate`
- `diff/model.ts`:
  - `export interface DiffSummary { files: number; additions: number; deletions: number; binary: number }`
  - `export function summarizeDiff(files: FileDiff[]): DiffSummary`
  - `export function fileStats(file: FileDiff): { additions: number; deletions: number }`
  - `export function fileDisplayPath(file: FileDiff): string` (`old_path ? \`${old_path} → ${path}\` : path`)
- `store/mergeStore.ts` (`useMergeStore`, zustand):
  - state: `bridge: PlatformBridge | null`, `gates: MergeGate[]`, `activeGateId: string | null`, `diff: FileDiff[]`, `diffSource: { kind: 'branch'; branch: string; base?: string } | { kind: 'commit'; oid: string } | { kind: 'worktree'; worktree_id: string; scope: DiffScope } | null`, `selectedFilePath: string | null`, `readFiles: Record<string, true>`, `busy: boolean`, `error: string | null`.
  - actions (all catch `RpcError`/Error into `error` and rethrow or return null — pick: store sets `error` and returns `null`/`false`; tests assert error string): `attachBridge(bridge)`, `loadGates()`, `preflightNew(sourceRef, targetRef, strategy)` (sets `activeGateId` + refreshes `gates`), `repreflight(gateId)`, `approve(gateId)`, `execute(gateId)`, `cancel(gateId)`, `reject(gateId, reason?)` (each updates the matching gate in `gates` from the returned `MergeGate` and sets `error` from `failure` when state becomes `failed`), `applyEvents(batch)` (folds `merge_gate.*`; mapping: created→`draft`, preflighted→leave current state (engine follows with conflict/ready/stale), conflict→`conflict`, stale→`stale`, ready→`ready`, approved→`approved`, merging→`merging`, merged→`merged` + `result_oid`, failed→`failed` + `failure{error_code,message}`, cancelled→`cancelled`, rejected→`rejected`, recovered→`resolved_to`; creates a placeholder gate entry if id unseen; after folding schedules a debounced `mergeGet` refresh 150ms per gate id to reconcile full record — idempotent, unknown gate errors ignored), `openBranchDiff(branch, base?)` (calls `diffBranch({branch, base})`), `openCommitDiff(oid)`, `openWorktreeDiff(worktree_id, scope)`, `selectFile(path)`, `markFileRead(path)`, `clearError()`, `reset()`; exported `resetMergeStore()`, `cancelMergeRefreshTimer()`.
  - exported pure helper `applyMergeEvent(gates: MergeGate[], event: EventEnvelope): MergeGate[]` for tests.
- [ ] **Step 1: failing `diff/model.test.ts`**: summarizeDiff counts additions/deletions across hunks and binary files with 0 lines; fileDisplayPath rename arrow; empty diff = zeros.
- [ ] **Step 2: failing `mergeStore.test.ts`** with FakeBridge: `preflightNew` calls `merge.preflight` with exact params and stores returned gate + active id; approve/execute update gate state and call right RPCs; failure returned in `gate.failure` sets `error`; `applyEvents` for each `merge_gate.*` type transitions state (placeholder created when unseen, repeated same event idempotent, recovered uses `resolved_to`); `openBranchDiff`/`openCommitDiff`/`openWorktreeDiff` call right RPCs and set `diff`/`diffSource`; `markFileRead`/`reset`; RPC error sets `error` without throwing out of actions.
- [ ] **Step 3: implement types/RPC/model/store until `pnpm --filter @basaka/web test` and `typecheck` green.**
- [ ] **Step 4: commit** `feat(web): add merge gate types, rpc wrappers, diff model and merge store`.

---

### Task P2: DiffView, MergeGatePanel, sidebar integration, canvas conflict highlight

**Files:**
- Create: `apps/web/src/components/DiffView.tsx`, `MergeGatePanel.tsx`, `MergeGatePanel.test.tsx`, `DiffView.test.tsx`
- Modify: `apps/web/src/store/uiStore.ts` (`sidebarTab` union add `'merge'`), `apps/web/src/components/Sidebar.tsx`, `CommitDetails.tsx`, `apps/web/src/canvas/render.ts`, `apps/web/src/components/GraphCanvas.tsx`, `GraphCanvas.test.tsx`, `apps/web/src/styles.css`, `apps/web/src/store/engineController.ts` (forward applied events to `mergeStore.applyEvents` too, or wire in `main.tsx` — keep engineController signature unchanged: create optional 4th arg `mergeStore?`)

**Interfaces:**
- `DiffView`: props optional; reads `useMergeStore` diff state; renders `<section aria-label="Diff review">`: left file list (each row: `fileDisplayPath`, `+additions -deletions` or `binary`, ✓ when read, click `selectFile`), right pane for `selectedFilePath` (or first file): hunk headers, lines with `data-kind={line.kind}` and class `diff-line diff-${kind}`, old/new line numbers, binary notice `Binary file`, `Mark read` button (`markFileRead`). Empty state `No changes to review`.
- `MergeGatePanel`: reads `useGraphStore` (refs/worktrees), `useMergeStore`, `useUiStore`. Form: source select (refs with `kind==='branch'`, short name = strip `refs/heads/`), target select (default `refs/heads/main` if present, else first branch), strategy select (`merge_commit`/`fast_forward`/`squash`), button `Preflight` → `preflightNew` then `openBranchDiff(source_ref, target_ref)`; gate list (from `gates`, click selects + `openBranchDiff` for that gate); active gate card: state badge `data-state={gate.state}`, source→target, short oids, preflight summary (`snapshot.merge_tree.clean` ? `Clean merge preflight` : `Conflicts: N`), diff summary from `summarizeDiff(diff)`, conflict file list when conflict, failure message when failed/stale reasons. Buttons by state: `ready` → `Approve` (`approve`), `approved` → `Execute merge` (`execute`), `conflict`/`stale`/`failed` → `Re-preflight` (`repreflight`); `draft`/`preflight`/`conflict`/`stale`/`ready`/`approved` → `Cancel` (`cancel`), conflict/stale/failed → `Reject` (`reject`, optional inline reason input); `merged` → show `Merged: <short result_oid>` (button `Show in graph` → `graphStore.select(result_oid)`); `merging` → disabled note. Approve/Execute MUST NOT render or MUST be disabled for `conflict`, `stale`, `merging`, `cancelled`, `rejected`, `failed`. Render `error` with `role="alert"`.
- `Sidebar.tsx`: tabs `commit | worktrees | conversations | lanes | merge`; `merge` tab renders `<MergeGatePanel />` + `<DiffView />`; `commit` tab renders `<CommitDetails />` and, when `mergeStore.diffSource?.kind === 'commit'`, `<DiffView />`.
- `CommitDetails.tsx`: enable `Show diff` button → `mergeStore.openCommitDiff(oid)` (no disabled placeholder).
- `render.ts`: extend `DrawGraphArgs` with `conflict?: { sourceRef: string; targetRef: string } | null`; when set, draw dashed (`ctx.setLineDash([6, 4])`, `theme.conflictLaneColor`) vertical lines on the columns of lanes/nodes whose `refs` include the source/target refs (and dashed connector between their tip nodes); reset dash after. Add a test in `GraphCanvas.test.tsx` or `viewport.test.ts` asserting `setLineDash([6,4])` called when a conflict gate exists.
- `GraphCanvas.tsx`: compute `conflict` from `useMergeStore.getState().gates`: first gate with `state === 'conflict'` → `{ sourceRef: gate.source_ref, targetRef: gate.target_ref }` (or active conflict gate); subscribe to `gates`.
- `engineController.ts`: optional 4th parameter `onEvents?: (events: EventEnvelope[]) => void` invoked with applied events (backwards compatible); `main.tsx` passes `(events) => useMergeStore.getState().applyEvents(events)` and attaches mergeStore to bridge. (Alternative wiring in main is fine if tests cover event → mergeStore.)
- [ ] **Step 1: failing `DiffView.test.tsx`**: renders files with stats, selects file, shows hunks/lines with kinds and line numbers, binary notice, Mark read calls `markFileRead` (✓ appears), empty state.
- [ ] **Step 2: failing `MergeGatePanel.test.tsx`** (fake bridge, mocked stores data): Preflight form calls `merge.preflight` with selected strategy and refs; `ready` shows enabled Approve (calls `merge.approve`); `approved` shows Execute (calls `merge.execute`); `conflict` lists conflict files and has NO enabled Approve/Execute; `stale` shows Re-preflight; `failed` shows failure message; `merged` shows result_oid; `cancel`/`reject` call right RPCs; error role=alert.
- [ ] **Step 3: implement components/render/sidebar wiring; add conflict dashed test; `pnpm --filter @basaka/web test`, `typecheck`, `build` green.**
- [ ] **Step 4: commit** `feat(web): add diff review view, merge gate panel and conflict lane highlight`.

---

### Task P3: Real-engine merge E2E + `docs/PHASE4_NOTES.md` + README

**Files:**
- Create: `apps/web/tests/integration/merge.e2e.test.ts` (new self-contained test; reuse the spawn/parse/token helpers pattern from `engine.e2e.test.ts` — you may extract shared helpers into `tests/integration/helpers.ts` and refactor both files if cheap)
- Create: `docs/PHASE4_NOTES.md`; Modify: `README.md`

**Interfaces:**
- Uses existing `HttpBridge`, `rpc.ts` wrappers; env `RUSTUP_HOME` default `D:/Rust/.rustup`, `CARGO_HOME` default `F:/.cargo`; engine binary `target/debug/basaka-engine(.exe)` (built by `cargo build -p basaka-engine --bins` in beforeAll if missing/outdated).
- [ ] **Step 1: write `merge.e2e.test.ts`** with temp repo (main: file `shared.txt` line 1 base, commit 1; then branch cases) and scenarios:
  1. **Clean merge**: branch `feat/clean` adds `new.txt` + modifies another line; `mergePreflightNew({source_ref:'refs/heads/feat/clean', target_ref:'refs/heads/main', strategy:'merge_commit'})` → `state:'ready'`, `snapshot.merge_tree.clean===true`, conflicts empty; `diffBranch('refs/heads/feat/clean', 'refs/heads/main')` includes added file with expected counts; events `merge_gate.preflighted`/`merge_gate.ready` arrive over WS; `mergeApprove` → `approved`; `mergeExecute` → `merged` with `result_oid`; `git rev-parse refs/heads/main` equals `result_oid`; `git show --stat result_oid` has 2 parents (merge commit).
  2. **Conflict merge**: branch `feat/conflict` edits same line of `shared.txt` differently from main; preflight → `state:'conflict'`, `snapshot.merge_tree.conflicts` non-empty containing `shared.txt`; `mergeExecute(gate_id)` must fail (rejects/errs) and `refs/heads/main` unchanged; `merge_cancel` → `cancelled`.
  3. **Stale**: branch `feat/stale` non-conflicting change; preflight → `ready`; external `git commit` on main (different file); `mergeApprove` then `mergeExecute` → expect engine returns Stale (either RPC error code `CONFLICT_STATE_CHANGED`/`MERGE_CONFLICT` or returned gate `state:'stale' || 'rejected'`; assert gate via `mergeGet` is `stale` and `refs/heads/main` points at the external commit, not the gate result). Record actual engine behavior in PHASE4_NOTES.
  4. **Dirty target worktree**: preflight ready but uncommitted modification in main worktree → `mergeExecute` returns `WORKTREE_DIRTY` error and main ref unchanged (engine returns gate to ready with failure_code or failed; assert error code/message contains `WORKTREE_DIRTY` or gate state explains it).
- [ ] **Step 2: run `pnpm --filter @basaka/web test:integration`** (all merge scenarios pass; also run to confirm Phase 3 e2e still passes). If engine behavior differs from the plan's expectation, assert what the engine actually does per spec and document it; report any genuine engine bug instead of weakening assertions.
- [ ] **Step 3: write `docs/PHASE4_NOTES.md`** (UI flow, RPC/event mapping, engine-verified facts incl. actual stale/dirty/conflict behaviors, diff = three-dot merge-base, pending verification: squash/ff-only real-world usage, conflict hunk-level detail not provided by engine (file list only), recovery UI, merge commit message/author policy) and update `README.md` (Phase 4 features + test commands).
- [ ] **Step 4: run full `pnpm --filter @basaka/web test`, `typecheck`, `build`, `test:integration`, and `cargo test --workspace -j 4`; all green.**
- [ ] **Step 5: commit** `test(web): add merge gate e2e and phase 4 notes`.
