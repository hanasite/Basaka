//! Basaka domain errors with stable machine-readable codes.

use thiserror::Error;

/// Convenience result alias used across crates.
pub type Result<T> = std::result::Result<T, BasakaError>;

#[derive(Debug, Error)]
pub enum BasakaError {
    #[error("git executable not found")]
    GitNotFound,
    #[error("not a git repository")]
    NotARepo,
    #[error("unsupported git version")]
    UnsupportedGitVersion,
    #[error("git is busy")]
    GitBusy,
    #[error("repository state changed since snapshot")]
    ConflictStateChanged,
    #[error("worktree is dirty")]
    WorktreeDirty,
    #[error("worktree path already exists")]
    WorktreePathExists,
    #[error("branch is already checked out")]
    BranchCheckedOut,
    #[error("repository has no commits yet")]
    UnbornRepository,
    #[error("ref compare-and-swap failed")]
    RefCasFailed,
    #[error("merge conflict")]
    MergeConflict,
    #[error("git command failed (exit {code}): {stderr}")]
    CommandFailed { code: i32, stderr: String },
    #[error("operation timed out")]
    Timeout,
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("serde error: {0}")]
    Serde(#[from] serde_json::Error),
    #[error("internal error: {0}")]
    Internal(String),
    #[error("unsupported operation")]
    Unsupported,
}

impl BasakaError {
    /// Stable uppercase code used in JSON-RPC errors and events.
    pub fn code(&self) -> &'static str {
        match self {
            BasakaError::GitNotFound => "GIT_NOT_FOUND",
            BasakaError::NotARepo => "NOT_A_REPO",
            BasakaError::UnsupportedGitVersion => "UNSUPPORTED_GIT_VERSION",
            BasakaError::GitBusy => "GIT_BUSY",
            BasakaError::ConflictStateChanged => "CONFLICT_STATE_CHANGED",
            BasakaError::WorktreeDirty => "WORKTREE_DIRTY",
            BasakaError::WorktreePathExists => "WORKTREE_PATH_EXISTS",
            BasakaError::BranchCheckedOut => "BRANCH_CHECKED_OUT",
            BasakaError::UnbornRepository => "UNBORN_REPOSITORY",
            BasakaError::RefCasFailed => "REF_CAS_FAILED",
            BasakaError::MergeConflict => "MERGE_CONFLICT",
            BasakaError::CommandFailed { .. } => "COMMAND_FAILED",
            BasakaError::Timeout => "TIMEOUT",
            BasakaError::Io(_) => "IO",
            BasakaError::Serde(_) => "SERDE",
            BasakaError::Internal(_) => "INTERNAL",
            BasakaError::Unsupported => "UNSUPPORTED",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_stable_uppercase() {
        assert_eq!(BasakaError::GitNotFound.code(), "GIT_NOT_FOUND");
        assert_eq!(BasakaError::NotARepo.code(), "NOT_A_REPO");
        assert_eq!(
            BasakaError::UnsupportedGitVersion.code(),
            "UNSUPPORTED_GIT_VERSION"
        );
        assert_eq!(BasakaError::GitBusy.code(), "GIT_BUSY");
        assert_eq!(
            BasakaError::ConflictStateChanged.code(),
            "CONFLICT_STATE_CHANGED"
        );
        assert_eq!(BasakaError::WorktreeDirty.code(), "WORKTREE_DIRTY");
        assert_eq!(
            BasakaError::WorktreePathExists.code(),
            "WORKTREE_PATH_EXISTS"
        );
        assert_eq!(BasakaError::BranchCheckedOut.code(), "BRANCH_CHECKED_OUT");
        assert_eq!(BasakaError::UnbornRepository.code(), "UNBORN_REPOSITORY");
        assert_eq!(BasakaError::RefCasFailed.code(), "REF_CAS_FAILED");
        assert_eq!(BasakaError::MergeConflict.code(), "MERGE_CONFLICT");
        assert_eq!(
            BasakaError::CommandFailed {
                code: 128,
                stderr: "boom".into()
            }
            .code(),
            "COMMAND_FAILED"
        );
        assert_eq!(BasakaError::Timeout.code(), "TIMEOUT");
        assert_eq!(BasakaError::Io(std::io::Error::other("x")).code(), "IO");
        assert_eq!(BasakaError::Internal("x".into()).code(), "INTERNAL");
        assert_eq!(BasakaError::Unsupported.code(), "UNSUPPORTED");
    }

    #[test]
    fn command_failed_display_contains_code_and_stderr() {
        let err = BasakaError::CommandFailed {
            code: 1,
            stderr: "fatal: bad".into(),
        };
        let msg = err.to_string();
        assert!(msg.contains('1'));
        assert!(msg.contains("fatal: bad"));
    }

    #[test]
    fn serde_error_converts() {
        let err: BasakaError = serde_json::from_str::<i32>("nope").unwrap_err().into();
        assert_eq!(err.code(), "SERDE");
    }
}
