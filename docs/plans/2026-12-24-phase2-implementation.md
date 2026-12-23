# Phase 2 Implementation Plan — Claude Code Adapter + PTY + Session

Spec: docs/MVP_SCOPE.md (Phase 2), docs/DOMAIN_MODEL.md §2.6/2.7, docs/EVENT_SPEC.md §3.4/§6, docs/PLATFORM_COMPAT.md §4–§5, docs/spikes/2026-12-23-claude-code-probe.md (verified facts only)

## Global Constraints

- Worktree root: `F:/kakuns开源项目/Basaka/.worktrees/phase2` (branch `feat/phase2-agent`, HEAD 3a8a7ff).
- Every shell command running cargo: `export RUSTUP_HOME=/d/Rust/.rustup CARGO_HOME=/d/Rust/.cargo`.
- Rust edition 2021; ASCII-only source; comments only where non-obvious; mark unverified assumptions `[pending verification]`.
- Real `claude` CLI 2.1.357 is available and quota may be used ONLY in explicitly marked real-CLI tests; all other tests use fixtures recorded in `docs/spikes/fixtures/` or fake shell scripts.
- Verified facts that bind the design (from probe doc):
  - `CLAUDE_CONFIG_DIR=<dir>` isolates transcripts/settings/memory completely and does NOT read `~/.claude/settings.json`.
  - Authentication comes from the `env` block of `~/.claude/settings.json` (cc-switch proxy: ANTHROPIC_BASE_URL, ANTHROPIC_AUTH_TOKEN, model mappings, ENABLE_TOOL_SEARCH). Basaka must read that env block dynamically at launch and inject it (into `<CLAUDE_CONFIG_DIR>/settings.json` env and/or child process env); never persist the token to repo/logs/fixtures; never copy the user's `hooks` from `~/.claude/settings.json`.
  - `--settings <file>` is additive: hooks merge with project `.claude/settings.json` (project first, then cli), env conflicts are overridden by `--settings`; a hook-only `--settings` file does not clobber provider env.
  - `--session-id <uuid>` fixes the session id; `--resume <id>` keeps the same id and appends to the same transcript. `-p` mode still writes transcripts.
  - Reliable hook events: SessionStart (startup/resume), UserPromptSubmit, PreToolUse, PostToolUse, PostToolUseFailure, PermissionRequest, SubagentStart, SubagentStop, Stop, SessionEnd. Notification is NOT reliable (do not depend on it). Windows executes hook commands through PowerShell; quotes inside the command break parsing (use simple commands with no double quotes; paths without spaces or PowerShell-safe single quoting); each hook adds ~300-400 ms.
  - Transcript path: `<CLAUDE_CONFIG_DIR>/projects/<cwd-slug>/<session-id>.jsonl`; record types are many — parse a whitelist (`user`, `assistant`, `system`) and ignore unknown types. Subagent transcripts: `projects/<slug>/<sid>/subagents/agent-<id>.jsonl`.
  - Auto-memory is keyed by cwd slug (per worktree).
  - Windows PTY: ConPTY works; interactive launch needs trust/onboarding pre-seeded in `<CLAUDE_CONFIG_DIR>/.claude.json` (forward-slash path keys) or the trust dialog blocks. Ctrl-C semantics: idle double Ctrl-C exits (0), running single Ctrl-C interrupts the current turn only.
- Scope hard boundary: Claude Code only; no Codex/VS Code/Team/message bus/task DAG/auto-merge; no GUI (Phase 3). Do not change basaka-git/basaka-core behavior except additive types needed and reported.
- Public APIs named below must match so later tasks integrate.
- Commit per task with `Co-Authored-By: Claude Opus 5 <noreply@anthropic.com>`; do not push.

## Workspace layout additions

```
crates/basaka-agent/     adapter trait, capabilities, signal normalization, priority resolver, Claude adapter, transcript parser
crates/basaka-engine/    + pty.rs, runs.rs (Run lifecycle), hooks_server route, isolation/config dir management
crates/basaka-engine/src/bin/basaka-hook.rs  (hook shim binary forwarding hook stdin to engine)
```

Workspace deps to add: portable-pty = "0.8" (or latest resolvable), tokio-util if needed, sha2/hex (already cached sha2 0.10, hex 0.4), fs2 not needed (Phase 1 lock exists).

## Task 1 — basaka-agent core: adapter contract, signals, priority resolver, degradation

