//! MergeGate domain types, preflight snapshot, and gate state machine.

use serde::{Deserialize, Serialize};

use crate::ids::{MergeGateId, RefName, RepoId, Sha, Timestamp, WorktreeId};
use crate::worktree::{HeadState, IndexState, WorkingState};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeStrategy {
    MergeCommit,
    FastForward,
    Squash,
}

/// Gate lifecycle per DOMAIN_MODEL 3.3 / GIT_ENGINE_SPEC 6.4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeGateState {
    Draft,
    Preflight,
    Conflict,
    Stale,
    Ready,
    Approved,
    Merging,
    Merged,
    Failed,
    Cancelled,
    Rejected,
    Recovered,
}

impl MergeGateState {
    /// Transition table per DOMAIN_MODEL 3.3.
    ///
    /// Notable edges beyond the diagram's literal arrows:
    /// - `Conflict`/`Stale` may start a new `Preflight` on the same gate.
    /// - `Approved -> Ready` when re-validation finds the target worktree dirty
    ///   (GIT_ENGINE_SPEC 6.4: reject and return to `Ready`).
    /// - `Merging -> Stale` when the `update-ref` CAS fails because the target
    ///   ref moved (GIT_ENGINE_SPEC 6.4); `Merging -> Failed` remains for
    ///   worktree-merge execution failures.
    /// - `Recovered -> Merged` because crash recovery may discover the target
    ///   ref already carries the expected new oid (Task 5 recovery rules).
    pub fn can_transition(from: Self, to: Self) -> bool {
        use MergeGateState::*;
        matches!(
            (from, to),
            (Draft, Preflight | Cancelled)
                | (Preflight, Conflict | Stale | Ready | Cancelled | Rejected)
                | (Conflict, Preflight | Cancelled | Rejected)
                | (Stale, Preflight | Cancelled | Rejected)
                | (Ready, Approved | Stale | Preflight | Cancelled | Rejected)
                | (Approved, Merging | Stale | Ready | Cancelled | Rejected)
                | (Merging, Merged | Failed | Stale | Recovered)
                | (Recovered, Ready | Failed | Stale | Merged)
        )
    }

    /// States after which the gate cannot perform more work.
    pub fn is_terminal(self) -> bool {
        matches!(
            self,
            MergeGateState::Merged
                | MergeGateState::Failed
                | MergeGateState::Cancelled
                | MergeGateState::Rejected
        )
    }
}

/// One conflicting path reported by preflight or merge execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ConflictFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// Source worktree state captured in a preflight snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SnapshotWorktreeState {
    pub worktree_id: WorktreeId,
    pub head: HeadState,
    pub index: IndexState,
    pub working: WorkingState,
}

/// Source side of a preflight snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SnapshotSource {
    #[serde(rename = "ref")]
    pub ref_name: RefName,
    pub oid: Sha,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<SnapshotWorktreeState>,
}

/// Target side of a preflight snapshot. `index`/`working` are defaults when
/// the target branch is not checked out in any worktree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SnapshotTarget {
    #[serde(rename = "ref")]
    pub ref_name: RefName,
    pub oid: Sha,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_out_in: Option<WorktreeId>,
    pub index: IndexState,
    pub working: WorkingState,
}

/// Parsed result of `git merge-tree --write-tree` [pending verification: output format].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeTreeResult {
    pub tree_oid: Sha,
    pub clean: bool,
    pub conflicts: Vec<ConflictFile>,
}

/// Git config values that can affect merge results. `None` means unset.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeConfig {
    pub merge_ff: Option<String>,
    pub autocrlf: Option<String>,
}

/// Field-level preflight snapshot per GIT_ENGINE_SPEC 6.1.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct PreflightSnapshot {
    pub captured_at: Timestamp,
    pub source: SnapshotSource,
    pub target: SnapshotTarget,
    pub merge_base: Sha,
    pub merge_tree: MergeTreeResult,
    pub config: MergeConfig,
    pub merge_strategy: MergeStrategy,
}

/// Why a gate failed. `error_code` matches `BasakaError::code()`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeFailure {
    pub error_code: String,
    pub message: String,
}

