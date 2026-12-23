mod common;

use basaka_git::{
    diff_branch, diff_worktree, open, DiffLineKind, DiffScope, FileDiff, UNTRACKED_MAX_BYTES,
};

use common::TestRepo;

fn paths(diffs: &[FileDiff]) -> Vec<String> {
    diffs.iter().map(|d| d.path.clone()).collect()
}

#[test]
fn diff_commit_root_modify_add_delete() {
    let t = TestRepo::new();
    t.write_file("a.txt", "1\n2\n3\n");
    t.write_file("c.txt", "gone\n");
    t.commit_all("root");
    let c1 = t.head_oid();

    t.git_ok(&["rm", "-q", "c.txt"]);
    t.write_file("a.txt", "1\nTWO\n3\n4\n");
    t.write_file("b.txt", "new file\n");
    t.commit_all("second");
    let c2 = t.head_oid();

    let repo = open(t.path()).unwrap();

    // Root commit: diff against the empty tree, all added.
    let root = repo.diff_commit(&c1).unwrap();
    assert_eq!(paths(&root), vec!["a.txt", "c.txt"]);
    let a = &root[0];
    assert!(!a.binary);
    assert_eq!(a.old_path, None);
    assert_eq!(a.hunks.len(), 1);
    let hunk = &a.hunks[0];
    assert_eq!(hunk.old_start, 0);
    assert_eq!(hunk.old_lines, 0);
    assert_eq!(hunk.new_start, 1);
    assert_eq!(hunk.new_lines, 3);
    assert_eq!(hunk.header, "@@ -0,0 +1,3 @@");
    assert_eq!(
        hunk.lines
            .iter()
            .map(|l| (l.kind, l.old_no, l.new_no, l.text.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (DiffLineKind::Add, None, Some(1), "1"),
            (DiffLineKind::Add, None, Some(2), "2"),
            (DiffLineKind::Add, None, Some(3), "3"),
        ]
    );

    // Second commit: modify, add, delete.
    let second = repo.diff_commit(&c2).unwrap();
    assert_eq!(paths(&second), vec!["a.txt", "b.txt", "c.txt"]);

    let a = &second[0];
    assert_eq!(a.old_path, None);
    let hunk = &a.hunks[0];
    assert_eq!((hunk.old_start, hunk.old_lines), (1, 3));
    assert_eq!((hunk.new_start, hunk.new_lines), (1, 4));
    assert_eq!(
        hunk.lines
            .iter()
            .map(|l| (l.kind, l.old_no, l.new_no, l.text.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (DiffLineKind::Context, Some(1), Some(1), "1"),
            (DiffLineKind::Del, Some(2), None, "2"),
            (DiffLineKind::Add, None, Some(2), "TWO"),
            (DiffLineKind::Context, Some(3), Some(3), "3"),
            (DiffLineKind::Add, None, Some(4), "4"),
        ]
    );

    let b = &second[1];
    assert_eq!(b.hunks[0].old_lines, 0);
    assert_eq!(b.hunks[0].lines.len(), 1);
    assert_eq!(b.hunks[0].lines[0].kind, DiffLineKind::Add);
    assert_eq!(b.hunks[0].lines[0].text, "new file");

    let c = &second[2];
    let hunk = &c.hunks[0];
    assert_eq!((hunk.old_start, hunk.old_lines), (1, 1));
    assert_eq!((hunk.new_start, hunk.new_lines), (0, 0));
    assert_eq!(
        hunk.lines
            .iter()
            .map(|l| (l.kind, l.old_no, l.new_no, l.text.as_str()))
            .collect::<Vec<_>>(),
        vec![(DiffLineKind::Del, Some(1), None, "gone")]
    );
}

#[test]
fn diff_commit_flags_binary_files() {
    let t = TestRepo::new();
    t.commit_file("a.txt", "a\n", "text");
    std::fs::write(t.path().join("bin.dat"), [0u8, 1, 2, 3]).unwrap();
    t.commit_all("binary");
    let oid = t.head_oid();

    let repo = open(t.path()).unwrap();
    let diffs = repo.diff_commit(&oid).unwrap();
    assert_eq!(paths(&diffs), vec!["bin.dat"]);
    assert!(diffs[0].binary);
    assert!(diffs[0].hunks.is_empty());
}

#[test]
fn diff_commit_reports_rename() {
    let t = TestRepo::new();
    t.commit_file("old.txt", "same content\n", "init");
    t.git_ok(&["mv", "old.txt", "new.txt"]);
    t.git_ok(&["commit", "-q", "-m", "rename"]);
    let oid = t.head_oid();

    let repo = open(t.path()).unwrap();
    let diffs = repo.diff_commit(&oid).unwrap();
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0].path, "new.txt");
    assert_eq!(diffs[0].old_path.as_deref(), Some("old.txt"));
    assert!(!diffs[0].binary);
    assert!(diffs[0].hunks.is_empty());
}

