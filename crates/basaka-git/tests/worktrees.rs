mod common;

use basaka_core::worktree::{HeadState, WorktreeBranch, WorktreeCreateSpec};
use basaka_git::open;

use common::{same_path, TestRepo};

fn new_branch(branch: &str, start_ref: Option<&str>) -> WorktreeCreateSpec {
    WorktreeCreateSpec {
        branch: WorktreeBranch::New(branch.to_string()),
        start_ref: start_ref.map(str::to_string),
    }
}

fn existing_branch(branch: &str) -> WorktreeCreateSpec {
    WorktreeCreateSpec {
        branch: WorktreeBranch::Existing(branch.to_string()),
        start_ref: None,
    }
}

fn detached(start_ref: Option<&str>) -> WorktreeCreateSpec {
    WorktreeCreateSpec {
        branch: WorktreeBranch::Detached,
        start_ref: start_ref.map(str::to_string),
    }
}

#[test]
fn worktree_create_new_branch() {
    let t = TestRepo::new();
    let head = t.commit_file("a.txt", "hello\n", "init");
    let repo = open(t.path()).unwrap();
    let wt_path = t.sibling("wt-feat");

    let created = repo
        .worktree_create(&wt_path, new_branch("feat", None))
        .expect("create worktree");

    assert!(created.id.starts_with("w_"));
    assert_eq!(created.id.len(), 18);
    assert_eq!(created.repo_id, repo.id());
    assert!(same_path(&created.path, &wt_path));
    assert!(!created.is_main);
    assert!(!created.locked);
    assert!(!created.prunable);
    assert_eq!(
        created.head,
        HeadState::Branch {
            ref_name: "refs/heads/feat".into(),
            oid: head.clone()
        }
    );
    assert_eq!(
        created.branch_checked_out.as_deref(),
        Some("refs/heads/feat")
    );
    assert!(!created.working_state.dirty);
    assert!(created.git_dir.join("HEAD").exists());
    assert!(wt_path.join("a.txt").exists());

    let all = repo.list_worktrees().unwrap();
    assert_eq!(all.len(), 2);
    let main = all.iter().find(|w| w.is_main).expect("main worktree");
    assert!(same_path(&main.path, t.path()));
    assert_eq!(main.branch_checked_out.as_deref(), Some("refs/heads/main"));
    let feat = all.iter().find(|w| !w.is_main).expect("linked worktree");
    assert_eq!(feat.id, created.id);
    assert_eq!(feat.head, created.head);

    let refs = repo.list_refs().unwrap();
    assert!(refs
        .iter()
        .any(|r| r.name == "refs/heads/feat" && r.target_oid == head));
}

#[test]
fn worktree_create_new_branch_from_start_ref() {
    let t = TestRepo::new();
    let first = t.commit_file("a.txt", "one\n", "first");
    t.commit_file("b.txt", "two\n", "second");
    let repo = open(t.path()).unwrap();
    let wt_path = t.sibling("wt-from-first");

    let created = repo
        .worktree_create(&wt_path, new_branch("from-first", Some(&first)))
        .unwrap();

    assert_eq!(
        created.head,
        HeadState::Branch {
            ref_name: "refs/heads/from-first".into(),
            oid: first
        }
    );
    assert!(wt_path.join("a.txt").exists());
    assert!(!wt_path.join("b.txt").exists());
}

#[test]
fn worktree_create_existing_branch_short_and_full_ref() {
    let t = TestRepo::new();
    let head = t.commit_file("a.txt", "hello\n", "init");
    t.git_ok(&["branch", "existing"]);
    t.git_ok(&["branch", "existing-full"]);
    let repo = open(t.path()).unwrap();

    let wt1 = t.sibling("wt-existing");
    let created = repo
        .worktree_create(&wt1, existing_branch("existing"))
        .unwrap();
    assert_eq!(
        created.head,
        HeadState::Branch {
            ref_name: "refs/heads/existing".into(),
            oid: head.clone()
        }
    );
    assert_eq!(
        created.branch_checked_out.as_deref(),
        Some("refs/heads/existing")
    );

    let wt2 = t.sibling("wt-existing-full");
    let created = repo
        .worktree_create(&wt2, existing_branch("refs/heads/existing-full"))
        .unwrap();
    assert_eq!(
        created.head,
        HeadState::Branch {
            ref_name: "refs/heads/existing-full".into(),
            oid: head
        }
    );
    assert_eq!(
        created.branch_checked_out.as_deref(),
        Some("refs/heads/existing-full")
    );
}

