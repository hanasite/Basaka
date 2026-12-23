# Phase 1 Implementation Plan — Git Engine + Worktree 基础

Spec: docs/MVP_SCOPE.md (Phase 1), docs/DOMAIN_MODEL.md, docs/GIT_ENGINE_SPEC.md, docs/EVENT_SPEC.md, docs/PLATFORM_COMPAT.md

## Global Constraints

- Worktree root: `F:/kakuns开源项目/Basaka/.worktrees/phase1` (branch `feat/phase1-engine`).
- Every shell command that runs cargo must start with:
  `export RUSTUP_HOME=/d/Rust/.rustup CARGO_HOME=/d/Rust/.cargo`
- Rust: edition 2021, rustc 1.96.0. Source files ASCII only. Comments only where code is not self-explanatory.
- Windows is a first-class platform; paths via `std::path::Path`, never hardcode `/`.
- All git tests use the real `git` binary (2.55.0 present) against temp dirs created under `std::env::temp_dir()`; never mock git.
- Git write ops call `git` CLI with argv arrays (no shell). Read ops: git CLI machine-readable formats (`-z`, `--porcelain`, custom `--format`); do not use gix/git2 for Phase 1.
- Set `GIT_TERMINAL_PROMPT=0`, `LC_ALL=C`, `LANG=C` on git commands; parse `-z` outputs only.
- Unverified git/claude behavior must not be documented as fact; note `[待实测]` in comments where relevant.
- Public API must match the interfaces listed per task so later tasks integrate without rework.
- V1 scope hard boundary: no Codex, no VS Code extension, no Team Server, no message bus, no task DAG, no auto-merge, no GUI.
- Commit after each task (include `Co-Authored-By: Claude Opus 5 <noreply@anthropic.com>` in message). Do not push.

## Workspace layout

```
Cargo.toml                         [workspace]
crates/basaka-core/                domain types, events, errors (no I/O, no git)
crates/basaka-git/                 git CLI wrapper + parsers + preflight (pure lib)
crates/basaka-engine/              event store, projection, repo service, merge gate, local server
```

Workspace dependencies (pin at latest resolvable):
serde = { version = "1", features = ["derive"] }, serde_json = "1",
thiserror = "2", chrono = { version = "0.4", features = ["serde"] },
uuid = { version = "1", features = ["v4", "serde"] },
rusqlite = { version = "0.32", features = ["bundled"] } (engine only),
tokio = { version = "1", features = ["rt-multi-thread", "macros", "sync", "time", "net", "io-util", "process"] },
axum = "0.7" (engine only), notify = "6" (engine only).

## Task 1 — Workspace scaffold + basaka-core

