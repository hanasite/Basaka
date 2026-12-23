//! Git engine crate: CLI wrapper, repository/worktree scanning, refs, graph,
//! diff and merge preflight.
//!
//! `basaka-git` is a pure library: no UI, no process management.

pub mod cmd;
pub mod diff;
pub mod graph;
pub mod hash;
pub mod merge;
pub mod merge_exec;
mod pathutil;
pub mod refs;
pub mod repo;
pub mod status;
pub mod worktree_list;

pub use cmd::{CmdOutput, GitCmd};
pub use diff::{
    diff_branch, diff_worktree, DiffLine, DiffLineKind, DiffScope, FileDiff, Hunk,
    UNTRACKED_MAX_BYTES,
};
pub use hash::{fnv1a_64, repo_id_for, worktree_id_for};
pub use merge::{preflight, snapshot_digest};
pub use merge_exec::{
    commit_shape, commit_tree, current_ref_oid, git_commit, git_merge_ff_only, git_merge_no_ff,
    git_merge_squash, merge_in_progress, update_ref_cas, CommitShape,
};
pub use repo::{open, GitRepo};
pub use status::fetch_worktree_status;
