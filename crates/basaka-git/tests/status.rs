mod common;

use basaka_core::worktree::HeadState;
use basaka_git::{fetch_worktree_status, open};

use common::{same_path, TestRepo};

#[test]
fn status_tracks_staged_unstaged_and_untracked() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "a\n", "a");
    let head = t.commit_file("b.txt", "b\n", "b");
    let repo = open(t.path()).unwrap();

    // Clean baseline.
    let (head_state, index, working) = fetch_worktree_status(t.path()).unwrap();
    assert_eq!(
        head_state,
        HeadState::Branch {
            ref_name: "refs/heads/main".into(),
            oid: head.clone()
        }
    );
    assert_eq!(index.staged_count, 0);
    assert_eq!(index.conflicted_count, 0);
    assert_eq!(working.unstaged_count, 0);
    assert_eq!(working.untracked_count, 0);
    assert!(!working.dirty);

    // Staged change only.
    t.write_file("a.txt", "a-staged\n");
    t.git_ok(&["add", "--", "a.txt"]);
    let (_, index, working) = fetch_worktree_status(t.path()).unwrap();
    assert_eq!(index.staged_count, 1);
    assert_eq!(index.conflicted_count, 0);
    assert_eq!(working.unstaged_count, 0);
    assert_eq!(working.untracked_count, 0);
    assert!(working.dirty);

    // Unstaged change only (second file).
    t.write_file("b.txt", "b-unstaged\n");
    let (_, index, working) = fetch_worktree_status(t.path()).unwrap();
    assert_eq!(index.staged_count, 1);
    assert_eq!(working.unstaged_count, 1);
    assert_eq!(working.untracked_count, 0);
    assert!(working.dirty);

    // Untracked file.
    t.write_file("u.txt", "untracked\n");
    let (_, index, working) = fetch_worktree_status(t.path()).unwrap();
    assert_eq!(index.staged_count, 1);
    assert_eq!(working.unstaged_count, 1);
    assert_eq!(working.untracked_count, 1);
    assert!(working.dirty);

    // Staged plus unstaged change on the same file (XY = MM).
    t.write_file("a.txt", "a-both\n");
    let (_, index, working) = fetch_worktree_status(t.path()).unwrap();
    assert_eq!(index.staged_count, 1);
    assert_eq!(working.unstaged_count, 2);
    assert_eq!(working.untracked_count, 1);
    assert!(working.dirty);

    // list_worktrees uses the same parser.
    let main = repo
        .list_worktrees()
        .unwrap()
        .into_iter()
        .find(|w| w.is_main)
        .unwrap();
    assert_eq!(main.index_state, index);
    assert_eq!(main.working_state, working);
    assert_eq!(main.head, head_state);
}

#[test]
fn status_counts_index_rename() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "same content\n", "init");
    let repo = open(t.path()).unwrap();
    t.git_ok(&["mv", "a.txt", "b.txt"]);

    let wt = repo.list_worktrees().unwrap().into_iter().next().unwrap();
    assert_eq!(wt.index_state.staged_count, 1);
    assert_eq!(wt.index_state.conflicted_count, 0);
    assert_eq!(wt.working_state.unstaged_count, 0);
    assert_eq!(wt.working_state.untracked_count, 0);
    assert!(wt.working_state.dirty);
}

#[test]
fn status_counts_merge_conflict() {
    let t = TestRepo::new();
    t.commit_file("c.txt", "base\n", "base");
    t.git_ok(&["checkout", "-q", "-b", "side"]);
    t.commit_file("c.txt", "side\n", "side");
    t.git_ok(&["checkout", "-q", "main"]);
    t.commit_file("c.txt", "main\n", "main");

    let merge = TestRepo::run_git_in(t.path(), &["merge", "side"]);
    assert!(
        !merge.status.success(),
        "merge was expected to conflict: {}",
        String::from_utf8_lossy(&merge.stdout)
    );

    let (head, index, working) = fetch_worktree_status(t.path()).unwrap();
    assert!(matches!(head, HeadState::Branch { .. }));
    assert_eq!(index.staged_count, 0);
    assert_eq!(index.conflicted_count, 1);
    assert_eq!(working.unstaged_count, 0);
    assert_eq!(working.untracked_count, 0);
    assert!(working.dirty);

    let repo = open(t.path()).unwrap();
    let wt = repo.list_worktrees().unwrap().into_iter().next().unwrap();
    assert_eq!(wt.index_state.conflicted_count, 1);
    assert!(wt.working_state.dirty);
}

#[test]
fn status_unborn_and_detached_heads() {
    let t = TestRepo::new();
    let (head, index, working) = fetch_worktree_status(t.path()).unwrap();
    assert_eq!(
        head,
        HeadState::Unborn {
            ref_name: "refs/heads/main".into()
        }
    );
    assert_eq!(index.staged_count, 0);
    assert!(!working.dirty);

    let oid = t.commit_file("a.txt", "hello\n", "init");
    t.git_ok(&["checkout", "-q", "--detach", "HEAD"]);
    let (head, _, _) = fetch_worktree_status(t.path()).unwrap();
    assert_eq!(head, HeadState::Detached { oid: oid.clone() });

    let repo = open(t.path()).unwrap();
    let wt = repo.list_worktrees().unwrap().into_iter().next().unwrap();
    assert_eq!(wt.head, HeadState::Detached { oid });
    assert_eq!(wt.branch_checked_out, None);
}

#[test]
fn status_is_per_worktree() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "hello\n", "init");
    let wt_path = t.sibling("wt-status");
    let repo = open(t.path()).unwrap();
    repo.worktree_create(
        &wt_path,
        basaka_core::worktree::WorktreeCreateSpec {
            branch: basaka_core::worktree::WorktreeBranch::New("feat".into()),
            start_ref: None,
        },
    )
    .unwrap();
    TestRepo::write_file_in(&wt_path, "a.txt", "dirty in linked wt\n");

    let worktrees = repo.list_worktrees().unwrap();
    let main = worktrees.iter().find(|w| w.is_main).unwrap();
    let linked = worktrees
        .iter()
        .find(|w| same_path(&w.path, &wt_path))
        .unwrap();
    assert!(!main.working_state.dirty);
    assert_eq!(main.working_state.unstaged_count, 0);
    assert!(linked.working_state.dirty);
    assert_eq!(linked.working_state.unstaged_count, 1);
}