#[test]
fn worktree_create_detached() {
    let t = TestRepo::new();
    let first = t.commit_file("a.txt", "one\n", "first");
    let second = t.commit_file("b.txt", "two\n", "second");
    let repo = open(t.path()).unwrap();

    let wt1 = t.sibling("wt-detached-first");
    let created = repo.worktree_create(&wt1, detached(Some(&first))).unwrap();
    assert_eq!(created.head, HeadState::Detached { oid: first.clone() });
    assert_eq!(created.branch_checked_out, None);

    let wt2 = t.sibling("wt-detached-head");
    let created = repo.worktree_create(&wt2, detached(None)).unwrap();
    assert_eq!(created.head, HeadState::Detached { oid: second });
    assert_eq!(created.branch_checked_out, None);
}

#[test]
fn worktree_create_checked_out_branch_fails() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "hello\n", "init");
    let repo = open(t.path()).unwrap();

    let err = repo
        .worktree_create(&t.sibling("wt-main"), existing_branch("main"))
        .expect_err("main is already checked out");
    assert_eq!(err.code(), "BRANCH_CHECKED_OUT");

    let err = repo
        .worktree_create(
            &t.sibling("wt-main-full"),
            existing_branch("refs/heads/main"),
        )
        .expect_err("main is already checked out");
    assert_eq!(err.code(), "BRANCH_CHECKED_OUT");

    let err = repo
        .worktree_create(&t.sibling("wt-new-main"), new_branch("main", None))
        .expect_err("new branch named like checked out branch");
    assert_eq!(err.code(), "BRANCH_CHECKED_OUT");

    repo.worktree_create(&t.sibling("wt-feat"), new_branch("feat", None))
        .unwrap();
    let err = repo
        .worktree_create(&t.sibling("wt-feat-2"), existing_branch("feat"))
        .expect_err("feat is checked out in another worktree");
    assert_eq!(err.code(), "BRANCH_CHECKED_OUT");
}

#[test]
fn worktree_create_rejects_non_empty_dir_and_file() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "hello\n", "init");
    let repo = open(t.path()).unwrap();

    let non_empty = t.sibling("non-empty");
    std::fs::create_dir_all(&non_empty).unwrap();
    std::fs::write(non_empty.join("file.txt"), "x").unwrap();
    let err = repo
        .worktree_create(&non_empty, new_branch("branch-a", None))
        .expect_err("non-empty dir must be rejected");
    assert_eq!(err.code(), "WORKTREE_PATH_EXISTS");

    let file = t.sibling("plain-file");
    std::fs::write(&file, "x").unwrap();
    let err = repo
        .worktree_create(&file, new_branch("branch-b", None))
        .expect_err("file path must be rejected");
    assert_eq!(err.code(), "WORKTREE_PATH_EXISTS");
}

#[test]
fn worktree_create_allows_existing_empty_dir() {
    let t = TestRepo::new();
    let head = t.commit_file("a.txt", "hello\n", "init");
    let repo = open(t.path()).unwrap();

    let empty = t.sibling("empty-dir");
    std::fs::create_dir_all(&empty).unwrap();
    let created = repo
        .worktree_create(&empty, new_branch("empty-branch", None))
        .expect("empty dir is allowed by git worktree add");
    assert!(same_path(&created.path, &empty));
    assert_eq!(created.head.oid(), Some(head.as_str()));
}

#[test]
fn worktree_remove_clean_keeps_branch() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "hello\n", "init");
    let repo = open(t.path()).unwrap();
    let wt_path = t.sibling("wt-remove");
    repo.worktree_create(&wt_path, new_branch("remove-me", None))
        .unwrap();

    repo.worktree_remove(&wt_path, false).expect("remove clean");

    assert!(!wt_path.exists());
    let worktrees = repo.list_worktrees().unwrap();
    assert_eq!(worktrees.len(), 1);
    assert!(worktrees.iter().all(|w| !same_path(&w.path, &wt_path)));
    let refs = repo.list_refs().unwrap();
    assert!(
        refs.iter().any(|r| r.name == "refs/heads/remove-me"),
        "branch must be kept after worktree removal"
    );
}

