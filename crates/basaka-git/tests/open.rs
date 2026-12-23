mod common;

use basaka_core::worktree::HeadState;
use basaka_git::open;

use common::{path_arg, same_path, TestRepo};

#[test]
fn open_normal_repo() {
    let t = TestRepo::new();
    let oid = t.commit_file("a.txt", "hello\n", "init");

    let repo = open(t.path()).expect("open repo");

    let info = repo.info();
    assert!(info.id.starts_with("r_"));
    assert_eq!(info.id.len(), 18);
    assert!(same_path(&info.root_path, t.path()));
    assert!(same_path(&info.git_dir, &t.path().join(".git")));
    assert!(same_path(&info.common_dir, &t.path().join(".git")));
    assert!(!info.is_bare);
    assert!(!info.is_unborn);
    assert!(
        info.git_version.starts_with("2."),
        "version: {}",
        info.git_version
    );
    assert_eq!(repo.id(), info.id);

    // Deterministic id across opens.
    let repo2 = open(t.path()).unwrap();
    assert_eq!(repo.id(), repo2.id());

    let scan = repo.scan().unwrap();
    assert_eq!(scan.repository, *info);
    assert!(scan
        .refs
        .iter()
        .any(|r| r.name == "refs/heads/main" && r.target_oid == oid));
    assert_eq!(scan.worktrees.len(), 1);
}

#[test]
fn open_accepts_relative_and_subdir_paths_with_same_id() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "hello\n", "init");
    let nested = t.path().join("sub").join("dir");
    std::fs::create_dir_all(&nested).unwrap();

    let root = open(t.path()).unwrap();
    let sub = open(&nested).unwrap();

    assert_eq!(root.id(), sub.id());
    assert!(same_path(sub.root_path(), t.path()));
    assert!(same_path(sub.common_dir(), &t.path().join(".git")));
}

#[test]
fn open_linked_worktree_shares_repo_id() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "hello\n", "init");
    let wt = t.sibling("wt-feat");
    t.git_ok(&["worktree", "add", "-q", &path_arg(&wt), "-b", "feat"]);

    let main_repo = open(t.path()).unwrap();
    let wt_repo = open(&wt).unwrap();

    assert_eq!(main_repo.id(), wt_repo.id());
    assert!(same_path(wt_repo.root_path(), &wt));
    assert!(same_path(wt_repo.common_dir(), &t.path().join(".git")));
    assert!(!same_path(wt_repo.git_dir(), &t.path().join(".git")));
    assert!(wt_repo.git_dir().join("HEAD").exists());
    assert!(!wt_repo.is_bare());
}

#[test]
fn open_non_repo_is_not_a_repo() {
    let t = TestRepo::uninitialized();
    let err = open(t.path()).err().expect("non-repo must fail");
    assert_eq!(err.code(), "NOT_A_REPO");

    let missing = t.sibling("does-not-exist");
    let err = open(&missing).err().expect("missing path must fail");
    assert_eq!(err.code(), "NOT_A_REPO");

    let file = t.root().join("plain.txt");
    std::fs::write(&file, "x").unwrap();
    let err = open(&file).err().expect("file path must fail");
    assert_eq!(err.code(), "NOT_A_REPO");
}

#[test]
fn open_unborn_repo() {
    let t = TestRepo::new();
    let repo = open(t.path()).unwrap();

    assert!(!repo.is_bare());
    assert!(repo.info().is_unborn);
    assert!(repo.list_refs().unwrap().is_empty());

    let worktrees = repo.list_worktrees().unwrap();
    assert_eq!(worktrees.len(), 1);
    let main = &worktrees[0];
    assert!(main.is_main);
    assert!(same_path(&main.path, t.path()));
    assert_eq!(
        main.head,
        HeadState::Unborn {
            ref_name: "refs/heads/main".into()
        }
    );
    assert_eq!(main.branch_checked_out.as_deref(), Some("refs/heads/main"));
    assert!(!main.working_state.dirty);
    assert_eq!(main.index_state.staged_count, 0);
    assert_eq!(main.index_state.conflicted_count, 0);
    assert_eq!(main.working_state.unstaged_count, 0);
    assert_eq!(main.working_state.untracked_count, 0);
}

#[test]
fn open_bare_repo_sets_flag_and_skips_worktrees() {
    let t = TestRepo::bare();
    let repo = open(t.path()).unwrap();

    let info = repo.info();
    assert!(info.is_bare);
    assert!(info.root_path.as_os_str().is_empty());
    assert!(same_path(&info.git_dir, t.path()));
    assert!(same_path(&info.common_dir, t.path()));
    assert!(info.is_unborn);

    let scan = repo.scan().unwrap();
    assert!(scan.repository.is_bare);
    assert!(scan.refs.is_empty());
    assert!(scan.worktrees.is_empty());
}

#[test]
fn open_bare_repo_with_commit_is_not_unborn() {
    let src = TestRepo::new();
    let oid = src.commit_file("a.txt", "hello\n", "init");
    let bare = TestRepo::bare();

    TestRepo::git_ok_in(
        src.path(),
        &["push", "-q", &path_arg(bare.path()), "main:main"],
    );

    let repo = open(bare.path()).unwrap();
    assert!(repo.is_bare());
    assert!(!repo.info().is_unborn);
    let refs = repo.list_refs().unwrap();
    assert!(refs
        .iter()
        .any(|r| r.name == "refs/heads/main" && r.target_oid == oid));
    assert!(repo.scan().unwrap().worktrees.is_empty());
}
