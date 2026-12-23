//! Repository and worktree domain types.
//!
//! Invariant I1/I2: HEAD is state of a worktree, never a ref.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::git::RefEntry;
use crate::ids::{RefName, RepoId, Sha, WorktreeId};

/// HEAD of a worktree. Serialized with an internal `kind` tag:
/// `{"kind":"branch","ref_name":"...","oid":"..."}` etc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum HeadState {
    Branch { ref_name: RefName, oid: Sha },
    Detached { oid: Sha },
    Unborn { ref_name: RefName },
}

impl HeadState {
    /// Commit the worktree is on, if any. Unborn branches have no commit.
    pub fn oid(&self) -> Option<&str> {
        match self {
            HeadState::Branch { oid, .. } | HeadState::Detached { oid } => Some(oid),
            HeadState::Unborn { .. } => None,
        }
    }

    /// Local branch name the worktree is on, including an unborn branch.
    pub fn branch_name(&self) -> Option<&str> {
        match self {
            HeadState::Branch { ref_name, .. } | HeadState::Unborn { ref_name } => Some(ref_name),
            HeadState::Detached { .. } => None,
        }
    }
}

/// Index summary for a worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct IndexState {
    pub staged_count: u32,
    pub conflicted_count: u32,
}

/// Working tree summary for a worktree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct WorkingState {
    pub unstaged_count: u32,
    pub untracked_count: u32,
    pub dirty: bool,
}

/// Repository-level metadata. Paths are absolute and normalized by the caller.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RepositoryInfo {
    pub id: RepoId,
    pub root_path: PathBuf,
    pub git_dir: PathBuf,
    pub common_dir: PathBuf,
    pub is_bare: bool,
    pub is_unborn: bool,
    pub git_version: String,
}

/// One checked-out worktree, including its HEAD and status summary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct WorktreeInfo {
    pub id: WorktreeId,
    pub repo_id: RepoId,
    pub path: PathBuf,
    pub git_dir: PathBuf,
    pub is_main: bool,
    pub locked: bool,
    pub prunable: bool,
    pub head: HeadState,
    pub index_state: IndexState,
    pub working_state: WorkingState,
    pub branch_checked_out: Option<RefName>,
}

/// What caused a repository scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanTrigger {
    Watcher,
    Manual,
    Periodic,
    AfterWrite,
}

/// Full snapshot returned by `basaka_git::scan`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ScanResult {
    pub repository: RepositoryInfo,
    pub refs: Vec<RefEntry>,
    pub worktrees: Vec<WorktreeInfo>,
}

/// Branch selection when creating a worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeBranch {
    /// Create a new branch with this name.
    New(String),
    /// Check out an existing branch with this name (short name or full ref).
    Existing(String),
    /// Detach HEAD at `start_ref`.
    Detached,
}

