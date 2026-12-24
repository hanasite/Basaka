# Phase 5 Implementation Plan — Stability, Release Gate & v0.1.0

**Goal:** Close the v0.1 release gate: engine startup orphan reconciliation, engine logging + `basaka logs export`, CLI `--version`, security/boundary/crash/fuzz/soak tests, scripted main-scenario E2E, Windows NSIS installer, consolidated docs (`KNOWN_LIMITS`, `RELEASE_CHECKLIST`, `PHASE5_NOTES`, `CHANGELOG`), and the `v0.1.0` tag + GitHub release.

**Architecture:** Engine hardening is additive (`logging.rs`, orphan reconciliation in `RunManager::new`, CLI subcommands). Release-gate tests live in `crates/basaka-engine/tests/phase5_*.rs` and `apps/web/tests/integration/main-scenario.e2e.test.ts`. Packaging flips Tauri `bundle.active` on with NSIS target and pre-seeds the NSIS toolchain cache if direct GitHub downloads are blocked (use `https://gh-proxy.com/` for tool downloads).

**Tech Stack:** existing stack + Tauri bundler (NSIS), Rust 1.96, pnpm 11, Vitest 5, real `git` 2.55.

**Spec:** `docs/MVP_SCOPE.md` §Phase 5, `docs/PLATFORM_COMPAT.md` §8/§10, `docs/PHASE2_NOTES.md`/`PHASE3_NOTES.md`/`PHASE4_NOTES.md` pending lists.

## Global Constraints

- Worktree root: `F:/kakuns开源项目/Basaka/.worktrees/phase5` (branch `feat/phase5-release`, base `00e6bf3`).
- Cargo env for every command: `export RUSTUP_HOME=/d/Rust/.rustup CARGO_HOME=/f/.cargo`. Node 26 + pnpm 11; pnpm store on F:. **Keep large outputs (targets, installers, caches) on F:**; never fill C:/D: (C: ~15G free). Small tool caches (<200MB, e.g. NSIS) may go to the default cache location.
- Do NOT run `git` mutation commands (commit/tag/push/merge) from subagents — the controller commits, merges, tags and pushes.
- Do NOT invoke the real `claude` CLI (quota); use `basaka-fixture-agent` (`crates/basaka-engine/tests/support/fake_agent.rs`) as `BASAKA_CLAUDE_BIN`.
- Real `git` only in tests; temp dirs cleaned; no secrets (engine token, provider token, hook token, env values) in logs, exports, events, or docs.
- ASCII source (Chinese docs allowed as existing docs are Chinese). Existing 322 Rust tests + 140 web tests + 8 integration scenarios must stay green.
- No new heavyweight dependencies unless required; prefer std + existing deps.

## Review Focus

- **Orphan reconciliation must be idempotent and crash-safe**: engine restart after hard kill never leaves a run stuck "live"; processes still alive are reported, never silently killed; a second restart appends no duplicate events (Task S1 + S2 tests).
- **Logs/exports never leak secrets**: no bearer tokens, hook tokens, provider env values, or hook bodies in `engine.log`, rotated logs, or `diagnostics.json` (Task S1 tests).
- **Security on every endpoint**: `/rpc`, `/events`, `/ws`, `/hook` all reject missing/wrong token (401) and foreign `Origin`/`Host` (403) — including WS before upgrade (Task S2).
- **Soak run integrity**: 1h soak must report zero WS seq gaps, zero lost events, zero engine crashes, projection == git at the end, and bounded RSS growth; the soak test itself must print a machine-readable summary (Task S3).
- **Installer usability**: `Basaka_0.1.0_x64-setup.exe` (or documented fallback) exists, launches the app against a running engine, and the release notes state exactly what was and was not verified on this machine (Task S5).

---

### Task S1: Engine logging, startup orphan reconciliation, CLI `--version` / `logs export`

**Files:**
- Create: `crates/basaka-engine/src/logging.rs`
- Modify: `crates/basaka-engine/src/lib.rs` (module + re-exports), `crates/basaka-engine/src/runs.rs` (reconcile in `RunManager::new`), `crates/basaka-engine/src/server.rs` (log lifecycle/RPC errors), `crates/basaka-engine/src/bin/basaka-engine.rs` (`--version`), `crates/basaka-engine/src/bin/basaka-hook.rs` (`--version`), `crates/basaka-engine/src/bin/basaka.rs` (`--version`, `logs export`)
- Create: `crates/basaka-engine/tests/phase5_logging.rs`

