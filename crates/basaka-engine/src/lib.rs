//! Engine crate: event store, projection tables, per-repo service, merge gate
//! state machine, optional debounced file watcher and local HTTP service.

pub mod merge_gate;
pub mod projection;
pub mod server;
pub mod service;
pub mod store;
pub mod watcher;

pub use merge_gate::MergeGateRecord;
pub use projection::{branch_from_head, CommitRow, MergeGateRow, RefRow, RepoRow, WorktreeRow};
pub use server::{
    load_or_create_token, resolve_token_file, start_server, RunningServer, DEFAULT_EVENT_LIMIT,
    MAX_EVENT_LIMIT,
};
pub use service::{GraphPage, RepoService, ScanReport, StatusResult, DEFAULT_RECONCILE_INTERVAL};
pub use store::{EventStore, NewEvent, Snapshot};
pub use watcher::{start_watcher, start_watcher_with_debounce, RepoWatcher, DEFAULT_DEBOUNCE};
