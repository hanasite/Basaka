//! Basaka shared domain model.
//!
//! `basaka-core` is pure data and state machines: no I/O, no git, no process
//! management. Events serialize in snake_case, matching EVENT_SPEC.md.

pub mod agent;
pub mod error;
pub mod event;
pub mod git;
pub mod ids;
pub mod lane;
pub mod merge;
pub mod worktree;

pub use error::{BasakaError, Result};
