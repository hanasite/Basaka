//! Lanes are derived view state for the Git Canvas, never persisted as entities.
//! Only user display overrides (`LaneDisplayConfig`) are persisted.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use crate::git::{RefEntry, RefKind};
use crate::ids::{RefName, RepoId, Sha, WorktreeId};
use crate::worktree::{HeadState, WorktreeInfo};

/// `wt:<worktree_id>` | `ref:<ref_name>` | `wt:<worktree_id>+ref:<ref_name>`
pub type LaneKey = String;

pub fn worktree_lane_key(worktree_id: &str) -> LaneKey {
    format!("wt:{worktree_id}")
}

pub fn ref_lane_key(ref_name: &str) -> LaneKey {
    format!("ref:{ref_name}")
}

pub fn worktree_ref_lane_key(worktree_id: &str, ref_name: &str) -> LaneKey {
    format!("wt:{worktree_id}+ref:{ref_name}")
}

/// Persisted user override for one lane key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct LaneDisplayConfig {
    pub key: LaneKey,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<i32>,
    #[serde(default)]
    pub hidden: bool,
}

/// Effective display settings after applying `LaneDisplayConfig`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct LaneDisplay {
    pub title: Option<String>,
    pub color: Option<String>,
    pub order: Option<i32>,
    pub hidden: bool,
}

/// A derived lane. `tip_oid` is the commit shown at the lane head, if any.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct Lane {
    pub key: LaneKey,
    pub repo_id: RepoId,
    pub ref_name: Option<RefName>,
    pub worktree_id: Option<WorktreeId>,
    pub tip_oid: Option<Sha>,
    pub display: LaneDisplay,
}