Deliver:
- Root `Cargo.toml` workspace + three empty crates compiling (`cargo check` green).
- `basaka-core` modules: `ids`, `git`, `worktree`, `lane`, `agent`, `merge`, `event`, `error`.
- Types (serde camelCase or snake_case consistent, document with `#[serde(rename_all)]`):
  - ids: `pub type RepoId = String; pub type WorktreeId = String; pub type ConversationId = String; pub type RunId = String; pub type MergeGateId = String; pub type Sha = String; pub type RefName = String;`
  - git: `RefKind { Branch, Tag, Remote }`, `RefEntry { name, kind, target_oid, peeled_oid: Option<String> }`, `CommitInfo { oid, parents: Vec<String>, author_ts: i64, committer_ts: i64, subject: String, refs: Vec<String> }`
  - worktree: `HeadState { Branch { ref_name, oid }, Detached { oid }, Unborn { ref_name } }` (serde tag = "kind"), `IndexState { staged_count, conflicted_count }`, `WorkingState { unstaged_count, untracked_count, dirty }`, `WorktreeInfo { id, repo_id, path, git_dir, is_main, locked, prunable, head, index_state, working_state, branch_checked_out: Option<String> }`, `RepositoryInfo { id, root_path, git_dir, common_dir, is_bare, is_unborn, git_version }`
  - lane: `LaneKey`, `LaneDisplayConfig { key, title, color, order, hidden }`, deterministic `derive_lanes(repo_id, worktrees, local_branches) -> Vec<Lane>` (rules: `wt:<id>` lane per worktree; local branch without worktree -> `ref:<name>`; worktree + checked out branch -> `wt:<id>+ref:<name>`; hidden override applied)
  - agent: `ObservationLevel { FullHook, Transcript, PtyTitle, LaunchOnly }` (Ord: FullHook highest), `ConversationKind { Top, Lane }`, `ConversationState`, `RunState` state machine (`can_transition(from, to) -> bool`)
  - merge: `MergeStrategy { MergeCommit, FastForward, Squash }`, `MergeGateState`, `MergeGateState::can_transition(from, to) -> bool`, `MergeGate` struct (per DOMAIN_MODEL 2.8), `ConflictFile { path, kind? }`, `PreflightSnapshot` (per GIT_ENGINE_SPEC 6.1; include source/target ref+oid, merge_base, checked_out_in, index/working states, merge_tree { tree_oid, clean, conflicts }, config { merge_ff, autocrlf }, merge_strategy)
  - event: `EventSource { Hook, Transcript, Pty, Engine, Git, User }`, `DedupKind { Exact, Heuristic, None }`, `EventEnvelope { id, seq, version, ts, source, source_event_id, repo_id, worktree_id, lane_key, conversation_id, run_id, session_id, correlation_id, causation_id, dedup, payload }`, `EventPayload` enum `#[serde(tag = "type", content = "payload")]` with snake_case names for v0.1 events: repo.opened, repo.scan_completed, ref.updated, graph.loaded, worktree.created, worktree.removed, worktree.head_changed, worktree.dirty_changed, worktree.busy, commit.created, files.changed, conversation.created, conversation.state_changed, run.created, run.started, run.state_changed, run.exited, agent.started, agent.exited, session.bound, session.resumed, session.observation_degraded, session.observation_recovered, session.output, merge_gate.created, merge_gate.preflighted, merge_gate.conflict, merge_gate.stale, merge_gate.ready, merge_gate.approved, merge_gate.merging, merge_gate.merged, merge_gate.failed, merge_gate.cancelled, merge_gate.rejected, merge_gate.recovered. Payloads per EVENT_SPEC sections 3.1–3.5.
  - error: `BasakaError` (thiserror) with codes: GitNotFound, NotARepo, UnsupportedGitVersion, GitBusy, ConflictStateChanged, WorktreeDirty, WorktreePathExists, BranchCheckedOut, RefCasFailed, MergeConflict, CommandFailed{code,stderr}, Timeout, Io, Serde, Internal, Unsupported. `code() -> &'static str`.
- Unit tests: serde round-trip for EventEnvelope variants, HeadState tagged JSON shape, state machine allowed/disallowed transitions, lane derivation incl. overrides.
- Acceptance: `cargo test -p basaka-core` green; cargo check workspace green.

## Task 2 — basaka-git: open, scan, refs, worktrees, worktree create/remove

Deliver (`crates/basaka-git`):
- `cmd.rs`: `GitCmd::new(cwd)` / `run(args: &[&str]) -> Result<CmdOutput { code, stdout: Vec<u8>, stderr: String }>`; sets env GIT_TERMINAL_PROMPT=0, LC_ALL=C, LANG=C; argv only; optional timeout (kill on expiry maps to Timeout). `run_checked` maps non-zero exit to `CommandFailed`.
- `open(path) -> Result<GitRepo>`: validate via `git rev-parse --git-common-dir` / `--show-toplevel` (handle failure with NotARepo), detect bare, unborn (`git rev-parse --verify HEAD` fails -> unborn), git version (`git --version` parse; < 2.38 -> UnsupportedGitVersion [待实测 minimum for merge-tree --write-tree]); repo id = first 16 hex of stable hash of canonical common_dir (implement simple FNV/sha-free hash or use format; must be deterministic) — may use std DefaultHasher? Not stable across runs; use a small FNV-1a implementation.
- `list_refs() -> Result<Vec<RefEntry>>`: `git for-each-ref --format=%(refname)%00%(objectname)%00%(objecttype)%00%(*objectname)%00%(symref)` parse; classify Branch/Tag/Remote; peeled oid for annotated tags (empty -> None); skip symbolic refs.
- `list_worktrees() -> Result<Vec<WorktreeInfo>>`: `git worktree list --porcelain` parse blocks (worktree/branch/detached/HEAD/bare/locked/prunable); per worktree gather status via `git -C <path> status --porcelain=v2 -z --branch`:
  - index state from records `1` (staged counts tracked via XY), `u` (unmerged -> conflicted), `2` renames; working state from `1`/`2` Y != '.', `?` untracked; `dirty = any of staged/unstaged/untracked/conflicted`.
  - HEAD from `# branch.head` (`(detached)` -> Detached), `# branch.oid` (`(initial)` -> Unborn).
  - primary worktree is_main = first entry of worktree list.
  - worktree_id = deterministic from repo_id + normalized path.
  - prunable/locked from porcelain flags.
