mod common;

use basaka_git::{
    commit_tree, current_ref_oid, git_commit, git_merge_no_ff, git_merge_squash, merge_in_progress,
    update_ref_cas,
};
use common::TestRepo;

const DATE: &str = "1700000000 +0000";

fn repo_with_initial() -> TestRepo {
    let repo = TestRepo::new();
    repo.commit_file("README.md", "hello\n", "initial");
    repo
}

#[test]
fn commit_tree_is_deterministic_and_cas_writes_ref() {
    let repo = repo_with_initial();
    let main = repo.head_oid();
    repo.git_ok(&["checkout", "-q", "-b", "feat"]);
    let feat = repo.commit_file("feat.txt", "feat\n", "feat");
    repo.git_ok(&["checkout", "-q", "main"]);

    let tree = repo
        .git_ok(&["merge-tree", "--write-tree", &main, &feat])
        .lines()
        .next()
        .unwrap()
        .trim()
        .to_string();
    let first = commit_tree(
        repo.path(),
        &tree,
        &[&main, &feat],
        "Merge feat",
        Some(DATE),
    )
    .unwrap();
    let second = commit_tree(
        repo.path(),
        &tree,
        &[&main, &feat],
        "Merge feat",
        Some(DATE),
    )
    .unwrap();
    assert_eq!(first, second);
    let shape = basaka_git::commit_shape(repo.path(), &first).unwrap();
    assert_eq!(shape.tree_oid, tree);
    assert_eq!(shape.parents, vec![main.clone(), feat.clone()]);

    let wrong_old = update_ref_cas(repo.path(), "refs/heads/main", &first, &feat).unwrap();
    assert_ne!(wrong_old.code, 0);
    assert_eq!(
        current_ref_oid(repo.path(), "refs/heads/main")
            .unwrap()
            .as_deref(),
        Some(main.as_str())
    );

    let ok = update_ref_cas(repo.path(), "refs/heads/main", &first, &main).unwrap();
    assert_eq!(ok.code, 0, "{}", ok.stderr);
    assert_eq!(
        current_ref_oid(repo.path(), "refs/heads/main")
            .unwrap()
            .as_deref(),
        Some(first.as_str())
    );
    assert!(current_ref_oid(repo.path(), "refs/heads/missing")
        .unwrap()
        .is_none());
}

#[test]
fn merge_no_ff_matches_predicted_commit_oid() {
    let repo = repo_with_initial();
    let main = repo.head_oid();
    repo.git_ok(&["checkout", "-q", "-b", "feat"]);
    let feat = repo.commit_file("feat.txt", "feat\n", "feat");
    repo.git_ok(&["checkout", "-q", "main"]);

    let tree = repo
        .git_ok(&["merge-tree", "--write-tree", &main, &feat])
        .lines()
        .next()
        .unwrap()
        .trim()
        .to_string();
    let message = "Merge branch 'feat' into main";
    let predicted = commit_tree(repo.path(), &tree, &[&main, &feat], message, Some(DATE)).unwrap();
    assert!(!merge_in_progress(repo.path()).unwrap());
    let out = git_merge_no_ff(repo.path(), &feat, message, DATE).unwrap();
    assert_eq!(out.code, 0, "{}", out.stderr);
    assert_eq!(repo.head_oid(), predicted);
    assert!(!merge_in_progress(repo.path()).unwrap());
    let parents = repo.git_ok(&["rev-list", "--parents", "-n", "1", &predicted]);
    let parts: Vec<&str> = parents.split_whitespace().collect();
    assert_eq!(parts[1], main);
    assert_eq!(parts[2], feat);
}

#[test]
fn merge_squash_then_commit_matches_predicted_oid() {
    let repo = repo_with_initial();
    let main = repo.head_oid();
    repo.git_ok(&["checkout", "-q", "-b", "feat"]);
    let feat = repo.commit_file("feat.txt", "feat\n", "feat");
    repo.git_ok(&["checkout", "-q", "main"]);

    let tree = repo
        .git_ok(&["merge-tree", "--write-tree", &main, &feat])
        .lines()
        .next()
        .unwrap()
        .trim()
        .to_string();
    let message = "Squash merge feat into main";
    let predicted = commit_tree(repo.path(), &tree, &[&main], message, Some(DATE)).unwrap();
    let squash = git_merge_squash(repo.path(), &feat, DATE).unwrap();
    assert_eq!(squash.code, 0, "{}", squash.stderr);
    assert_eq!(repo.head_oid(), main, "--squash must not move HEAD");
    let commit = git_commit(repo.path(), message, DATE).unwrap();
    assert_eq!(commit.code, 0, "{}", commit.stderr);
    assert_eq!(repo.head_oid(), predicted);
    let parents = repo.git_ok(&["rev-list", "--parents", "-n", "1", &predicted]);
    let parts: Vec<&str> = parents.split_whitespace().collect();
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[1], main);
}
