mod common;

use std::collections::HashSet;

use basaka_core::worktree::{WorktreeBranch, WorktreeCreateSpec};
use basaka_git::open;

use common::TestRepo;

fn detached(start_ref: &str) -> WorktreeCreateSpec {
    WorktreeCreateSpec {
        branch: WorktreeBranch::Detached,
        start_ref: Some(start_ref.to_string()),
    }
}

#[test]
fn graph_linear_and_merge_commits() {
    let t = TestRepo::new();
    let c1 = t.commit_file("a.txt", "a\n", "first");
    let c2 = t.commit_file("b.txt", "b\n", "second");
    t.git_ok(&["checkout", "-q", "-b", "feat"]);
    let c3 = t.commit_file("c.txt", "c\n", "feat one");
    t.git_ok(&["checkout", "-q", "main"]);
    t.git_ok(&["merge", "--no-ff", "-q", "-m", "merge feat", "feat"]);
    let merge_oid = t.head_oid();

    let repo = open(t.path()).unwrap();
    let tips = repo.all_tips().unwrap();
    assert!(tips.contains(&merge_oid));

    let commits = repo.graph_page(&tips, 100, 0).unwrap();
    assert_eq!(commits.len(), 4);

    let head = &commits[0];
    assert_eq!(head.oid, merge_oid);
    assert_eq!(head.parents, vec![c2.clone(), c3.clone()]);
    assert_eq!(head.subject, "merge feat");
    assert!(head.refs.contains(&"refs/heads/main".to_string()));
    assert!(head.author_ts > 0 && head.committer_ts > 0);

    let feat_commit = commits.iter().find(|c| c.oid == c3).unwrap();
    assert_eq!(feat_commit.parents, vec![c2.clone()]);
    assert!(feat_commit.refs.contains(&"refs/heads/feat".to_string()));

    let root = commits.iter().find(|c| c.oid == c1).unwrap();
    assert!(root.parents.is_empty());
    assert_eq!(root.subject, "first");

    // Topological order: every parent in the page comes after its children.
    for (idx, commit) in commits.iter().enumerate() {
        for parent in &commit.parents {
            if let Some(pidx) = commits.iter().position(|c| &c.oid == parent) {
                assert!(
                    pidx > idx,
                    "parent {parent} must follow child {}",
                    commit.oid
                );
            }
        }
    }
}

#[test]
fn graph_page_paginates_with_skip_and_limit() {
    let t = TestRepo::new();
    let mut oids = Vec::new();
    for i in 0..5 {
        oids.push(t.commit_file(
            &format!("f{i}.txt"),
            &format!("line {i}\n"),
            &format!("commit {i}"),
        ));
    }
    let repo = open(t.path()).unwrap();
    let newest_first: Vec<String> = oids.iter().rev().cloned().collect();

    let page1 = repo.graph_page(&[oids[4].clone()], 2, 0).unwrap();
    assert_eq!(
        page1.iter().map(|c| c.oid.clone()).collect::<Vec<_>>(),
        newest_first[0..2].to_vec()
    );
    let page2 = repo.graph_page(&[oids[4].clone()], 2, 2).unwrap();
    assert_eq!(
        page2.iter().map(|c| c.oid.clone()).collect::<Vec<_>>(),
        newest_first[2..4].to_vec()
    );
    let page3 = repo.graph_page(&[oids[4].clone()], 2, 4).unwrap();
    assert_eq!(
        page3.iter().map(|c| c.oid.clone()).collect::<Vec<_>>(),
        newest_first[4..5].to_vec()
    );
    let page4 = repo.graph_page(&[oids[4].clone()], 2, 6).unwrap();
    assert!(page4.is_empty());

    assert!(repo
        .graph_page(&[oids[4].clone()], 0, 0)
        .unwrap()
        .is_empty());
    assert!(repo.graph_page(&[], 10, 0).unwrap().is_empty());
}

#[test]
fn graph_incremental_returns_only_new_commits() {
    let t = TestRepo::new();
    let c1 = t.commit_file("a.txt", "a\n", "one");
    let c2 = t.commit_file("b.txt", "b\n", "two");
    let repo = open(t.path()).unwrap();

    let initial = repo.graph_page(&repo.all_tips().unwrap(), 100, 0).unwrap();
    let known: HashSet<String> = initial.iter().map(|c| c.oid.clone()).collect();
    assert_eq!(known.len(), 2);

    // Nothing new yet.
    let empty = repo.graph_incremental(&[c2.clone()], &known, 100).unwrap();
    assert!(empty.is_empty());

    let c3 = t.commit_file("c.txt", "c\n", "three");
    let c4 = t.commit_file("d.txt", "d\n", "four");
    let incremental = repo.graph_incremental(&[c4.clone()], &known, 100).unwrap();
    assert_eq!(
        incremental
            .iter()
            .map(|c| c.oid.clone())
            .collect::<Vec<_>>(),
        vec![c4.clone(), c3.clone()]
    );
    assert_eq!(incremental[1].parents, vec![c2.clone()]);
    assert_eq!(incremental[1].subject, "three");

    let mut known2 = known.clone();
    known2.insert(c3.clone());
    known2.insert(c4.clone());
    assert!(repo
        .graph_incremental(&[c4.clone()], &known2, 100)
        .unwrap()
        .is_empty());
    assert!(repo.graph_incremental(&[], &known, 100).unwrap().is_empty());
    assert!(repo
        .graph_incremental(&[c4.clone()], &known, 0)
        .unwrap()
        .is_empty());
    let _ = c1;
}

#[test]
fn all_tips_includes_refs_peeled_tags_and_worktree_heads() {
    let t = TestRepo::new();
    let c1 = t.commit_file("a.txt", "a\n", "one");
    let c2 = t.commit_file("b.txt", "b\n", "two");
    t.git_ok(&["checkout", "-q", "-b", "feat"]);
    let c3 = t.commit_file("c.txt", "c\n", "three");
    t.git_ok(&["checkout", "-q", "main"]);
    t.git_ok(&["tag", "-a", "v1", "-m", "tag", c3.as_str()]);
    let tag_obj = t.oid_of("refs/tags/v1");
    assert_ne!(tag_obj, c3);

    let repo = open(t.path()).unwrap();
    let wt_path = t.sibling("wt-detached");
    repo.worktree_create(&wt_path, detached(&c1)).unwrap();

    let tips = repo.all_tips().unwrap();
    let set: HashSet<String> = tips.iter().cloned().collect();
    assert!(set.contains(&c2), "main tip");
    assert!(set.contains(&c3), "feat tip");
    assert!(set.contains(&c1), "detached worktree head");
    assert!(!set.contains(&tag_obj), "tag object must be peeled");
    // Deduplicated.
    assert_eq!(tips.len(), set.len());
}

#[test]
fn empty_and_unborn_repo_graph_is_empty() {
    let t = TestRepo::new();
    let repo = open(t.path()).unwrap();
    let tips = repo.all_tips().unwrap();
    assert!(tips.is_empty());
    assert!(repo.graph_page(&tips, 10, 0).unwrap().is_empty());
    assert!(repo
        .graph_incremental(&[], &HashSet::new(), 10)
        .unwrap()
        .is_empty());
}

#[test]
fn graph_rejects_option_like_tip() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "a\n", "one");
    let repo = open(t.path()).unwrap();
    let err = repo.graph_page(&["--all".to_string()], 10, 0).unwrap_err();
    assert_eq!(err.code(), "INTERNAL");
}