**Interfaces:**
- `logging.rs` (public via `basaka_engine`):
  - `pub const LOG_FILE_NAME: &str = "engine.log"; pub const LOG_ROTATE_BYTES: u64 = 2 * 1024 * 1024;`
  - `pub fn logs_dir() -> Result<PathBuf>`: `BASAKA_LOG_DIR` > `<home>/.basaka/logs` (`HOME`/`USERPROFILE`).
  - `pub fn init_logging() -> Result<()>`: create dir, record path globally (OnceLock), write one start line `info [engine] logging initialized version=<ver>`.
  - `pub fn log_line(level: &str, category: &str, message: &str)`: single-line sanitized (strip `\r\n`→space), timestamp `YYYY-MM-DDTHH:MM:SSZ`, append to `engine.log` + `eprintln!`. Rotate: if current size + line > `LOG_ROTATE_BYTES`, rename `engine.log`→`engine.log.1` (replace) before writing. Never panics on I/O failure.
  - `pub struct ExportReport { output_dir: PathBuf, files: Vec<String>, diagnostics_path: PathBuf }` (Serialize, snake_case) and `pub fn export_logs(output_dir: &Path) -> Result<ExportReport>`: copies every `*.log*` file from `logs_dir()` into `output_dir/logs/`; writes `output_dir/diagnostics.json` with `{basaka_version, os, arch, git_version (best-effort `git --version`), exported_at, log_files}`; must NOT contain any token or env value.
  - Call sites (keep modest): `server.rs` start + `repo.open` + RPC dispatch errors (`method`, `code`, never params) + WS auth rejections (no token) + merges execute result; `runs.rs` run start / stop / exit / orphan reconcile.
- `runs.rs`: in `RunManager::new` after building, call `reconcile_orphaned_runs(&manager)?` (private fn, also exposed as `RunManager::reconcile_orphaned_runs(&self) -> Result<usize>`):
  - Iterate `list_runs(None)?`; for each `run.state.is_live()`: `process_alive(pid)` (Windows `kernel32` `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` + `GetExitCodeProcess == STILL_ACTIVE` + `CloseHandle` via `#[link(name = "kernel32")]`; Unix `libc::kill(pid, 0)` with `EPERM` treated alive). Append `run.state_changed { run_id, state: failed, reason }` where reason is `"orphaned: engine restarted"` (pid dead or None) or `"orphaned: process still running (pid N); not killed"`, plus `run.exited { run_id, exit_code: null, signal: Some("orphaned"), duration_ms: 0 }`; if the run's conversation state is `active`, append `conversation.state_changed { conversation_id, state: idle }`. Source `Engine`, `dedup: none`. Return count reconciled. Second call on the same store returns 0 (runs now failed).
- CLIs: `basaka-engine --version|-V` → `basaka-engine 0.1.0`; `basaka-hook --version|-V` → `basaka-hook 0.1.0`; `basaka --version|-V` → `basaka 0.1.0`; `basaka logs export --output <dir> [--json]` → calls `export_logs`, prints human summary or JSON `ExportReport`.
- [ ] **Step 1: failing unit/integration tests** (`phase5_logging.rs`): log_line writes line with level/category/ts and strips newlines; rotation at threshold leaves `engine.log.1` and new `engine.log`; export copies logs + writes diagnostics without token-like strings (write a fake secret into env? assert log output never contains values of `BASAKA_ENGINE_TOKEN`/`ANTHROPIC_AUTH_TOKEN` given to engine); CLI `--version` outputs for three binaries; `logs export --json` writes report.
- [ ] **Step 2: implement logging + CLI**; tests green.
- [ ] **Step 3: orphan reconciliation tests** (in `phase5_logging.rs` or new `phase5_crash.rs` per Task S2; at minimum unit-level using `ConversationStore` APIs / event appends to build a persisted live run then `RunManager::new`): dead pid + alive pid (use current test process pid as alive) → state failed with right reason, run.exited orphaned, conversation idle; repeat new() → 0 reconciled, no extra events.
- [ ] **Step 4: run `cargo test --workspace -j 4` + `cargo clippy -p basaka-engine --all-targets -j 4` (0 new warnings); commit** `feat(engine): add logging, log export, cli version and orphan reconciliation`.

---

### Task S2: Release-gate Rust tests — security, boundaries, crash/orphans, fuzz