/// Input for `worktree_create`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct WorktreeCreateSpec {
    pub branch: WorktreeBranch,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_ref: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_state_tagged_json_shape() {
        let branch = HeadState::Branch {
            ref_name: "refs/heads/main".into(),
            oid: "aaaa".into(),
        };
        assert_eq!(
            serde_json::to_value(&branch).unwrap(),
            serde_json::json!({"kind": "branch", "ref_name": "refs/heads/main", "oid": "aaaa"})
        );

        let detached = HeadState::Detached { oid: "bbbb".into() };
        assert_eq!(
            serde_json::to_value(&detached).unwrap(),
            serde_json::json!({"kind": "detached", "oid": "bbbb"})
        );

        let unborn = HeadState::Unborn {
            ref_name: "refs/heads/main".into(),
        };
        assert_eq!(
            serde_json::to_value(&unborn).unwrap(),
            serde_json::json!({"kind": "unborn", "ref_name": "refs/heads/main"})
        );
    }

    #[test]
    fn head_state_round_trips() {
        for state in [
            HeadState::Branch {
                ref_name: "refs/heads/feat".into(),
                oid: "1111".into(),
            },
            HeadState::Detached { oid: "2222".into() },
            HeadState::Unborn {
                ref_name: "refs/heads/main".into(),
            },
        ] {
            let json = serde_json::to_string(&state).unwrap();
            let back: HeadState = serde_json::from_str(&json).unwrap();
            assert_eq!(back, state);
        }
    }

    #[test]
    fn head_state_helpers() {
        let branch = HeadState::Branch {
            ref_name: "refs/heads/main".into(),
            oid: "aaaa".into(),
        };
        assert_eq!(branch.oid(), Some("aaaa"));
        assert_eq!(branch.branch_name(), Some("refs/heads/main"));

        let detached = HeadState::Detached { oid: "bbbb".into() };
        assert_eq!(detached.oid(), Some("bbbb"));
        assert_eq!(detached.branch_name(), None);

        let unborn = HeadState::Unborn {
            ref_name: "refs/heads/main".into(),
        };
        assert_eq!(unborn.oid(), None);
        assert_eq!(unborn.branch_name(), Some("refs/heads/main"));
    }

    #[test]
    fn head_state_rejects_invalid_shape() {
        // Unknown fields are ignored for forward compatibility.
        assert_eq!(
            serde_json::from_str::<HeadState>(
                r#"{"kind":"detached","oid":"abc","future_field":1}"#
            )
            .unwrap(),
            HeadState::Detached { oid: "abc".into() }
        );
        assert!(serde_json::from_str::<HeadState>(r#"{"kind":"other","oid":"abc"}"#).is_err());
        assert!(serde_json::from_str::<HeadState>(r#"{"oid":"abc"}"#).is_err());
        assert!(serde_json::from_str::<HeadState>(r#"{"kind":"branch","oid":"abc"}"#).is_err());
    }

    #[test]
    fn worktree_info_round_trip() {
        let wt = WorktreeInfo {
            id: "w_main".into(),
            repo_id: "r_repo".into(),
            path: "/tmp/repo".into(),
            git_dir: "/tmp/repo/.git".into(),
            is_main: true,
            locked: false,
            prunable: false,
            head: HeadState::Branch {
                ref_name: "refs/heads/main".into(),
                oid: "aaaa".into(),
            },
            index_state: IndexState {
                staged_count: 2,
                conflicted_count: 1,
            },
            working_state: WorkingState {
                unstaged_count: 3,
                untracked_count: 4,
                dirty: true,
            },
            branch_checked_out: Some("refs/heads/main".into()),
        };
        let json = serde_json::to_value(&wt).unwrap();
        assert_eq!(json["index_state"]["staged_count"], 2);
        assert_eq!(json["index_state"]["conflicted_count"], 1);
        assert_eq!(json["working_state"]["untracked_count"], 4);
        assert_eq!(json["working_state"]["dirty"], true);
        assert_eq!(
            json["head"],
            serde_json::json!({"kind": "branch", "ref_name": "refs/heads/main", "oid": "aaaa"})
        );
        let back: WorktreeInfo = serde_json::from_value(json).unwrap();
        assert_eq!(back, wt);
    }

    #[test]
    fn scan_result_round_trip() {
        let scan = ScanResult {
            repository: RepositoryInfo {
                id: "r_0123456789abcdef".into(),
                root_path: "/tmp/repo".into(),
                git_dir: "/tmp/repo/.git".into(),
                common_dir: "/tmp/repo/.git".into(),
                is_bare: false,
                is_unborn: false,
                git_version: "2.55.0".into(),
            },
            refs: vec![RefEntry {
                name: "refs/heads/main".into(),
                kind: crate::git::RefKind::Branch,
                target_oid: "aaaa".into(),
                peeled_oid: None,
            }],
            worktrees: vec![],
        };
        let json = serde_json::to_string(&scan).unwrap();
        let back: ScanResult = serde_json::from_str(&json).unwrap();
        assert_eq!(back, scan);
    }
}