#[test]
fn worktree_remove_dirty_fails_without_force() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "hello\n", "init");
    let repo = open(t.path()).unwrap();
    let wt_path = t.sibling("wt-dirty");
    repo.worktree_create(&wt_path, new_branch("dirty-branch", None))
        .unwrap();

    TestRepo::write_file_in(&wt_path, "a.txt", "dirty change\n");

    let err = repo
        .worktree_remove(&wt_path, false)
        .expect_err("dirty worktree must require force");
    assert_eq!(err.code(), "COMMAND_FAILED");
    assert!(wt_path.exists());
    assert!(repo
        .list_worktrees()
        .unwrap()
        .iter()
        .any(|w| same_path(&w.path, &wt_path)));

    repo.worktree_remove(&wt_path, true)
        .expect("force removes dirty worktree");
    assert!(!wt_path.exists());
    assert!(repo
        .list_refs()
        .unwrap()
        .iter()
        .any(|r| r.name == "refs/heads/dirty-branch"));
}

#[test]
fn worktree_heads_differ_after_commits() {
    let t = TestRepo::new();
    let base = t.commit_file("a.txt", "hello\n", "init");
    let repo = open(t.path()).unwrap();
    let wt_path = t.sibling("wt-heads");
    repo.worktree_create(&wt_path, new_branch("feat", None))
        .unwrap();

    TestRepo::write_file_in(&wt_path, "feat.txt", "feat\n");
    TestRepo::git_ok_in(&wt_path, &["add", "-A"]);
    TestRepo::git_ok_in(&wt_path, &["commit", "-q", "-m", "feat commit"]);
    let feat_oid = TestRepo::git_ok_in(&wt_path, &["rev-parse", "HEAD"])
        .trim()
        .to_string();
    assert_ne!(feat_oid, base);

    let main_oid = t.commit_file("main.txt", "main\n", "main commit");
    assert_ne!(main_oid, feat_oid);

    let worktrees = repo.list_worktrees().unwrap();
    let main = worktrees.iter().find(|w| w.is_main).unwrap();
    let feat = worktrees.iter().find(|w| !w.is_main).unwrap();

    assert_eq!(
        main.head,
        HeadState::Branch {
            ref_name: "refs/heads/main".into(),
            oid: main_oid.clone()
        }
    );
    assert_eq!(
        feat.head,
        HeadState::Branch {
            ref_name: "refs/heads/feat".into(),
            oid: feat_oid.clone()
        }
    );
    assert_ne!(main.head.oid(), feat.head.oid());
    assert!(!main.working_state.dirty);
    assert!(!feat.working_state.dirty);

    let scan = repo.scan().unwrap();
    let main_ref = scan
        .refs
        .iter()
        .find(|r| r.name == "refs/heads/main")
        .unwrap();
    let feat_ref = scan
        .refs
        .iter()
        .find(|r| r.name == "refs/heads/feat")
        .unwrap();
    assert_eq!(main_ref.target_oid, main_oid);
    assert_eq!(feat_ref.target_oid, feat_oid);
}

#[test]
fn list_worktrees_reports_locked_and_prunable() {
    let t = TestRepo::new();
    let head = t.commit_file("a.txt", "hello\n", "init");
    let repo = open(t.path()).unwrap();

    let locked_path = t.sibling("wt-locked");
    repo.worktree_create(&locked_path, new_branch("locked-branch", None))
        .unwrap();
    TestRepo::git_ok_in(
        t.path(),
        &[
            "worktree",
            "lock",
            &common::path_arg(&locked_path),
            "--reason",
            "hold",
        ],
    );

    let gone_path = t.sibling("wt-gone");
    repo.worktree_create(&gone_path, new_branch("gone-branch", None))
        .unwrap();
    std::fs::remove_dir_all(&gone_path).unwrap();

    let worktrees = repo.list_worktrees().unwrap();
    let locked = worktrees
        .iter()
        .find(|w| same_path(&w.path, &locked_path))
        .expect("locked worktree");
    assert!(locked.locked);
    assert!(!locked.prunable);

    let gone = worktrees
        .iter()
        .find(|w| same_path(&w.path, &gone_path))
        .expect("prunable worktree");
    assert!(gone.prunable);
    assert!(!gone.locked);
    assert_eq!(
        gone.head,
        HeadState::Branch {
            ref_name: "refs/heads/gone-branch".into(),
            oid: head
        }
    );
    assert_eq!(
        gone.branch_checked_out.as_deref(),
        Some("refs/heads/gone-branch")
    );

    // Scanning must not fail just because one worktree directory is missing.
    assert_eq!(repo.scan().unwrap().worktrees.len(), 3);
}