**Files:**
- Create: `crates/basaka-engine/tests/phase5_security.rs`, `crates/basaka-engine/tests/phase5_boundaries.rs`, `crates/basaka-engine/tests/phase5_crash.rs`, `crates/basaka-engine/tests/phase5_fuzz.rs`
- Modify: `docs/PLATFORM_COMPAT.md` §8 status column (mark verified `[已实测 2026-12-24]` or actual deviation), `docs/PLATFORM_COMPAT.md` §4/§5 notes if verified.

**Interfaces / scenarios:**
- `phase5_security.rs`:
  - Start server with known token; assert `/rpc` (`repo.open`), `/events`, `/hook`, and WS `/ws` handshake all reject: missing Authorization (401), wrong token (401), `Origin: https://evil.example` (403), `Host: evil.example` (403); valid token accepted; `/hook` with wrong per-run token 401 (reuse patterns from `phase2_rpc.rs`/`phase3_ws.rs`).
  - Token rotation via restart: write token A to file, `load_or_create_token` → start server A; rewrite file with token B, start server B on new port (or restart) → old token A rejected, B accepted. Document rotation = rewrite `~/.basaka/engine.token` + restart engine.
  - Assert no token value appears in events (`events.subscribe`) or log file when `BASAKA_LOG_DIR` points to temp.
- `phase5_boundaries.rs` — one test per PLATFORM_COMPAT §8 row (real git):
  - unborn/empty repo: `repo.open` succeeds, `graph.page` empty, worktree.create rejected; bare repo: open reports `is_bare: true` (document v0.1 behavior: read-only; worktree.create rejected); submodule: opened, status/submodule treated as path (create submodule via `git -c protocol.file.allow=always submodule add`), no crash, dirty counts sane; nested repo: directory containing `.git` treated as normal entry; non-empty worktree dir → `WORKTREE_PATH_EXISTS`; branch already checked out → `BRANCH_CHECKED_OUT`; worktree directory manually deleted → `prunable` reported in `worktree.list`, not auto-removed; detached HEAD worktree → listed/displayed and commit lands detached; in-progress merge (`MERGE_HEAD` exists after conflict, or `git merge --no-commit` state) → repo opens, status shows conflicted count, UI data present, v0.1 doesn't auto-resolve; invalid-UTF-8 filename → if creatable on Windows via `git update-index --add --cacheinfo` with octal path (or document platform limitation + rely on lossy parser unit test), assert no panic; large binary file diff → `binary: true`, no full text.
  - Update the status cell for each row in `docs/PLATFORM_COMPAT.md` §8 with the actual tested behavior (and note any row not automatable on Windows).
- `phase5_crash.rs`:
  - Kill agent externally (spawn fixture `interactive` via a run, kill its pid with `taskkill /PID <pid> /F`/kill) → `run.exited` event arrives and run state becomes completed/failed (not stuck live).
  - Hard-kill engine child process while a run is live → restart engine on same `BASAKA_HOME`/token file → old run is failed with orphaned reason (either alive-pid message if agent survived, or dead), `run.list` has no live state; old agent process (if any) cleaned up by test; a new run can start on the same conversation.
  - Process tree cleanup: fixture `spawn-child` mode spawns a child sleeper and writes its pid to `FAKE_AGENT_CHILD_PID_FILE`; `run.stop` → both root and child pids dead within timeout (no orphan).
- `phase5_fuzz.rs`: deterministic seeded (LCG, fixed seed) 40-step random external git op sequence on a temp repo opened in engine (ops: write/modify/stage/commit on main, create branch, checkout branch, merge clean branch, create/remove extra worktree via git CLI, tag); after each step run `repo.scan` (`basaka-engine` RPC or `RepoService::scan_now`), then assert projection (`store.resync(Some(repo_id))` refs/worktrees and `graph.page` top commits) equals real `git for-each-ref`, `git worktree list --porcelain`, `git rev-list --all -n 50`; no lock errors/crashes; print final op count.
- [ ] **Step 1: write tests; run each file individually, fix genuine engine gaps (or document deviation honestly); all green.**
- [ ] **Step 2: update `docs/PLATFORM_COMPAT.md` statuses; commit** `test(engine): add phase 5 security, boundary, crash and fuzz release-gate tests`.

---

### Task S3: 1h soak harness + run

**Files:**
- Create: `crates/basaka-engine/tests/phase5_soak.rs` (`#[ignore]` test, env `BASAKA_SOAK_SECONDS` default 3600, `BASAKA_SOAK_COMMIT_INTERVAL_SECS` default 5)
- Modify: `docs/PHASE5_NOTES.md` (created in S5; controller merges results)

