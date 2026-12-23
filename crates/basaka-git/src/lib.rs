//! Git engine crate: CLI wrapper, repository/worktree scanning and refs.
//!
//! `basaka-git` is a pure library: no UI, no process management. Graph, diff
//! and merge preflight are added in later tasks.

pub mod cmd;
pub mod hash;
mod pathutil;
pub mod refs;
pub mod repo;
pub mod status;
pub mod worktree_list;

pub use cmd::{CmdOutput, GitCmd};
pub use hash::{fnv1a_64, repo_id_for, worktree_id_for};
pub use repo::{open, GitRepo};
pub use status::fetch_worktree_status;
