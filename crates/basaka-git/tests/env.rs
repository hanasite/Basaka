mod common;

use basaka_git::GitCmd;
use common::TestRepo;

#[test]
fn spawned_git_ignores_inherited_git_dir_overrides() {
    let t = TestRepo::new();
    let bogus = t.sibling("bogus-git-dir");
    let bogus_index = t.sibling("bogus-index");
    let bogus_worktree = t.sibling("bogus-worktree");
    // This binary contains a single test, so mutating the process environment
    // cannot race with other tests.
    std::env::set_var("GIT_DIR", &bogus);
    std::env::set_var("GIT_WORK_TREE", &bogus_worktree);
    std::env::set_var("GIT_INDEX_FILE", &bogus_index);
    std::env::set_var("GIT_COMMON_DIR", &bogus);

    let out = GitCmd::new(t.path())
        .run(&["rev-parse", "--git-dir"])
        .unwrap();
    assert_eq!(out.code, 0, "stderr: {}", out.stderr);
    let git_dir = out.stdout_lossy();
    let git_dir = git_dir.trim();
    assert!(
        git_dir.ends_with(".git") || git_dir == ".git",
        "unexpected git dir: {git_dir}"
    );
    assert!(
        !git_dir.contains("bogus"),
        "inherited GIT_DIR leaked into git: {git_dir}"
    );

    std::env::remove_var("GIT_DIR");
    std::env::remove_var("GIT_WORK_TREE");
    std::env::remove_var("GIT_INDEX_FILE");
    std::env::remove_var("GIT_COMMON_DIR");
}
