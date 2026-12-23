#![allow(dead_code)]

//! Shared test helpers: temp dirs and real-git repository fixtures.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

/// Owns a unique temp directory; removed best-effort on drop.
pub struct TempDir {
    root: PathBuf,
}

impl TempDir {
    pub fn new() -> Self {
        let id = NEXT_ID.fetch_add(1, Ordering::SeqCst);
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "basaka-git-test-{}-{}-{}",
            std::process::id(),
            id,
            stamp
        ));
        std::fs::create_dir_all(&root).unwrap();
        TempDir { root }
    }

    pub fn path(&self) -> &Path {
        &self.root
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.root.join(name)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

/// A real git repository (or bare repo / uninitialized dir) in a temp dir.
pub struct TestRepo {
    temp: TempDir,
    repo: PathBuf,
}

impl TestRepo {
    /// Non-bare repository at `<temp>/repo` with `main` as initial branch.
    pub fn new() -> Self {
        let temp = TempDir::new();
        let repo = temp.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let fixture = TestRepo { temp, repo };
        fixture.git_ok(&["init", "-q", "-b", "main"]);
        fixture.configure();
        fixture
    }

    /// Bare repository at `<temp>/bare.git`.
    pub fn bare() -> Self {
        let temp = TempDir::new();
        let repo = temp.join("bare.git");
        std::fs::create_dir_all(&repo).unwrap();
        let fixture = TestRepo { temp, repo };
        fixture.git_ok(&["init", "-q", "--bare", "-b", "main"]);
        fixture.configure();
        fixture
    }

    /// Plain directory at `<temp>/repo` with no git repo.
    pub fn uninitialized() -> Self {
        let temp = TempDir::new();
        let repo = temp.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        TestRepo { temp, repo }
    }

    fn configure(&self) {
        self.git_ok(&["config", "user.name", "Basaka Test"]);
        self.git_ok(&["config", "user.email", "test@example.com"]);
        self.git_ok(&["config", "core.autocrlf", "false"]);
        self.git_ok(&["config", "commit.gpgsign", "false"]);
        self.git_ok(&["config", "tag.gpgsign", "false"]);
    }

    pub fn path(&self) -> &Path {
        &self.repo
    }

    /// Directory containing the repo (sibling worktrees live here).
    pub fn root(&self) -> &Path {
        self.temp.path()
    }

    pub fn sibling(&self, name: &str) -> PathBuf {
        self.temp.join(name)
    }

    pub fn run_git_in(dir: &Path, args: &[&str]) -> Output {
        Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .env("LANG", "C")
            .output()
            .expect("failed to spawn git")
    }

    pub fn git_ok_in(dir: &Path, args: &[&str]) -> String {
        let output = Self::run_git_in(dir, args);
        assert!(
            output.status.success(),
            "git {:?} failed in {}: {}\nstdout: {}",
            args,
            dir.display(),
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    pub fn git_ok(&self, args: &[&str]) -> String {
        Self::git_ok_in(&self.repo, args)
    }

    pub fn head_oid(&self) -> String {
        self.git_ok(&["rev-parse", "HEAD"]).trim().to_string()
    }

    pub fn oid_of(&self, rev: &str) -> String {
        self.git_ok(&["rev-parse", rev]).trim().to_string()
    }

    pub fn write_file(&self, rel: &str, content: &str) {
        Self::write_file_in(&self.repo, rel, content);
    }

    pub fn write_file_in(dir: &Path, rel: &str, content: &str) {
        let target = dir.join(rel);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(target, content).unwrap();
    }

    /// Stage everything and commit; returns the new HEAD oid.
    pub fn commit_all(&self, message: &str) -> String {
        self.git_ok(&["add", "-A"]);
        self.git_ok(&["commit", "-q", "-m", message]);
        self.head_oid()
    }

    /// Write one file, stage it, commit it; returns the new HEAD oid.
    pub fn commit_file(&self, rel: &str, content: &str, message: &str) -> String {
        self.write_file(rel, content);
        self.git_ok(&["add", "--", rel]);
        self.git_ok(&["commit", "-q", "-m", message]);
        self.head_oid()
    }
}

pub fn same_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(left), Ok(right)) => left == right,
        _ => a == b,
    }
}

/// Render an absolute path as a git-friendly argument (forward slashes).
pub fn path_arg(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}