**Behavior:**
- Temp repo + spawn real `basaka-engine` child binary (`env!("CARGO_BIN_EXE_basaka-engine")`, `--repo <repo> --port 0 --token-file <tmp>`; env `BASAKA_HOME`, `BASAKA_USER_CLAUDE_SETTINGS` temp `{}`, `BASAKA_CLAUDE_BIN=basaka-fixture-agent`, `FAKE_AGENT_MODE=interactive`, `BASAKA_LOG_DIR=<tmp/logs>`); parse address/token; open WS (`tokio-tungstenite`) subscribed from 0 tracking strictly contiguous seq + counting events; create 2 worktrees + 2 conversations + 2 runs (keep both agents live).
- Loop until duration: every `commit_interval` alternate worktree: write/append a file + `git commit` (external git ops) and send `ping\r` to one run via WS `run.input`; every ~30s burst: write 20 files quickly (dirty churn) + 10 pings; consume `run.output` and assert `PONG` chunks keep arriving; every 60s: engine RPC health (`refs.list`), verify refs equal `git for-each-ref`, verify WS has no gap/resync; sample engine RSS (Windows via `powershell -NoProfile -Command "(Get-Process -Id <pid>).WorkingSet64"`, fallback skip on failure).
- End: assert zero WS gaps, zero resyncs, engine process alive & no error exit, all external commits observed as `commit.created` events (count matches), final projection == git, stop runs, kill engine; print summary line(s): `SOAK_OK seconds=.. events=.. commits=.. pongs=.. rss_start_mb=.. rss_end_mb=.. max_gap=0`.
- Controller runs: `BASAKA_SOAK_SECONDS=3600 cargo test -p basaka-engine --test phase5_soak -- --ignored --nocapture` in background early and collects the final line into `docs/PHASE5_NOTES.md`.
- [ ] **Step 1: implement harness; smoke-run with `BASAKA_SOAK_SECONDS=20` → `SOAK_OK`, fix issues.**
- [ ] **Step 2: commit** `test(engine): add 1h soak harness for runs, watcher and ws event stream` *(then controller launches the 3600s run)*.

---

### Task S4: Scripted main-scenario E2E (v0.1 acceptance steps 1–8)

**Files:**
- Create: `apps/web/tests/integration/main-scenario.e2e.test.ts`
- (Do not edit README/docs; report notes for S5.)