/// Merge request record per DOMAIN_MODEL 2.8.
///
/// `snapshot`, `source_oid`, `target_oid` and `merge_base` are unset (`None`)
/// while the gate is `Draft`; the first preflight captures them together,
/// matching the `Draft -> Preflight` lifecycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeGate {
    pub id: MergeGateId,
    pub repo_id: RepoId,
    pub source_ref: RefName,
    pub source_oid: Option<Sha>,
    pub target_ref: RefName,
    pub target_oid: Option<Sha>,
    pub merge_base: Option<Sha>,
    pub strategy: MergeStrategy,
    pub snapshot: Option<PreflightSnapshot>,
    pub state: MergeGateState,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub approved_by: Option<String>,
    pub result_oid: Option<Sha>,
    pub failure: Option<MergeFailure>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    fn ts() -> Timestamp {
        chrono::Utc.timestamp_opt(1_766_476_800, 0).unwrap()
    }

    #[test]
    fn merge_gate_state_allowed_transitions() {
        use MergeGateState::*;
        let allowed = [
            (Draft, Preflight),
            (Draft, Cancelled),
            (Preflight, Conflict),
            (Preflight, Stale),
            (Preflight, Ready),
            (Preflight, Cancelled),
            (Preflight, Rejected),
            (Conflict, Preflight),
            (Conflict, Cancelled),
            (Conflict, Rejected),
            (Stale, Preflight),
            (Stale, Cancelled),
            (Stale, Rejected),
            (Ready, Approved),
            (Ready, Stale),
            (Ready, Preflight),
            (Ready, Cancelled),
            (Ready, Rejected),
            (Approved, Merging),
            (Approved, Stale),
            (Approved, Ready),
            (Approved, Cancelled),
            (Approved, Rejected),
            (Merging, Merged),
            (Merging, Failed),
            (Merging, Stale),
            (Merging, Recovered),
            (Recovered, Ready),
            (Recovered, Failed),
            (Recovered, Stale),
            (Recovered, Merged),
        ];
        for (from, to) in allowed {
            assert!(
                MergeGateState::can_transition(from, to),
                "expected {from:?} -> {to:?} to be allowed"
            );
        }
    }

    #[test]
    fn merge_gate_state_disallowed_transitions() {
        use MergeGateState::*;
        let disallowed = [
            (Draft, Ready),
            (Draft, Merged),
            (Preflight, Merging),
            (Preflight, Merged),
            (Conflict, Ready),
            (Conflict, Approved),
            (Conflict, Merged),
            (Stale, Ready),
            (Stale, Approved),
            (Stale, Merged),
            (Ready, Merging),
            (Ready, Merged),
            (Approved, Merged),
            (Merging, Ready),
            (Merging, Approved),
            (Merged, Ready),
            (Merged, Preflight),
            (Failed, Ready),
            (Failed, Merging),
            (Cancelled, Ready),
            (Rejected, Ready),
            (Ready, Ready),
            (Merging, Merging),
        ];
        for (from, to) in disallowed {
            assert!(
                !MergeGateState::can_transition(from, to),
                "expected {from:?} -> {to:?} to be disallowed"
            );
        }
    }

    #[test]
    fn merge_gate_terminal_states() {
        use MergeGateState::*;
        for state in [Merged, Failed, Cancelled, Rejected] {
            assert!(state.is_terminal(), "{state:?} should be terminal");
        }
        for state in [
            Draft, Preflight, Conflict, Stale, Ready, Approved, Merging, Recovered,
        ] {
            assert!(!state.is_terminal(), "{state:?} should not be terminal");
        }
    }

    #[test]
    fn merge_strategy_serde_names() {
        assert_eq!(
            serde_json::to_value(MergeStrategy::MergeCommit).unwrap(),
            serde_json::json!("merge_commit")
        );
        assert_eq!(
            serde_json::to_value(MergeStrategy::FastForward).unwrap(),
            serde_json::json!("fast_forward")
        );
        assert_eq!(
            serde_json::to_value(MergeStrategy::Squash).unwrap(),
            serde_json::json!("squash")
        );
    }

    #[test]
    fn conflict_file_omits_absent_kind() {
        let c = ConflictFile {
            path: "src/lib.rs".into(),
            kind: None,
        };
        assert_eq!(
            serde_json::to_value(&c).unwrap(),
            serde_json::json!({"path": "src/lib.rs"})
        );
        let with_kind = ConflictFile {
            path: "a.txt".into(),
            kind: Some("content".into()),
        };
        assert_eq!(
            serde_json::to_value(&with_kind).unwrap(),
            serde_json::json!({"path": "a.txt", "kind": "content"})
        );
    }

    #[test]
    fn preflight_snapshot_round_trip_and_json_shape() {
        let snapshot = PreflightSnapshot {
            captured_at: ts(),
            source: SnapshotSource {
                ref_name: "refs/heads/feat".into(),
                oid: "1111111".into(),
                worktree: Some(SnapshotWorktreeState {
                    worktree_id: "w_src".into(),
                    head: HeadState::Branch {
                        ref_name: "refs/heads/feat".into(),
                        oid: "1111111".into(),
                    },
                    index: IndexState {
                        staged_count: 1,
                        conflicted_count: 0,
                    },
                    working: WorkingState {
                        unstaged_count: 0,
                        untracked_count: 2,
                        dirty: true,
                    },
                }),
            },
            target: SnapshotTarget {
                ref_name: "refs/heads/main".into(),
                oid: "2222222".into(),
                checked_out_in: Some("w_main".into()),
                index: IndexState::default(),
                working: WorkingState::default(),
            },
            merge_base: "3333333".into(),
            merge_tree: MergeTreeResult {
                tree_oid: "4444444".into(),
                clean: true,
                conflicts: vec![],
            },
            config: MergeConfig {
                merge_ff: Some("true".into()),
                autocrlf: None,
            },
            merge_strategy: MergeStrategy::MergeCommit,
        };
        let json = serde_json::to_value(&snapshot).unwrap();
        assert_eq!(json["source"]["ref"], "refs/heads/feat");
        assert_eq!(json["target"]["ref"], "refs/heads/main");
        assert_eq!(json["merge_tree"]["tree_oid"], "4444444");
        assert_eq!(json["merge_tree"]["clean"], true);
        assert_eq!(json["config"]["merge_ff"], "true");
        assert_eq!(json["config"]["autocrlf"], serde_json::Value::Null);
        assert_eq!(json["merge_strategy"], "merge_commit");
        let back: PreflightSnapshot = serde_json::from_value(json).unwrap();
        assert_eq!(back, snapshot);
    }

    #[test]
    fn merge_gate_draft_round_trip_with_unset_preflight_fields() {
        let gate = MergeGate {
            id: "g1".into(),
            repo_id: "r1".into(),
            source_ref: "refs/heads/feat".into(),
            source_oid: None,
            target_ref: "refs/heads/main".into(),
            target_oid: None,
            merge_base: None,
            strategy: MergeStrategy::Squash,
            snapshot: None,
            state: MergeGateState::Draft,
            created_at: ts(),
            updated_at: ts(),
            approved_by: None,
            result_oid: None,
            failure: None,
        };
        let json = serde_json::to_string(&gate).unwrap();
        let back: MergeGate = serde_json::from_str(&json).unwrap();
        assert_eq!(back, gate);
        let value = serde_json::to_value(&gate).unwrap();
        assert_eq!(value["state"], serde_json::json!("draft"));
        assert_eq!(value["source_oid"], serde_json::Value::Null);
        assert_eq!(value["target_oid"], serde_json::Value::Null);
        assert_eq!(value["merge_base"], serde_json::Value::Null);
        assert_eq!(value["snapshot"], serde_json::Value::Null);
    }

    #[test]
    fn merge_gate_preflighted_round_trip_with_oids() {
        let gate = MergeGate {
            id: "g2".into(),
            repo_id: "r1".into(),
            source_ref: "refs/heads/feat".into(),
            source_oid: Some("1111111".into()),
            target_ref: "refs/heads/main".into(),
            target_oid: Some("2222222".into()),
            merge_base: Some("3333333".into()),
            strategy: MergeStrategy::FastForward,
            snapshot: None,
            state: MergeGateState::Ready,
            created_at: ts(),
            updated_at: ts(),
            approved_by: None,
            result_oid: None,
            failure: None,
        };
        let value = serde_json::to_value(&gate).unwrap();
        assert_eq!(value["source_oid"], "1111111");
        assert_eq!(value["target_oid"], "2222222");
        assert_eq!(value["merge_base"], "3333333");
        let back: MergeGate = serde_json::from_value(value).unwrap();
        assert_eq!(back, gate);
    }

    #[test]
    fn merging_allows_stale_on_cas_conflict_and_failed_for_worktree_merge() {
        use MergeGateState::*;
        assert!(MergeGateState::can_transition(Merging, Stale));
        assert!(MergeGateState::can_transition(Merging, Failed));
        assert!(MergeGateState::can_transition(Merging, Merged));
        assert!(MergeGateState::can_transition(Merging, Recovered));
    }
}
