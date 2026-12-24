# Changelog

All notable changes to Basaka are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Fixed

- **Engine CORS / Origin handling for the desktop webview**: the engine only
  accepted an `Origin` matching its own host+port, so the Tauri shell (dev
  origin `http://localhost:5173`, packaged origin `http://tauri.localhost` /
  `tauri://localhost`) got `403` and the browser blocked RPC calls with
  "Failed to fetch". The engine now allows loopback origins on any port plus
  the Tauri shell origins, answers `OPTIONS` preflights with CORS headers,
  and still rejects foreign origins (403). Covered by unit tests and
  `phase5_security::cors_preflight_and_loopback_tauri_origins_are_allowed`.

## [0.1.0] - 2026-12-24

First public release. Two Agents. Two Worktrees. One Git Canvas.

### Added

- **Git engine (`basaka-git`, `basaka-core`, `basaka-engine`)**
  - Repository open with git version check and boundary handling (unborn/empty, bare,
    submodule, nested repo, in-progress merge, detached HEAD, large binaries).
  - Status scanning of refs, worktree HEAD/index/working tree and `index.lock`, with
    a filesystem watcher (debounced 300 ms) plus 5 s periodic reconciliation and
    forced scans after write operations.
  - Commit graph queries with paging, commit / worktree / branch diffs (branch diffs
    are three-dot merge-base diffs), refs list, lane derivation and lane display
    overrides.
  - Worktree create (new branch, existing branch, detached), remove (dirty and
    unmerged guards), and list with `prunable` reporting.
  - Append-only event store with globally monotonic `seq`, projections, and
    `events.subscribe` RPC.
- **Merge gate**
  - `merge.preflight` (creates and preflights a gate in one call), `merge.get`,
    `merge.list`, `merge.approve`, `merge.execute`, `merge.cancel`, `merge.reject`
    with `merge_commit`, `fast_forward` and `squash` strategies.
  - Snapshot-based CAS: external ref movement between preflight and execute turns
    the gate `stale`; conflicts block approve/execute with `MERGE_CONFLICT`; dirty
    target worktree fails execution with `WORKTREE_DIRTY` as a gate failure.
- **Claude Code adapter, PTY and sessions (`basaka-agent`, `basaka-engine`)**
  - Claude Code adapter: CLI detection, launch plans, hook installer (10 reliable
    hook events), transcript parser, PTY state fallback.
  - PTY sessions via `portable-pty` with raw byte streaming, resize, input, and
    process-tree termination (`run.stop`: Ctrl-C, grace period, then tree kill).
  - Conversation / session / run lifecycle with `--session-id` / `--resume`;
    observation levels with degraded/recovered events; throttled `session.output`.
  - Session isolation mode A (default, per-conversation `CLAUDE_CONFIG_DIR`) and
    fallback mode B (`shared`, never writes the user's Claude config dir).
  - `basaka import` and `import.plan` / `import.apply` (dry-run by default, `env`
    always excluded, hooks opt-in) to copy user `CLAUDE.md`, skills and settings
    into an isolated conversation config.
  - Auto-memory change tracking: baseline hashes per conversation,
    `memory.list_changes`, `memory.apply_to_user` (dry-run by default) and the
    `memory.changed` event.
- **Realtime gateway (`/ws`)**
  - JSON WebSocket gateway on the same loopback port with handshake auth (bearer
    token via header or query), `Host`/`Origin` checks, `hello`, `subscribe`
    with strict contiguous `seq` replay, `RESYNC_REQUIRED` on gaps,
    `run.follow` / `run.input` / `run.resize` / `run.unfollow`, offset-based
    `run.output` chunks with `RUN_RESYNC_REQUIRED`, and `ping`/`pong`.
- **Web frontend (`apps/web`)**
  - React/TS/Vite Git Canvas with horizontal time axis, lanes derived from
    worktrees and refs, zoom/pan, visible-row virtualization, HEAD and dirty
    badges, lane display overrides and conflict highlighting.
  - Inline terminal (`@xterm/xterm` + fit add-on) with snapshot/offset continuity,
    conversation/run start and resume, run status on lanes.
  - Diff review view (file list with +/- stats, binary hint, renames, read marks;
    hunk/line colouring) and Merge tab (preflight → diff → approve → execute) with
    conflict/stale/failed handling and `mergeStore` event folding.
- **Desktop shell (`apps/desktop`)**
  - Tauri 2 shell with two IPC commands only: `engine_connection` (address + token
    discovery) and `pick_repo_directory` (native folder picker); the data plane
    stays on the same loopback HTTP-RPC + `/ws` bridge as the browser build.
- **Packaging & release**
  - Windows NSIS installer bundle configuration (`bundle.active: true`,
    `targets: ["nsis"]`, publisher/copyright/category/descriptions/license file,
    window minimum size 1024x680).
  - Engine file logging (`engine.log`, 2 MiB rotation to `engine.log.1`),
    `basaka logs export --output <dir>` producing `logs/` + `diagnostics.json`
    without secrets, and `--version` for `basaka`, `basaka-engine`, `basaka-hook`.
  - Agent/script-friendly CLI: `basaka rpc <method> [--params '<json>']
    [--addr host:port] [--token <t> | --token-file <path>]` (JSON `result` on
    stdout / error JSON on stderr) and `basaka events [--since-seq N] [--limit M]
    [--follow]` (NDJSON event stream) for driving the engine without the UI.
  - Startup orphan reconciliation: runs left live by a killed engine are closed on
    restart (`failed`, reason `orphaned: engine restarted` or
    `orphaned: process still running (pid N); not killed`), with `run.exited`
    (`signal: "orphaned"`) and conversation returned to `idle`; idempotent.
  - Release-gate tests: security/origin/token-rotation, boundary repositories,
    crash/orphan/process-tree cleanup, seeded git-operation fuzz, scripted
    main-scenario E2E, and an opt-in soak harness.
  - Docs: `README.md`, `KNOWN_LIMITS.md`, `RELEASE_CHECKLIST.md`,
    `RELEASE_NOTES_v0.1.0.md`, `PHASE5_NOTES.md`, `CHANGELOG.md`.

### Fixed

- **Engine event broadcast ordering**: `EventStore` now broadcasts while still
  holding the SQLite connection lock, so concurrent appends (watcher scan vs RPC)
  can no longer deliver a higher `seq` before a lower one (which previously
  triggered `RESYNC_REQUIRED` and dropped the stream in the UI). Covered by a
  concurrent-append ordering unit test.
- **Nested RPC error envelope parsing**: the web `HttpBridge` now understands the
  engine's `{"ok":false,"error":{"code":...,"message":...}}` envelope in addition
  to the flat shape, so engine business errors surface as real `RpcError(code,
  message)` instead of `HTTP_200` / `HTTP_400`.

### Changed

- `apps/desktop/src-tauri/tauri.conf.json`: bundling enabled (was disabled in
  Phase 3 while the installer was deferred to Phase 5).
- Phase 4 documentation split out the two real defects found by E2E; see
  `docs/PHASE4_NOTES.md`.

### Known limitations

See [docs/KNOWN_LIMITS.md](docs/KNOWN_LIMITS.md). Highlights: Windows-first
(untested on macOS/Linux), unsigned installer (SmartScreen warning),
WebView2 required, loopback TCP instead of named pipes, no Codex/forge/fetch/
push, file-level-only conflict hunks, orphaned processes reported but never
killed, logs are file-only, and the soak run / perf benchmarks as recorded in
`docs/RELEASE_CHECKLIST.md`.

[Unreleased]: https://github.com/hanasite/Basaka/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/hanasite/Basaka/releases/tag/v0.1.0
