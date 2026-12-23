mod common;

use basaka_core::merge::MergeStrategy;
use basaka_git::{open, preflight, snapshot_digest};

use common::TestRepo;

#[test]
fn preflight_clean_merge_captures_snapshot() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "a\n", "base");
    let base_oid = t.head_oid();
    t.git_ok(&["checkout", "-q", "-b", "feat"]);
    let feat_oid = t.commit_file("b.txt", "b\n", "feat");
    t.git_ok(&["checkout", "-q", "main"]);
    let main_oid = t.commit_file("c.txt", "c\n", "main");
    t.git_ok(&["config", "merge.ff", "false"]);

    let repo = open(t.path()).unwrap();
    let main_wt = repo
        .list_worktrees()
        .unwrap()
        .into_iter()
        .find(|w| w.is_main)
        .unwrap();

    let snapshot = preflight(
        t.path(),
        "refs/heads/feat",
        "refs/heads/main",
        MergeStrategy::MergeCommit,
    )
    .unwrap();

    assert_eq!(snapshot.source.ref_name, "refs/heads/feat");
    assert_eq!(snapshot.source.oid, feat_oid);
    assert!(snapshot.source.worktree.is_none());

    assert_eq!(snapshot.target.ref_name, "refs/heads/main");
    assert_eq!(snapshot.target.oid, main_oid);
    assert_eq!(
        snapshot.target.checked_out_in.as_deref(),
        Some(main_wt.id.as_str())
    );
    assert_eq!(snapshot.target.index.staged_count, 0);
    assert_eq!(snapshot.target.index.conflicted_count, 0);
    assert_eq!(snapshot.target.working.unstaged_count, 0);
    assert_eq!(snapshot.target.working.untracked_count, 0);
    assert!(!snapshot.target.working.dirty);

    assert_eq!(snapshot.merge_base, base_oid);
    assert!(snapshot.merge_tree.clean);
    assert!(snapshot.merge_tree.conflicts.is_empty());
    assert_eq!(snapshot.merge_tree.tree_oid.len(), 40);
    assert!(snapshot
        .merge_tree
        .tree_oid
        .bytes()
        .all(|b| b.is_ascii_hexdigit()));

    assert_eq!(snapshot.config.merge_ff.as_deref(), Some("false"));
    assert_eq!(snapshot.config.autocrlf.as_deref(), Some("false"));
    assert_eq!(snapshot.merge_strategy, MergeStrategy::MergeCommit);
}

#[test]
fn preflight_unset_config_is_none() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "a\n", "base");
    t.git_ok(&["checkout", "-q", "-b", "feat"]);
    t.commit_file("b.txt", "b\n", "feat");
    t.git_ok(&["checkout", "-q", "main"]);
    // TestRepo configures core.autocrlf=false; unset merge.ff stays None.
    let snapshot = preflight(
        t.path(),
        "refs/heads/feat",
        "refs/heads/main",
        MergeStrategy::FastForward,
    )
    .unwrap();
    assert_eq!(snapshot.config.merge_ff, None);
    assert_eq!(snapshot.config.autocrlf.as_deref(), Some("false"));
}

#[test]
fn preflight_textual_conflict() {
    let t = TestRepo::new();
    t.commit_file("c.txt", "base\n", "base");
    t.git_ok(&["checkout", "-q", "-b", "side"]);
    t.commit_file("c.txt", "side\n", "side");
    t.git_ok(&["checkout", "-q", "main"]);
    t.commit_file("c.txt", "main\n", "main");

    let snapshot = preflight(
        t.path(),
        "refs/heads/side",
        "refs/heads/main",
        MergeStrategy::MergeCommit,
    )
    .unwrap();
    assert!(!snapshot.merge_tree.clean);
    assert_eq!(snapshot.merge_tree.conflicts.len(), 1);
    assert_eq!(snapshot.merge_tree.conflicts[0].path, "c.txt");
    assert_eq!(
        snapshot.merge_tree.conflicts[0].kind.as_deref(),
        Some("content")
    );
}

#[test]
fn preflight_modify_delete_conflict() {
    let t = TestRepo::new();
    t.commit_file("d.txt", "base\n", "base");
    t.git_ok(&["checkout", "-q", "-b", "side"]);
    t.git_ok(&["rm", "-q", "d.txt"]);
    t.git_ok(&["commit", "-q", "-m", "delete d"]);
    t.git_ok(&["checkout", "-q", "main"]);
    t.commit_file("d.txt", "main modified\n", "modify d");

    let snapshot = preflight(
        t.path(),
        "refs/heads/side",
        "refs/heads/main",
        MergeStrategy::MergeCommit,
    )
    .unwrap();
    assert!(!snapshot.merge_tree.clean);
    assert_eq!(snapshot.merge_tree.conflicts.len(), 1);
    assert_eq!(snapshot.merge_tree.conflicts[0].path, "d.txt");
    assert_eq!(
        snapshot.merge_tree.conflicts[0].kind.as_deref(),
        Some("modify/delete")
    );
}