- `scan() -> Result<ScanResult { repository: RepositoryInfo, refs: Vec<RefEntry>, worktrees: Vec<WorktreeInfo> }>`.
- `worktree_create(&self, path: &Path, spec: WorktreeCreateSpec { branch: WorktreeBranch { New(String) | Existing(String) | Detached }, start_ref: Option<String> }) -> Result<WorktreeInfo>`; pre-checks: path exists and non-empty -> WorktreePathExists; branch already checked out -> BranchCheckedOut; run `git worktree add` with argv combination; rescan and return created info.
- `worktree_remove(&self, worktree_path: &Path, force: bool) -> Result<()>`; never auto-delete branch; run `git worktree remove [--force] <path>`; propagate errors as CommandFailed.
- `fetch_worktree_status(path) -> Result<(HeadState, IndexState, WorkingState)>` reusable.
- Tests (real git temp repos; include helper `TestRepo` in tests/common):
  - open normal repo, non-repo error, empty/unborn repo, bare repo open error/flag.
  - refs: branches, lightweight tag, annotated tag peeled, remote ref.
  - worktree add new branch, existing branch, detached, already checked out branch error, non-empty dir error; remove clean; remove dirty fails without force.
  - status: staged/unstaged/untracked/conflict (create a merge conflict in repo) counts + dirty.
  - worktree head per-worktree differs after commits.
- Acceptance: `cargo test -p basaka-git` green; no warnings.

## Task 3 — basaka-git: graph, diff, preflight

Deliver:
- `graph.rs`: `graph_page(tips: &[String], limit: usize, skip: usize) -> Result<Vec<CommitInfo>>` using `git rev-list --topo-order --parents --format=...` or `git log` with NUL separators (pick stable parse; test with merge commits); `graph_incremental(new_tips, known_oids: &HashSet<String>, limit) -> Result<Vec<CommitInfo>>` via `rev-list new --not known` (exclude known boundary); tips default = all refs + worktree HEADs (helper `all_tips`).
- `diff.rs`: `FileDiff { path, old_path: Option<String>, binary: bool, hunks: Vec<Hunk { header, old_start, old_lines, new_start, new_lines, lines: Vec<DiffLine { kind: Context|Add|Del, old_no: Option<u32>, new_no: Option<u32>, text: String }> }> }`; `diff_commit(oid)` (root commit vs empty tree), `diff_worktree(path, scope: Staged|Unstaged|All)` including untracked files as new-file diffs, `diff_branch(worktree_path, base: &str, branch: &str)` = `git diff base...branch` (three-dot, merge-base semantics). Binary files flagged (`Binary files` marker in porcelain? for patch: `GIT binary patch` or "Binary files ... differ") — detect and set binary=true without parsing hunks.
- `merge.rs`: `preflight(worktree_path, source_ref, target_ref, strategy) -> Result<PreflightSnapshot>`:
  - resolve oids via `git rev-parse <ref>^{commit}`;
  - merge_base via `git merge-base target source`;
  - run `git merge-tree --write-tree target_oid source_oid` [待实测 output format]: exit code 0 = clean, 1 = conflicts, parse first line as tree oid, conflict sections (`CONFLICT (kind): ...` and file names) — record clean/conflicts; if command unsupported -> CommandFailed;
  - gather source worktree (if checked out) and target worktree (checked_out_in) status; config read via `git config --get merge.ff` / `core.autocrlf` (None allowed);
  - snapshot_digest() helper: deterministic hash (FNV-1a hex) over stable fields (source/target oid, merge_base, target checked_out_in + its head/index/working, source worktree state, merge_ff, strategy) for stale checks.
- Tests: linear + merge graph, pagination, incremental with new commit; diff commit (modify/delete/add/rename not required), worktree staged/unstaged/untracked, branch diff; preflight clean, textual conflict, modify/delete conflict, stale digest changes when target moves or worktree dirty; annotated tag resolution unaffected.
- Acceptance: `cargo test -p basaka-git` green; documented `[待实测]` notes where git format assumptions exist.

## Task 4 — basaka-engine: event store, projection, service scan loop, locks