Deliver:
- New workspace crate `crates/basaka-agent` (depends on basaka-core only).
- `adapter.rs`:
  - `AgentCapabilities { hooks: bool, transcript: bool, pty_status: bool, resume: bool, session_id_preassign: bool }`
  - `AgentDetect { installed: bool, version: Option<String>, path: Option<PathBuf> }`
  - `LaunchPlan { program: PathBuf, args: Vec<String>, env: BTreeMap<String,String>, env_removed: Vec<String>, cwd: PathBuf, config_dir: Option<PathBuf> }`
  - `trait AgentAdapter: Send + Sync { fn id(&self) -> &'static str; fn display_name(&self) -> &'static str; fn detect(&self) -> AgentDetect; fn capabilities(&self) -> AgentCapabilities; fn build_launch(&self, profile: &AgentProfile, ctx: &LaunchContext) -> Result<LaunchPlan, BasakaError>; }`
  - `LaunchContext { worktree_path, config_dir: PathBuf, conversation_id, resume_session_id: Option<String>, hook: Option<HookWiring> }`; `HookWiring { command: String, env: BTreeMap<String,String> }`.
- `signal.rs`: unified `AgentSignal` enum independent of provider: `SessionStarted{source}`, `TurnStarted`, `ToolRequested{name,input_digest}`, `ToolFinished{name}`, `PermissionRequested{tool}`, `SubagentStarted{agent_id,parent}`, `SubagentStopped`, `TurnCompleted`, `SessionEnded{reason}`, `WaitingForInput`, `Raw{kind,summary}` — plus `SignalSource { Hook, Transcript, Pty, Process }` and `observed_level(source) -> ObservationLevel`.
- `resolver.rs`: `ObservationTracker` per run: tracks current ObservationLevel; `on_signal(&mut self, signal, source) -> ResolverOutput { state_change: Option<RunState>, degraded: Option<DegradeEvent>, recovered: Option<RecoverEvent>, emit_signals }` implementing: hook > transcript > pty > process; high-priority silent > threshold (default 120s, configurable) degrades to next available level (emit `observation_degraded`), returning signal from higher priority emits `observation_recovered`. State mapping: SessionStarted/WaitingForInput -> WaitingForInput? Define mapping table explicitly in code docs: TurnStarted -> Running; PermissionRequested -> WaitingForInput; TurnCompleted/Stop -> NeedsReview (or Completed for -p); Fallback title idle -> Idle mapping handled by caller. Keep resolver pure and unit-tested.
- Unit tests: signal mapping, priority resolution, degradation timeout with injected clock, recovery, no duplicate degradation events.

## Task 2 — Claude adapter + transcript parser + hook config

Deliver in `crates/basaka-agent/src/claude/`:
- `detect`: run `claude --version`, parse semver "2.1.357 (Claude Code)".
- `build_launch` per probe:
  - program `claude` (allow override via profile/env for tests).
  - new conversation: args include `--session-id <uuid>`; resume: `--resume <id>`; profile.extra_args appended; when hook wiring present add `--settings <path-to-hook-settings.json>` (file written under config_dir, hook-only: events + hooks; no env).
  - env: dynamic `read_provider_env(user_settings_path)` reads `~/.claude/settings.json` `env` map (only string values; never log values); inject into child env; set `CLAUDE_CONFIG_DIR`; set hook wiring env.
  - writes `<config_dir>/settings.json` containing `{"env": <provider env>}` when provider env present (and trust seed `<config_dir>/.claude.json` with forward-slash path keys if needed — mark [pending verification]).
- `hooks.rs`:
  - `build_hook_settings(wiring: &HookWiring) -> serde_json::Value`: maps reliable events (SessionStart, UserPromptSubmit, PreToolUse, PostToolUse, PostToolUseFailure, PermissionRequest, SubagentStart, SubagentStop, Stop, SessionEnd) to command strings; hook commands must contain no double quotes (PowerShell safe) — e.g. `"<program> hook-forward"` with env-provided URL/token; support matcher for PreToolUse/PostToolUse = `*`.
  - `parse_hook_envelope(raw: &str) -> Result<HookEnvelope>` typed struct: common fields `session_id, transcript_path, cwd, hook_event_name, permission_mode`; per-event payloads for the 10 reliable events; `hook_event_to_signals(env) -> Vec<AgentSignal>`.
  - Fixtures tests against `docs/spikes/fixtures/hooks/*.json` (copy needed fixtures into `crates/basaka-agent/tests/fixtures/` or reference relative path).
- `transcript.rs`: incremental jsonl reader (tail from offset): parse lines, whitelist types user/assistant/system, ignore unknown; extract `sessionId`/`uuid`/`parentUuid`/`isSidechain`/message role+content types (text, tool_use, tool_result), timestamps; `transcript_records_to_signals(...)`; `find_session_file(config_dir, cwd_slug, session_id)` + slug rule from probe (`cwd` with non-alphanumerics -> `-`, case: probe showed `C--Users-...` — implement from probe evidence and mark edge cases [pending verification]); subagent file discovery.
- Tests: fixtures round-trip; incremental read appends; unknown record types skipped; slug test with probe-observed path; hook settings JSON shape; build_launch argv/env tests with temp config + fake settings (assert token value present in env but assert report/log never contains it).

