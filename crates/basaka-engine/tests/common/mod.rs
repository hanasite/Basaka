#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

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
            "basaka-engine-test-{}-{}-{}",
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

pub struct TestRepo {
    temp: TempDir,
    repo: PathBuf,
}

impl TestRepo {
    pub fn new() -> Self {
        let temp = TempDir::new();
        let repo = temp.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let fixture = TestRepo { temp, repo };
        fixture.init_and_configure();
        fixture
    }

    /// Repository at `<temp>/<rel>`; lets tests place the repo under paths
    /// containing components such as `target` or `dist`.
    pub fn new_nested(rel: &str) -> Self {
        let temp = TempDir::new();
        let repo = temp.join(rel);
        std::fs::create_dir_all(&repo).unwrap();
        let fixture = TestRepo { temp, repo };
        fixture.init_and_configure();
        fixture
    }

    fn init_and_configure(&self) {
        self.git_ok(&["init", "-q", "-b", "main"]);
        self.git_ok(&["config", "user.name", "Basaka Test"]);
        self.git_ok(&["config", "user.email", "test@example.com"]);
        self.git_ok(&["config", "core.autocrlf", "false"]);
        self.git_ok(&["config", "commit.gpgsign", "false"]);
        self.git_ok(&["config", "tag.gpgsign", "false"]);
    }

    pub fn with_initial_commit() -> Self {
        let fixture = Self::new();
        fixture.commit_file("README.md", "hello\n", "initial");
        fixture
    }

    pub fn with_initial_commit_nested(rel: &str) -> Self {
        let fixture = Self::new_nested(rel);
        fixture.commit_file("README.md", "hello\n", "initial");
        fixture
    }

    pub fn path(&self) -> &Path {
        &self.repo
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
            "git {:?} failed in {}: {}",
            args,
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    pub fn git_ok(&self, args: &[&str]) -> String {
        Self::git_ok_in(&self.repo, args)
    }

    pub fn head_oid(&self) -> String {
        self.git_ok(&["rev-parse", "HEAD"]).trim().to_string()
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

    pub fn commit_file(&self, rel: &str, content: &str, message: &str) -> String {
        self.write_file(rel, content);
        self.git_ok(&["add", "--", rel]);
        self.git_ok(&["commit", "-q", "-m", message]);
        self.head_oid()
    }
}