#[test]
fn worktree_ids_are_stable_across_scans() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "hello\n", "init");
    let repo = open(t.path()).unwrap();
    let wt_path = t.sibling("wt-stable");
    repo.worktree_create(&wt_path, new_branch("stable", None))
        .unwrap();

    let first = repo.list_worktrees().unwrap();
    let second = repo.list_worktrees().unwrap();
    assert_eq!(first, second);
    assert_eq!(first.len(), 2);
    assert_ne!(first[0].id, first[1].id);
    for wt in &first {
        assert_eq!(wt.repo_id, repo.id());
        assert!(wt.id.starts_with("w_"));
    }
}

#[test]
fn worktree_create_rejected_in_unborn_repo() {
    let t = TestRepo::new();
    let repo = open(t.path()).unwrap();
    assert!(repo.info().is_unborn);

    let err = repo
        .worktree_create(&t.sibling("wt-unborn-new"), new_branch("feat", None))
        .expect_err("new-branch worktree must be rejected on unborn repo");
    assert_eq!(err.code(), "UNBORN_REPOSITORY");
    assert!(!t.sibling("wt-unborn-new").exists());

    let err = repo
        .worktree_create(&t.sibling("wt-unborn-detached"), detached(None))
        .expect_err("detached worktree must be rejected on unborn repo");
    assert_eq!(err.code(), "UNBORN_REPOSITORY");
    assert!(!t.sibling("wt-unborn-detached").exists());

    let err = repo
        .worktree_create(&t.sibling("wt-unborn-existing"), existing_branch("main"))
        .expect_err("existing-branch worktree must be rejected on unborn repo");
    assert_eq!(err.code(), "UNBORN_REPOSITORY");
}

#[test]
fn worktree_create_rejected_when_head_becomes_unborn_after_open() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "hello\n", "init");
    let repo = open(t.path()).unwrap();
    assert!(!repo.info().is_unborn);

    // External change: point HEAD at a branch ref that does not exist yet.
    TestRepo::git_ok_in(t.path(), &["symbolic-ref", "HEAD", "refs/heads/fresh"]);
    assert!(
        open(t.path()).unwrap().info().is_unborn,
        "fresh HEAD must be unborn"
    );

    // The snapshot from the original open is stale; create must re-check.
    let err = repo
        .worktree_create(&t.sibling("wt-stale-unborn"), new_branch("feat", None))
        .expect_err("stale open snapshot must not allow creation");
    assert_eq!(err.code(), "UNBORN_REPOSITORY");
    assert!(!t.sibling("wt-stale-unborn").exists());
}

#[test]
fn list_worktrees_propagates_status_error_for_corrupt_worktree() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "hello\n", "init");
    let repo = open(t.path()).unwrap();
    let wt_path = t.sibling("wt-corrupt");
    let created = repo
        .worktree_create(&wt_path, new_branch("corrupt", None))
        .unwrap();
    assert!(!created.working_state.dirty);

    // A live worktree with a corrupt .git pointer must not be reported clean.
    std::fs::write(wt_path.join(".git"), "this is not a gitdir file\n").unwrap();
    let err = repo
        .list_worktrees()
        .expect_err("corrupt worktree .git must fail the scan");
    assert_eq!(err.code(), "COMMAND_FAILED");
    let scan_err = repo
        .scan()
        .expect_err("scan must propagate corrupt worktree status error");
    assert_eq!(scan_err.code(), "COMMAND_FAILED");

    // Removing the pointer entirely makes git mark the entry prunable
    // ("gitdir file points to non-existent location"); that is the one
    // fallback path and it must still be reported as prunable.
    std::fs::remove_file(wt_path.join(".git")).unwrap();
    let worktrees = repo
        .list_worktrees()
        .expect("git-prunable worktree falls back to porcelain metadata");
    let gone = worktrees
        .iter()
        .find(|w| same_path(&w.path, &wt_path))
        .expect("prunable worktree still listed");
    assert!(gone.prunable);
    assert!(!gone.locked);
    assert_eq!(
        gone.branch_checked_out.as_deref(),
        Some("refs/heads/corrupt")
    );
    assert!(!gone.working_state.dirty);
}