Deliver (`crates/basaka-engine`):
- `store.rs`: SQLite via rusqlite (bundled). Tables per EVENT_SPEC §5 (`events`, plus projections `repos`, `worktrees`, `refs`, `merge_gates`, `lanes_display`). `EventStore::open(path)`, `append(envelope_fields, payload) -> Result<EventEnvelope>` (assigns seq via AUTOINCREMENT, id ULID-like — uuid v7 not in uuid 1.23? use `uuid::Uuid::new_v4().to_string()` if no ulid crate), dedupe unique (source, source_event_id), transactional event+projection update, `replay(from_seq, to_seq)`, `latest_seq()`, `subscribe` via tokio broadcast channel, `resync` snapshot read. If `rusqlite` bundled fails to compile on this machine, stop and report BLOCKED with the compiler error (do not silently switch storage).
- `projection.rs`: apply(envelope) updating projection tables; rebuild from events (`rebuild()`).
- `service.rs`: `RepoService` (tokio): open repo, hold per-repo `tokio::sync::Mutex` operation lock + `.basaka/locks/<repo>.lock` advisory file lock (simple create_new lock file with pid, remove on drop; stale lock handling: if file exists report GitBusy) — file lock may be simplified to engine-internal lock + note; `scan_now(trigger)` calls basaka_git::scan, diffs against projection, emits events (repo.opened, ref.updated, worktree.created/removed/head_changed/dirty_changed, commit.created); `graph_page`; `worktree_create/remove` wrapped with lock + pre-scan verify + post-scan; periodic reconciliation task (interval configurable, default 5s) that triggers scan; `EventStore` accessor.
- Tests: event append/seq monotonic/dedupe/replay; projection rebuild equals incremental; service open on temp repo emits repo.opened; external `git commit` followed by scan_now emits ref.updated + commit.created + worktree head changed; worktree_create emits worktree.created; lock contention returns GitBusy.
- Acceptance: `cargo test -p basaka-engine` green; workspace tests green.

## Task 5 — basaka-engine: MergeGate state machine + execution + local service skeleton

Deliver:
- `merge_gate.rs`: create gate (Draft) -> preflight (Conflict|Ready|Stale), stale check by re-snapshot digest, approve (re-validate -> Approved or Stale), execute:
  - Path A target branch checked out in a worktree: require that worktree index/working clean (no staged/unstaged/untracked; if dirty -> Failed/Ready with WorktreeDirty); run `git merge` in target worktree under lock with strategy flags (`--no-ff` for MergeCommit, `--ff-only` for FastForward, `--squash` + commit for Squash [待实测]) and re-scan; verify target ref tip moved as expected; emit merging -> merged/failed.
  - Path B target not checked out: `git merge-tree --write-tree` tree + `git commit-tree` (MergeCommit) / ff (FastForward) / squash commit (Squash) + `git update-ref <ref> <new> <old>` CAS; CAS failure -> Stale; emit merged{mode:"cas_ref_update"}.
  - Recover on start: gates in Merging -> compare target ref with intent old/new oid -> Merged/Failed/Stale + merge_gate.recovered.
  - Every transition writes event.
- `server.rs`: minimal local HTTP server with axum: bind 127.0.0.1 ephemeral or configured port; token auth (`Authorization: Bearer <token>`, token file path from env `BASAKA_TOKEN_FILE` or generated and written to `~/.basaka/engine.token [待实测 perms]`); Origin/Host validation; endpoints: `POST /rpc` {method, params} covering: repo.open, repo.scan, graph.page, refs.list, worktree.list, worktree.create, worktree.remove, status.get, diff.commit, diff.worktree, diff.branch, merge.preflight, merge.approve, merge.execute, merge.cancel, events.subscribe (long-poll or simple JSON array since_seq — v0.1 minimal: `GET /events?since_seq=N&limit=M` returning events and a WebSocket can follow later; choose simplest testable), reject missing/bad token (401), reject bad Origin (403). CLI binary `basaka-engine` that starts server with `--repo <path> --port 0 --token-file <path>` and prints listening address JSON on stdout.
- Tests: state machine transitions; path A merge success (merge commit), dirty target rejected; path B merge clean via CAS, CAS conflict -> Stale; stale after external target advance; conflict blocks approve; recover cases; server auth 401/403; rpc round-trip open+scan+worktree list; events since_seq.
- Acceptance: `cargo test --workspace` green; `cargo build --workspace` green.