## Task 3 — engine: PTY + Run lifecycle + conversations + hook ingest

Deliver in `crates/basaka-engine`:
- `pty.rs`: spawn `portable-pty` with LaunchPlan (cwd, env, program, args); reader thread streaming output via tokio channel; writer for input + resize; kill process tree (Windows Job Object via windows-sys or `portable-pty` child kill + `taskkill /T /F` fallback — mark [pending verification]; Unix process group). Output buffer ring (last 256 KiB) for attach/replay.
- `runs.rs` + `conversations.rs`:
  - `ConversationStore` via SQLite tables (conversations, sessions, runs) + projection + events per EVENT_SPEC §3.4: conversation.created/state_changed, run.created/started/state_changed/exited, agent.started/exited, session.bound/resumed, session.observation_degraded/recovered, session.output (throttled ≤4/s).
  - `RunManager` (in RepoService or sibling service): `conversation.create(kind, worktree_id?, provider, profile?)`, `run.start(conversation_id)` (new: pre-generate uuid session id; resume: use stored provider_session_id), `run.stop(run_id)` (graceful + kill tree), `run.input(run_id, text)`, `run.resize`, `run.attach(run_id) -> recent output`, `run.list`, `conversation.list/archive`. On exit: update run state per exit code/stop, conversation -> Idle, emit events. Hook signals from hook ingest update Run state through ObservationTracker and emit state_changed/degraded/recovered. Session id binding from hook SessionStart/stdout/transcript.
  - Resume: `run.start` with existing conversation and provider_session_id spawns plan with `--resume <id>` and emits `session.resumed`.
- `hooks.rs` (engine): HTTP route `POST /hook` authenticated by run-scoped hook token (constant-time compare; token per run), parses envelope via basaka-agent claude parser, resolves run by hook token (or session id), pushes signals into RunManager. `basaka-hook` shim binary: reads stdin JSON, posts to `BASAKA_HOOK_URL` with `Authorization: Bearer $BASAKA_HOOK_TOKEN`, exit 0 on success; never blocks claude (timeout ~2s).
- Server RPC additions: `conversation.create/list/archive`, `run.start/stop/input/resize/attach/list`, `session.list`.
- Isolation config dir management: `config_dir_for(conversation_id)` under app data dir (`BASAKA_HOME` env override, default `%LOCALAPPDATA%/Basaka` / `~/.local/share/basaka` / `~/Library/Application Support/Basaka`) with per-conversation `claude/` dir; provider env read dynamically at launch via Task 2 function.
- Tests (no real claude by default): use fake agent script (a small Rust or .cmd/bash script that prints and waits) to test spawn/IO/exit/kill/attach; hook ingest test posting fixture JSON with token (valid/invalid); run state transitions & resume events; event seq ordering; token in env not logged.
- Real-claude smoke test `#[ignore]` marked `real_claude`: creates temp repo + temp BASAKA_HOME, starts run with prompt via input (interactive? simpler use `-p`-like? interactive PTY is the product; keep smoke minimal: start run, wait SessionStart/Stop hooks, then stop) — must be runnable on demand, may consume quota.

## Task 4 — isolation/import/memory + end-to-end + docs

Deliver:
- `basaka import`: CLI subcommand/RPC copying selected user-global items into Basaka config dir for a conversation: user `CLAUDE.md` (optional), skills dir (optional), settings (hooks excluded by default; env handled dynamically). Dry-run listing + explicit apply; tests on temp dirs.
- Memory review: snapshot baseline of `<config_dir>/projects/<slug>/memory/` at conversation start; on run end (or on demand) diff current vs baseline -> `memory.changed` list (paths, added/modified) via RPC `memory.list_changes(conversation_id)`; `memory.apply_to_user(conversation_id, paths)` copies confirmed files back to user `~/.claude/projects/<slug>/memory` (dry-run + explicit). Events/JSON only (UI Phase 3).
- Modes: A default (isolated config dir); B fallback (`isolation: shared` uses the user's real `~/.claude` config dir — document risk that sessions appear in user area; implement as profile/config flag with tests using fake HOME/CLAUDE_CONFIG_DIR override).
- Docs update: GIT_ENGINE_SPEC/EVENT_SPEC/DOMAIN_MODEL/PLATFORM_COMPAT/MVP_SCOPE only where code decides previously-open items; add `docs/PHASE2_NOTES.md` summarizing verified probe facts used and remaining `[pending verification]`.
- End-to-end acceptance with real claude (quota, short): temp repo + worktree, isolated BASAKA_HOME, two conversations? (single conversation smoke is enough for Phase 2; two-agent E2E is Phase 3 integration), verify: hooks recorded → state Running/NeedsReview, session id bound, transcript parsed, resume keeps id, stop kills process tree; memory diff empty/works. Record result in report.
- Full workspace tests green, fmt/clippy clean.