#[test]
fn snapshot_digest_is_stable_and_tracks_target_and_dirty() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "a\n", "base");
    t.git_ok(&["checkout", "-q", "-b", "feat"]);
    t.commit_file("b.txt", "b\n", "feat");
    t.git_ok(&["checkout", "-q", "main"]);
    t.commit_file("c.txt", "c\n", "main");

    let strategy = MergeStrategy::MergeCommit;
    let first = preflight(t.path(), "refs/heads/feat", "refs/heads/main", strategy).unwrap();
    let second = preflight(t.path(), "refs/heads/feat", "refs/heads/main", strategy).unwrap();
    let first_digest = snapshot_digest(&first);
    assert_eq!(first_digest.len(), 16);
    assert!(first_digest.bytes().all(|b| b.is_ascii_hexdigit()));
    assert_eq!(first_digest, snapshot_digest(&second));

    // captured_at is excluded from the digest.
    let mut redated = first.clone();
    redated.captured_at = chrono::Utc::now();
    assert_eq!(first_digest, snapshot_digest(&redated));

    // Target moves forward.
    t.commit_file("c.txt", "c moved\n", "advance main");
    let moved = preflight(t.path(), "refs/heads/feat", "refs/heads/main", strategy).unwrap();
    let moved_digest = snapshot_digest(&moved);
    assert_ne!(first_digest, moved_digest);

    // Target worktree becomes dirty without changing refs.
    t.write_file("c.txt", "dirty\n");
    let dirty = preflight(t.path(), "refs/heads/feat", "refs/heads/main", strategy).unwrap();
    assert_eq!(dirty.target.oid, moved.target.oid);
    assert!(dirty.target.working.dirty);
    assert_ne!(moved_digest, snapshot_digest(&dirty));
}

#[test]
fn snapshot_digest_tracks_source_worktree_state_and_strategy() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "a\n", "base");
    t.git_ok(&["checkout", "-q", "-b", "feat"]);
    t.commit_file("b.txt", "b\n", "feat");
    t.git_ok(&["checkout", "-q", "main"]);
    t.commit_file("c.txt", "c\n", "main");

    let repo = open(t.path()).unwrap();
    let src_path = t.sibling("wt-feat");
    let created = repo
        .worktree_create(
            &src_path,
            basaka_core::worktree::WorktreeCreateSpec {
                branch: basaka_core::worktree::WorktreeBranch::Existing("feat".into()),
                start_ref: None,
            },
        )
        .unwrap();

    let clean = preflight(
        t.path(),
        "refs/heads/feat",
        "refs/heads/main",
        MergeStrategy::MergeCommit,
    )
    .unwrap();
    let src = clean.source.worktree.as_ref().expect("source worktree");
    assert_eq!(src.worktree_id, created.id);
    assert!(!src.working.dirty);

    // Dirty the source worktree; the ref tip did not move.
    TestRepo::write_file_in(&src_path, "b.txt", "dirty source\n");
    let dirty = preflight(
        t.path(),
        "refs/heads/feat",
        "refs/heads/main",
        MergeStrategy::MergeCommit,
    )
    .unwrap();
    assert_eq!(dirty.source.oid, clean.source.oid);
    assert!(dirty.source.worktree.as_ref().unwrap().working.dirty);
    assert_ne!(snapshot_digest(&clean), snapshot_digest(&dirty));

    // Strategy is part of the digest.
    let squash = preflight(
        t.path(),
        "refs/heads/feat",
        "refs/heads/main",
        MergeStrategy::Squash,
    )
    .unwrap();
    assert_ne!(snapshot_digest(&clean), snapshot_digest(&squash));
}