/// Derive lanes deterministically from worktrees and local branches.
///
/// Rules:
/// - Every worktree yields one lane. A worktree with a branch (including an
///   unborn branch) gets `wt:<id>+ref:<ref_name>`; a detached worktree gets
///   `wt:<id>`.
/// - A local branch (`RefKind::Branch`) not checked out by any worktree yields
///   `ref:<ref_name>`. Non-branch entries in `local_branches` are ignored.
/// - `configs` overrides title/color/order/hidden per key. Hidden lanes stay
///   in the result with `display.hidden == true`; renderers skip them.
/// - Result order: lanes with an explicit `order` first (ascending), then
///   unconfigured lanes in derivation order (worktrees as given, then local
///   branches sorted by name).
pub fn derive_lanes(
    repo_id: &str,
    worktrees: &[WorktreeInfo],
    local_branches: &[RefEntry],
    configs: &[LaneDisplayConfig],
) -> Vec<Lane> {
    let config_by_key: HashMap<&str, &LaneDisplayConfig> =
        configs.iter().map(|c| (c.key.as_str(), c)).collect();

    let mut seen_keys: HashSet<LaneKey> = HashSet::new();
    let mut checked_out: HashSet<String> = HashSet::new();
    let mut lanes: Vec<Lane> = Vec::new();

    for wt in worktrees {
        let branch = wt
            .branch_checked_out
            .clone()
            .or_else(|| wt.head.branch_name().map(str::to_string));
        let (key, ref_name) = match &branch {
            Some(branch_name) => {
                checked_out.insert(branch_name.clone());
                (
                    worktree_ref_lane_key(&wt.id, branch_name),
                    Some(branch_name.clone()),
                )
            }
            None => (worktree_lane_key(&wt.id), None),
        };
        if !seen_keys.insert(key.clone()) {
            continue;
        }
        let tip_oid = match &wt.head {
            HeadState::Branch { oid, .. } | HeadState::Detached { oid } => Some(oid.clone()),
            HeadState::Unborn { .. } => None,
        };
        lanes.push(Lane {
            key,
            repo_id: repo_id.to_string(),
            ref_name,
            worktree_id: Some(wt.id.clone()),
            tip_oid,
            display: LaneDisplay::default(),
        });
    }

    let mut branch_entries: Vec<&RefEntry> = local_branches
        .iter()
        .filter(|r| r.kind == RefKind::Branch && !checked_out.contains(&r.name))
        .collect();
    branch_entries.sort_by(|a, b| a.name.cmp(&b.name).then(a.target_oid.cmp(&b.target_oid)));
    for entry in branch_entries {
        let key = ref_lane_key(&entry.name);
        if !seen_keys.insert(key.clone()) {
            continue;
        }
        lanes.push(Lane {
            key,
            repo_id: repo_id.to_string(),
            ref_name: Some(entry.name.clone()),
            worktree_id: None,
            tip_oid: Some(entry.target_oid.clone()),
            display: LaneDisplay::default(),
        });
    }

    for lane in &mut lanes {
        if let Some(cfg) = config_by_key.get(lane.key.as_str()) {
            lane.display = LaneDisplay {
                title: cfg.title.clone(),
                color: cfg.color.clone(),
                order: cfg.order,
                hidden: cfg.hidden,
            };
        }
    }

    lanes.sort_by_key(|lane| lane.display.order.unwrap_or(i32::MAX));
    lanes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::{IndexState, WorkingState};

    fn wt(id: &str, head: HeadState, branch_checked_out: Option<&str>) -> WorktreeInfo {
        WorktreeInfo {
            id: id.into(),
            repo_id: "r_test".into(),
            path: format!("/tmp/{id}").into(),
            git_dir: format!("/tmp/{id}/.git").into(),
            is_main: id == "w_main",
            locked: false,
            prunable: false,
            head,
            index_state: IndexState::default(),
            working_state: WorkingState::default(),
            branch_checked_out: branch_checked_out.map(str::to_string),
        }
    }

    fn branch(name: &str, oid: &str) -> RefEntry {
        RefEntry {
            name: name.into(),
            kind: RefKind::Branch,
            target_oid: oid.into(),
            peeled_oid: None,
        }
    }

    #[test]
    fn worktree_with_branch_merges_into_combined_lane() {
        let worktrees = vec![wt(
            "w1",
            HeadState::Branch {
                ref_name: "refs/heads/main".into(),
                oid: "aaa".into(),
            },
            Some("refs/heads/main"),
        )];
        let lanes = derive_lanes("r_test", &worktrees, &[], &[]);
        assert_eq!(lanes.len(), 1);
        assert_eq!(lanes[0].key, "wt:w1+ref:refs/heads/main");
        assert_eq!(lanes[0].worktree_id.as_deref(), Some("w1"));
        assert_eq!(lanes[0].ref_name.as_deref(), Some("refs/heads/main"));
        assert_eq!(lanes[0].tip_oid.as_deref(), Some("aaa"));
        assert!(!lanes[0].display.hidden);
    }

    #[test]
    fn detached_worktree_gets_plain_worktree_lane() {
        let worktrees = vec![wt("w2", HeadState::Detached { oid: "bbb".into() }, None)];
        let lanes = derive_lanes("r_test", &worktrees, &[], &[]);
        assert_eq!(lanes.len(), 1);
        assert_eq!(lanes[0].key, "wt:w2");
        assert_eq!(lanes[0].ref_name, None);
        assert_eq!(lanes[0].tip_oid.as_deref(), Some("bbb"));
    }

    #[test]
    fn unborn_worktree_has_no_tip() {
        let worktrees = vec![wt(
            "w3",
            HeadState::Unborn {
                ref_name: "refs/heads/main".into(),
            },
            Some("refs/heads/main"),
        )];
        let lanes = derive_lanes("r_test", &worktrees, &[], &[]);
        assert_eq!(lanes[0].key, "wt:w3+ref:refs/heads/main");
        assert_eq!(lanes[0].tip_oid, None);
    }

    #[test]
    fn local_branch_without_worktree_gets_ref_lane() {
        let worktrees = vec![wt(
            "w1",
            HeadState::Branch {
                ref_name: "refs/heads/main".into(),
                oid: "aaa".into(),
            },
            Some("refs/heads/main"),
        )];
        let refs = vec![
            branch("refs/heads/main", "aaa"),
            branch("refs/heads/zeta", "ccc"),
            branch("refs/heads/alpha", "bbb"),
            RefEntry {
                name: "refs/tags/v1".into(),
                kind: RefKind::Tag,
                target_oid: "ddd".into(),
                peeled_oid: None,
            },
            RefEntry {
                name: "refs/remotes/origin/main".into(),
                kind: RefKind::Remote,
                target_oid: "eee".into(),
                peeled_oid: None,
            },
        ];
        let lanes = derive_lanes("r_test", &worktrees, &refs, &[]);
        let keys: Vec<&str> = lanes.iter().map(|l| l.key.as_str()).collect();
        // Branch checked out in a worktree does not get a second ref lane;
        // tags and remote refs never become lanes.
        assert_eq!(
            keys,
            vec![
                "wt:w1+ref:refs/heads/main",
                "ref:refs/heads/alpha",
                "ref:refs/heads/zeta"
            ]
        );
        let alpha = &lanes[1];
        assert_eq!(alpha.worktree_id, None);
        assert_eq!(alpha.ref_name.as_deref(), Some("refs/heads/alpha"));
        assert_eq!(alpha.tip_oid.as_deref(), Some("bbb"));
    }

    #[test]
    fn multiple_worktrees_and_branch_without_worktree() {
        let worktrees = vec![
            wt(
                "w_main",
                HeadState::Branch {
                    ref_name: "refs/heads/main".into(),
                    oid: "1".into(),
                },
                Some("refs/heads/main"),
            ),
            wt(
                "w_feat",
                HeadState::Branch {
                    ref_name: "refs/heads/feat".into(),
                    oid: "2".into(),
                },
                Some("refs/heads/feat"),
            ),
        ];
        let refs = vec![
            branch("refs/heads/main", "1"),
            branch("refs/heads/feat", "2"),
            branch("refs/heads/other", "3"),
        ];
        let lanes = derive_lanes("r_repo", &worktrees, &refs, &[]);
        let keys: Vec<&str> = lanes.iter().map(|l| l.key.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "wt:w_main+ref:refs/heads/main",
                "wt:w_feat+ref:refs/heads/feat",
                "ref:refs/heads/other"
            ]
        );
        assert!(lanes.iter().all(|l| l.repo_id == "r_repo"));
    }

    #[test]
    fn display_overrides_apply_and_sort_by_order() {
        let worktrees = vec![
            wt(
                "w1",
                HeadState::Branch {
                    ref_name: "refs/heads/main".into(),
                    oid: "1".into(),
                },
                Some("refs/heads/main"),
            ),
            wt("w2", HeadState::Detached { oid: "2".into() }, None),
        ];
        let refs = vec![branch("refs/heads/other", "3")];
        let configs = vec![
            LaneDisplayConfig {
                key: "wt:w1+ref:refs/heads/main".into(),
                title: Some("Main".into()),
                color: Some("#ff0000".into()),
                order: Some(5),
                hidden: false,
            },
            LaneDisplayConfig {
                key: "wt:w2".into(),
                title: None,
                color: Some("#00ff00".into()),
                order: Some(1),
                hidden: true,
            },
        ];
        let lanes = derive_lanes("r_test", &worktrees, &refs, &configs);
        let keys: Vec<&str> = lanes.iter().map(|l| l.key.as_str()).collect();
        assert_eq!(
            keys,
            vec!["wt:w2", "wt:w1+ref:refs/heads/main", "ref:refs/heads/other"]
        );
        let w2 = &lanes[0];
        assert!(w2.display.hidden);
        assert_eq!(w2.display.color.as_deref(), Some("#00ff00"));
        assert_eq!(w2.display.title, None);
        let w1 = &lanes[1];
        assert_eq!(w1.display.title.as_deref(), Some("Main"));
        assert_eq!(w1.display.color.as_deref(), Some("#ff0000"));
        assert!(!w1.display.hidden);
        assert_eq!(lanes[2].display, LaneDisplay::default());
    }

    #[test]
    fn derivation_is_stable_regardless_of_branch_input_order() {
        let refs_a = vec![branch("refs/heads/b", "2"), branch("refs/heads/a", "1")];
        let refs_b = vec![branch("refs/heads/a", "1"), branch("refs/heads/b", "2")];
        let a = derive_lanes("r", &[], &refs_a, &[]);
        let b = derive_lanes("r", &[], &refs_b, &[]);
        assert_eq!(a, b);
    }
}
