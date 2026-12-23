//! Identifier aliases shared across Basaka crates.
//!
//! All identifiers are plain strings so they serialize transparently in JSON
//! and SQLite. Generation and validation live in the crate that owns them.

/// Stable repository id derived from the canonical common git dir.
pub type RepoId = String;
/// Stable id of a single local worktree.
pub type WorktreeId = String;
/// Id of a conversation (UI term: "dialog").
pub type ConversationId = String;
/// Id of a single agent process attempt (UI term: "run").
pub type RunId = String;
/// Id of a merge gate.
pub type MergeGateId = String;
/// Git object id (SHA-1 hex string; SHA-256 repositories may be longer).
pub type Sha = String;
/// Full git ref name, e.g. `refs/heads/main`. HEAD is never a ref.
pub type RefName = String;
/// UTC timestamp serialized as RFC 3339.
pub type Timestamp = chrono::DateTime<chrono::Utc>;