#[test]
fn preflight_resolves_annotated_tags_to_commits() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "a\n", "base");
    t.git_ok(&["checkout", "-q", "-b", "feat"]);
    let feat_oid = t.commit_file("b.txt", "b\n", "feat");
    t.git_ok(&["tag", "-a", "v1", "-m", "annotated", feat_oid.as_str()]);
    let tag_object = t.oid_of("refs/tags/v1");
    assert_ne!(tag_object, feat_oid);
    t.git_ok(&["checkout", "-q", "main"]);
    let main_oid = t.commit_file("c.txt", "c\n", "main");

    // Tag as source.
    let snapshot = preflight(
        t.path(),
        "refs/tags/v1",
        "refs/heads/main",
        MergeStrategy::MergeCommit,
    )
    .unwrap();
    assert_eq!(snapshot.source.oid, feat_oid);
    assert_ne!(snapshot.source.oid, tag_object);
    assert_eq!(snapshot.target.oid, main_oid);
    assert!(snapshot.merge_tree.clean);

    // Tag as target ref.
    let reversed = preflight(
        t.path(),
        "refs/heads/main",
        "refs/tags/v1",
        MergeStrategy::MergeCommit,
    )
    .unwrap();
    assert_eq!(reversed.target.oid, feat_oid);
    assert_eq!(reversed.source.oid, main_oid);
}

#[test]
fn preflight_rejects_unknown_ref() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "a\n", "base");
    let err = preflight(
        t.path(),
        "refs/heads/no-such-branch",
        "refs/heads/main",
        MergeStrategy::MergeCommit,
    )
    .unwrap_err();
    assert_eq!(err.code(), "COMMAND_FAILED");
}

fn rename_delete_case(rename_in_source: bool) -> basaka_core::merge::MergeTreeResult {
    let t = TestRepo::new();
    t.commit_file("r.txt", "x\n", "base");
    t.git_ok(&["checkout", "-q", "-b", "side"]);
    if rename_in_source {
        t.git_ok(&["mv", "r.txt", "r2.txt"]);
        t.git_ok(&["commit", "-q", "-m", "side rename"]);
        t.git_ok(&["checkout", "-q", "main"]);
        t.git_ok(&["rm", "-q", "r.txt"]);
        t.git_ok(&["commit", "-q", "-m", "main delete"]);
    } else {
        t.git_ok(&["rm", "-q", "r.txt"]);
        t.git_ok(&["commit", "-q", "-m", "side delete"]);
        t.git_ok(&["checkout", "-q", "main"]);
        t.git_ok(&["mv", "r.txt", "r2.txt"]);
        t.git_ok(&["commit", "-q", "-m", "main rename"]);
    }
    let snapshot = preflight(
        t.path(),
        "refs/heads/side",
        "refs/heads/main",
        MergeStrategy::MergeCommit,
    )
    .unwrap();
    assert!(!snapshot.merge_tree.clean);
    snapshot.merge_tree
}

#[test]
fn preflight_rename_delete_conflict_both_directions() {
    for rename_in_source in [true, false] {
        let result = rename_delete_case(rename_in_source);
        assert_eq!(
            result.conflicts,
            vec![basaka_core::merge::ConflictFile {
                path: "r2.txt".into(),
                kind: Some("rename/delete".into()),
            }],
            "rename_in_source={rename_in_source}"
        );
    }
}

fn rename_rename_case(
    side_renames_to: &str,
    main_renames_to: &str,
) -> Vec<(String, Option<String>)> {
    let t = TestRepo::new();
    t.commit_file("o.txt", "y\n", "base");
    t.git_ok(&["checkout", "-q", "-b", "side"]);
    t.git_ok(&["mv", "o.txt", side_renames_to]);
    t.git_ok(&["commit", "-q", "-m", "side rename"]);
    t.git_ok(&["checkout", "-q", "main"]);
    t.git_ok(&["mv", "o.txt", main_renames_to]);
    t.git_ok(&["commit", "-q", "-m", "main rename"]);
    let snapshot = preflight(
        t.path(),
        "refs/heads/side",
        "refs/heads/main",
        MergeStrategy::MergeCommit,
    )
    .unwrap();
    assert!(!snapshot.merge_tree.clean);
    snapshot
        .merge_tree
        .conflicts
        .into_iter()
        .map(|c| (c.path, c.kind))
        .collect()
}

#[test]
fn preflight_rename_rename_conflict_assigns_only_stage_paths() {
    for (side_to, main_to) in [("o2.txt", "o3.txt"), ("o3.txt", "o2.txt")] {
        let conflicts = rename_rename_case(side_to, main_to);
        let paths: Vec<&str> = conflicts.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths.len(), 3, "conflicts: {conflicts:?}");
        let mut sorted = paths.clone();
        sorted.sort();
        assert_eq!(sorted, vec!["o.txt", "o2.txt", "o3.txt"]);
        for (path, kind) in &conflicts {
            assert_eq!(
                kind.as_deref(),
                Some("rename/rename"),
                "path {path} in side_to={side_to} main_to={main_to}"
            );
        }
    }
}
