//! Engine crate: event store, projection tables, per-repo service, merge gate
//! state machine, conversation/run lifecycle with PTY hosting and hook ingest,
//! optional debounced file watcher and local HTTP service.

pub mod config;
pub mod conversations;
pub mod hooks;
pub mod import;
pub mod logging;
pub mod memory;
pub mod merge_gate;
pub mod projection;
pub mod pty;
pub mod runs;
pub mod server;
pub mod service;
pub mod store;
pub mod watcher;
pub mod ws;

pub use config::{
    basaka_home, config_dir_for, config_dir_in, isolation_from_env, memory_baseline_in,
    parse_isolation_mode, user_claude_config_dir, user_claude_config_dir_from, user_home_dir,
    BASAKA_HOME_ENV, BASAKA_ISOLATION_ENV, CLAUDE_CONFIG_DIR_ENV,
};
pub use conversations::ConversationStore;
pub use hooks::{
    hook_command_for, resolve_hook_command, HookIngestError, HOOK_BIN_ENV, HOOK_TOKEN_ENV,
    HOOK_URL_ENV,
};
pub use import::{
    apply_import, import_dest_dir_in, import_items, plan_import, ImportAction, ImportItem,
    ImportItemKind, ImportOptions, ImportPlan, ImportReport,
};
pub use memory::{
    apply_memory_changes, capture_baseline, ensure_baseline, list_memory_changes,
    memory_dir_for_project, memory_dir_for_worktree, read_baseline, scan_memory_dir,
    user_memory_dir_for_worktree, write_baseline, MemoryApplyAction, MemoryApplyFile,
    MemoryApplyOutcome, MemoryApplyResult, MemoryBaseline, MemoryChange, MemoryChanges,
};
pub use logging::{
    export_logs, init_logging, log_line, logs_dir, ExportReport, BASAKA_LOG_DIR_ENV, LOG_FILE_NAME,
    LOG_ROTATE_BYTES,
};
pub use merge_gate::MergeGateRecord;
pub use projection::{branch_from_head, CommitRow, MergeGateRow, RefRow, RepoRow, WorktreeRow};
pub use pty::{
    spawn_pty, OutputRing, OutputSnapshot, PtyExit, PtySession, PtySpawnSpec, SpawnedPty,
    DEFAULT_COLS, DEFAULT_ROWS, OUTPUT_RING_BYTES,
};
pub use runs::{
    AttachResult, HookIngestResult, ProfileSummary, RunManager, RunManagerConfig, RunOutputChunk,
};
pub use server::{
    load_or_create_token, resolve_token_file, start_server, RunningServer, DEFAULT_EVENT_LIMIT,
    MAX_EVENT_LIMIT,
};
pub use service::{GraphPage, RepoService, ScanReport, StatusResult, DEFAULT_RECONCILE_INTERVAL};
pub use store::{EventStore, NewEvent, Snapshot};
pub use watcher::{start_watcher, start_watcher_with_debounce, RepoWatcher, DEFAULT_DEBOUNCE};
pub use ws::{replay_decision, ReplayDecision};