#[test]
fn diff_worktree_staged_unstaged_and_untracked() {
    let t = TestRepo::new();
    t.commit_file("x.txt", "x\n", "x");
    t.commit_file("y.txt", "y\n", "y");

    // Staged modification of x.txt.
    t.write_file("x.txt", "x-staged\n");
    t.git_ok(&["add", "--", "x.txt"]);
    let staged = diff_worktree(t.path(), DiffScope::Staged).unwrap();
    assert_eq!(paths(&staged), vec!["x.txt"]);
    assert_eq!(staged[0].hunks[0].lines[0].kind, DiffLineKind::Del);
    assert_eq!(staged[0].hunks[0].lines[0].text, "x");
    assert_eq!(staged[0].hunks[0].lines[1].kind, DiffLineKind::Add);
    assert_eq!(staged[0].hunks[0].lines[1].text, "x-staged");
    assert!(diff_worktree(t.path(), DiffScope::Unstaged)
        .unwrap()
        .is_empty());
    assert_eq!(
        paths(&diff_worktree(t.path(), DiffScope::All).unwrap()),
        vec!["x.txt"]
    );

    // Unstaged modification of y.txt.
    t.write_file("y.txt", "y-unstaged\n");
    let unstaged = diff_worktree(t.path(), DiffScope::Unstaged).unwrap();
    assert_eq!(paths(&unstaged), vec!["y.txt"]);
    assert_eq!(
        paths(&diff_worktree(t.path(), DiffScope::Staged).unwrap()),
        vec!["x.txt"]
    );
    assert_eq!(
        paths(&diff_worktree(t.path(), DiffScope::All).unwrap()),
        vec!["x.txt", "y.txt"]
    );

    // Untracked text file + untracked binary file.
    t.write_file("u.txt", "u1\nu2\n");
    std::fs::write(t.path().join("bin.dat"), [0u8, 159, 146, 150]).unwrap();

    let all = diff_worktree(t.path(), DiffScope::All).unwrap();
    assert_eq!(paths(&all), vec!["x.txt", "y.txt", "bin.dat", "u.txt"]);

    let u = all.iter().find(|d| d.path == "u.txt").unwrap();
    assert!(!u.binary);
    assert_eq!(u.old_path, None);
    assert_eq!(u.hunks.len(), 1);
    assert_eq!(u.hunks[0].header, "@@ -0,0 +1,2 @@");
    assert_eq!((u.hunks[0].old_start, u.hunks[0].old_lines), (0, 0));
    assert_eq!((u.hunks[0].new_start, u.hunks[0].new_lines), (1, 2));
    assert_eq!(
        u.hunks[0]
            .lines
            .iter()
            .map(|l| (l.kind, l.old_no, l.new_no, l.text.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (DiffLineKind::Add, None, Some(1), "u1"),
            (DiffLineKind::Add, None, Some(2), "u2"),
        ]
    );

    let bin = all.iter().find(|d| d.path == "bin.dat").unwrap();
    assert!(bin.binary);
    assert!(bin.hunks.is_empty());

    // Untracked files are only part of the `All` scope.
    assert_eq!(
        paths(&diff_worktree(t.path(), DiffScope::Staged).unwrap()),
        vec!["x.txt"]
    );
    assert_eq!(
        paths(&diff_worktree(t.path(), DiffScope::Unstaged).unwrap()),
        vec!["y.txt"]
    );
}

#[test]
fn diff_worktree_all_on_unborn_repository() {
    let t = TestRepo::new();
    t.write_file("a.txt", "hello\n");
    t.git_ok(&["add", "--", "a.txt"]);
    t.write_file("u.txt", "untracked\n");

    let staged = diff_worktree(t.path(), DiffScope::Staged).unwrap();
    assert_eq!(paths(&staged), vec!["a.txt"]);
    assert_eq!(staged[0].hunks[0].lines[0].text, "hello");

    let all = diff_worktree(t.path(), DiffScope::All).unwrap();
    assert_eq!(paths(&all), vec!["a.txt", "u.txt"]);
    assert_eq!(all[1].hunks[0].lines[0].text, "untracked");
}

#[test]
fn diff_worktree_marks_large_untracked_file_as_binary_without_text_diff() {
    let t = TestRepo::new();
    t.commit_file("x.txt", "x\n", "x");
    let big_len = UNTRACKED_MAX_BYTES as usize + 1024;
    let big = vec![b'a'; big_len];
    std::fs::write(t.path().join("big.txt"), &big).unwrap();

    let all = diff_worktree(t.path(), DiffScope::All).unwrap();
    let entry = all.iter().find(|d| d.path == "big.txt").unwrap();
    assert!(entry.binary, "over-cap untracked file must be flagged");
    assert!(entry.hunks.is_empty());
}

#[test]
fn diff_branch_uses_three_dot_merge_base() {
    let t = TestRepo::new();
    t.commit_file("base.txt", "base\n", "base");
    t.git_ok(&["checkout", "-q", "-b", "feat"]);
    t.commit_file("feat.txt", "feat\n", "feat 1");
    t.write_file("base.txt", "base-feat\n");
    t.git_ok(&["add", "--", "base.txt"]);
    t.git_ok(&["commit", "-q", "-m", "feat 2"]);
    t.git_ok(&["checkout", "-q", "main"]);
    t.commit_file("main-only.txt", "main\n", "main only");

    let diffs = diff_branch(t.path(), "main", "feat").unwrap();
    assert_eq!(paths(&diffs), vec!["base.txt", "feat.txt"]);
    assert!(!paths(&diffs).contains(&"main-only.txt".to_string()));
}

#[test]
fn diff_commit_paths_with_spaces_ignore_git_tab_suffix() {
    let t = TestRepo::new();
    t.commit_file("sp ace.txt", "a\nb\n", "init");
    t.write_file("sp ace.txt", "a\nc\n");
    t.git_ok(&["add", "--", "sp ace.txt"]);
    t.git_ok(&["commit", "-q", "-m", "modify spaced"]);
    let modified = t.head_oid();

    let repo = open(t.path()).unwrap();
    let diffs = repo.diff_commit(&modified).unwrap();
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0].path, "sp ace.txt");
    assert_eq!(diffs[0].old_path, None);
    assert_eq!(diffs[0].hunks.len(), 1);
    assert_eq!(diffs[0].hunks[0].lines[0].text, "a");

    // Rename from a spaced path to another spaced path, with content change.
    t.git_ok(&["mv", "sp ace.txt", "new name.txt"]);
    t.write_file("new name.txt", "a\nd\n");
    t.git_ok(&["add", "--", "new name.txt"]);
    t.git_ok(&["commit", "-q", "-m", "rename spaced"]);
    let renamed = t.head_oid();

    let diffs = repo.diff_commit(&renamed).unwrap();
    assert_eq!(diffs.len(), 1);
    assert_eq!(diffs[0].path, "new name.txt");
    assert_eq!(diffs[0].old_path.as_deref(), Some("sp ace.txt"));
    assert_eq!(diffs[0].hunks.len(), 1);
    assert_eq!(diffs[0].hunks[0].lines[1].text, "c");
    assert_eq!(diffs[0].hunks[0].lines[2].text, "d");
}

#[test]
fn diff_worktree_paths_with_spaces() {
    let t = TestRepo::new();
    t.commit_file("sp ace.txt", "a\n", "init");
    t.write_file("sp ace.txt", "b\n");
    t.write_file("un tracked.txt", "u\n");

    let unstaged = diff_worktree(t.path(), DiffScope::Unstaged).unwrap();
    assert_eq!(paths(&unstaged), vec!["sp ace.txt"]);

    let all = diff_worktree(t.path(), DiffScope::All).unwrap();
    assert_eq!(paths(&all), vec!["sp ace.txt", "un tracked.txt"]);
    assert_eq!(all[1].hunks[0].lines[0].text, "u");
}
