mod common;

use basaka_core::git::RefKind;
use basaka_git::open;

use common::TestRepo;

#[test]
fn list_refs_classifies_tags_remotes_and_skips_symrefs() {
    let t = TestRepo::new();
    let head = t.commit_file("a.txt", "hello\n", "init");
    t.git_ok(&["branch", "feat"]);
    t.git_ok(&["tag", "v1"]);
    t.git_ok(&["tag", "-a", "v2", "-m", "annotated"]);
    t.git_ok(&["update-ref", "refs/remotes/origin/main", &head]);
    t.git_ok(&[
        "symbolic-ref",
        "refs/remotes/origin/HEAD",
        "refs/remotes/origin/main",
    ]);
    // Refs outside heads/tags/remotes are not exposed as RefEntry.
    t.git_ok(&["update-ref", "refs/custom/note", &head]);

    let repo = open(t.path()).unwrap();
    let refs = repo.list_refs().unwrap();

    // No short names, no symrefs, no custom namespace.
    assert!(refs.iter().all(|r| r.name.starts_with("refs/")));
    assert!(!refs.iter().any(|r| r.name == "refs/remotes/origin/HEAD"));
    assert!(!refs.iter().any(|r| r.name == "refs/custom/note"));

    let main = refs
        .iter()
        .find(|r| r.name == "refs/heads/main")
        .expect("main branch");
    assert_eq!(main.kind, RefKind::Branch);
    assert_eq!(main.target_oid, head);
    assert_eq!(main.peeled_oid, None);

    let feat = refs
        .iter()
        .find(|r| r.name == "refs/heads/feat")
        .expect("feat branch");
    assert_eq!(feat.kind, RefKind::Branch);
    assert_eq!(feat.target_oid, head);
    assert_eq!(feat.peeled_oid, None);

    let light = refs
        .iter()
        .find(|r| r.name == "refs/tags/v1")
        .expect("lightweight tag");
    assert_eq!(light.kind, RefKind::Tag);
    assert_eq!(light.target_oid, head);
    assert_eq!(light.peeled_oid, None);

    let annotated = refs
        .iter()
        .find(|r| r.name == "refs/tags/v2")
        .expect("annotated tag");
    assert_eq!(annotated.kind, RefKind::Tag);
    let tag_object_oid = t.oid_of("refs/tags/v2");
    assert_eq!(annotated.target_oid, tag_object_oid);
    assert_ne!(
        annotated.target_oid, head,
        "annotated tag points at tag object"
    );
    assert_eq!(annotated.peeled_oid.as_deref(), Some(head.as_str()));

    let remote = refs
        .iter()
        .find(|r| r.name == "refs/remotes/origin/main")
        .expect("remote ref");
    assert_eq!(remote.kind, RefKind::Remote);
    assert_eq!(remote.target_oid, head);
    assert_eq!(remote.peeled_oid, None);
}

#[test]
fn scan_returns_refs_and_worktrees_together() {
    let t = TestRepo::new();
    let first = t.commit_file("a.txt", "hello\n", "init");
    let second = t.commit_file("b.txt", "world\n", "second");
    t.git_ok(&["branch", "topic", &first]);

    let repo = open(t.path()).unwrap();
    let scan = repo.scan().unwrap();

    assert_eq!(scan.repository.id, repo.id());
    assert!(!scan.repository.is_unborn);
    assert_eq!(scan.worktrees.len(), 1);
    assert_eq!(
        scan.worktrees[0].branch_checked_out.as_deref(),
        Some("refs/heads/main")
    );
    assert_eq!(scan.worktrees[0].head.oid(), Some(second.as_str()));

    let main = scan
        .refs
        .iter()
        .find(|r| r.name == "refs/heads/main")
        .unwrap();
    assert_eq!(main.target_oid, second);
    let topic = scan
        .refs
        .iter()
        .find(|r| r.name == "refs/heads/topic")
        .unwrap();
    assert_eq!(topic.target_oid, first);
}