**Scenario (real engine child + fixture agent as claude CLI; simulate agent file edits with `git`/fs in worktrees):**
1. Open existing repo → `graph.page` + `computeLayout` shows commits (step 1).
2. Create worktrees A (`feat/a`) and B (`feat/b`) → lanes appear for both (step 2).
3. Start conversations + runs in A and B (`conversation.create` + `run.start`), both live in parallel; `run.snapshot` live true for each (step 3).
4. Both "agents" change files and commit via git CLI in their worktrees; `commit.created`, `worktree.head_changed`, `worktree.dirty_changed` events arrive over WS; layout/head reflect new commits; runsStore reflects run states; stop runs → `run.exited` (step 4).
5. Review A diff via `diffBranch('refs/heads/feat/a', 'refs/heads/main')` + `summarizeDiff`; merge A→main: `mergePreflightNew` clean → `mergeApprove` → `mergeExecute` → merged; main ref == result_oid (step 5).
6. Make B conflicting with main (`feat/b` modifies same line as main's new change), preflight B → `conflict` with file list; `mergeExecute` fails, main unchanged; mergeStore state fold ends in `conflict` (step 6).
7. Simulate closing/reopening Desktop: disconnect bridge + new bridge; re-run open/snapshot + `subscribeEvents(lastSeq)` → state (graph, worktrees, gates, runs) identical, no lost events (step 7).
8. External terminal git op: commit in main worktree → detected and shown within 6 s (step 8).
- [ ] **Step 1: write test; run `pnpm --filter @basaka/web test:integration` (all 3 integration files pass).**
- [ ] **Step 2: commit** `test(web): script v0.1 main acceptance scenario end to end`.

---

### Task S5: Release packaging, docs, installer

**Files:**
- Modify: `apps/desktop/src-tauri/tauri.conf.json` (bundle.active true, targets `["nsis"]`, publisher/copyright/category/shortDescription/longDescription/licenseFile, window minWidth/minHeight), `apps/desktop/package.json` (version 0.1.0 check), `apps/web/package.json` (version 0.1.0 if missing), `README.md`, `docs/PLATFORM_COMPAT.md` (only §5/§4 factual notes if verified changes)
- Create: `docs/KNOWN_LIMITS.md`, `docs/RELEASE_CHECKLIST.md`, `docs/RELEASE_NOTES_v0.1.0.md`, `docs/PHASE5_NOTES.md`, `CHANGELOG.md`
- Build output: `apps/desktop/src-tauri/target/release/bundle/nsis/Basaka_0.1.0_x64-setup.exe` (or documented fallback artifact on F:)

**Work:**
- Investigate Tauri NSIS bundling offline constraints: direct `github.com` downloads fail here (`curl` = 000) but `https://gh-proxy.com/https://github.com/...` works. Try `pnpm --filter @basaka/desktop tauri build` first; if NSIS download fails, pre-download required tools via gh-proxy into Tauri's cache dir (e.g. `%LOCALAPPDATA%\tauri\NSIS\`, `nsis-3.zip` + `nsis_tauri_utils.dll` / plugins per tauri-bundler expectations), then rebuild. Keep added cache on C: under ~200MB; if a MSI/WiX alternative is easier offline, use it and document. Record exact commands/sizes/sha256 in `docs/PHASE5_NOTES.md`.
- Verify installer: silently install (`/S`), check installed exe under `%LOCALAPPDATA%\Basaka` (per-user) launches and stays alive ≥3s with a running engine (start engine with temp repo), then run uninstaller `/S` and confirm removal; if silent install is unsafe/unavailable on this machine, verify by extracting/checking NSIS archive + document manual step in `RELEASE_CHECKLIST.md` (state clearly what was verified vs manual).
- Docs:
  - `docs/KNOWN_LIMITS.md`: consolidate all `[pending verification]`/unsupported items (Windows-first; macOS/Linux untested; shared isolation caveats; real Claude interactive pending; WebView2 interactive IPC+WS smoke manual; 50k-commit frontend perf not benchmarked; single-repo window; no Codex/forge/PR/fetch/push/remote; merge UI lacks hunk-level conflict details, squash/ff-only only engine-tested; orphan processes reported not killed; logging is file-based, no UI log viewer; local HTTP on 127.0.0.1 not named pipe; single user token rotation = restart).
  - `docs/RELEASE_CHECKLIST.md`: release-gate table mapping each MVP_SCOPE Phase 5 gate to evidence (test command + result + date), soak result, installer result, manual GUI checklist for a clean Windows 11 machine (WebView2 present), signing note (unsigned installer → SmartScreen warning).
  - `docs/RELEASE_NOTES_v0.1.0.md`: user-facing highlights (Git canvas, worktrees, Claude Code runs + xterm, diff review + merge gate, install/quick start, known limits pointer, license).
  - `CHANGELOG.md` (Keep a Changelog style, `## [0.1.0] - 2026-12-24`, sections Added/Fixed/Changed summarizing Phases 1–5, including the two Phase 4 fixes).
  - `README.md`: status v0.1.0, download/install from release, features by area, quick start (web + desktop), build from source, tests, docs links, known limits.
  - `docs/PHASE5_NOTES.md`: engine logging/orphan behavior, security matrix, boundary table actual results, fuzz results, soak summary (fill from controller), packaging commands + artifact sha256 + install smoke result, pending manual items.
- [ ] **Step 1: configure bundle + produce installer.**
- [ ] **Step 2: verify installer (smoke) + record sha256/size.**
- [ ] **Step 3: write all docs; `pnpm web:build` + `pnpm --filter @basaka/desktop tauri build` final.**
- [ ] **Step 4: commit** `chore(release): v0.1.0 installer, docs, changelog and release checklist`.

---

## Release steps (controller, after merge to main)
1. Ensure all gates green on main: `cargo test --workspace -j 4`, `pnpm web:test`, `pnpm web:test:integration` (3 files incl. main scenario), soak `SOAK_OK`, installer artifact + sha256.
2. `git tag -a v0.1.0 -m "Basaka v0.1.0"`; `git push origin main v0.1.0`.
3. Create GitHub release `v0.1.0` via `gh release create` with installer asset + `docs/RELEASE_NOTES_v0.1.0.md` (if `api.github.com` unreachable directly, try via configured proxy/gh config; if release creation is impossible, push tag and document).
4. Update `.superpowers/PROGRESS.md` + memory; report honest gate status (what passed on this machine vs manual checklist).
