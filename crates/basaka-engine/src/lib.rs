//! Engine crate: event store, projection tables, per-repo service and an
//! optional debounced file watcher.

pub mod projection;
pub mod service;
pub mod store;
pub mod watcher;

pub use projection::{branch_from_head, CommitRow, MergeGateRow, RefRow, RepoRow, WorktreeRow};
pub use service::{RepoService, ScanReport, DEFAULT_RECONCILE_INTERVAL};
pub use store::{EventStore, NewEvent, Snapshot};
pub use watcher::{start_watcher, start_watcher_with_debounce, RepoWatcher, DEFAULT_DEBOUNCE};
