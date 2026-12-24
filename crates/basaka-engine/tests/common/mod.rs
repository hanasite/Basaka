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

pub struct HttpResponse {
    pub status: u16,
    pub body: String,
    /// Response headers with lowercase names.
    pub headers: Vec<(String, String)>,
}

/// Minimal HTTP/1.1 client for loopback server tests. Sends `Connection:
/// close` and reads until EOF; supports Content-Length and chunked bodies.
pub async fn http_request(
    addr: std::net::SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpResponse {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut request = format!("{method} {path} HTTP/1.1\r\n");
    let mut has_host = false;
    for (key, value) in headers {
        if key.eq_ignore_ascii_case("host") {
            has_host = true;
        }
        request.push_str(&format!("{key}: {value}\r\n"));
    }
    if !has_host {
        request.push_str(&format!("Host: 127.0.0.1:{}\r\n", addr.port()));
    }
    if let Some(body) = body {
        request.push_str(&format!(
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            body.len()
        ));
    }
    request.push_str("Connection: close\r\n\r\n");
    if let Some(body) = body {
        request.push_str(body);
    }

    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connect to test server");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.expect("read response");
    let text = String::from_utf8_lossy(&buf).into_owned();
    let (head, raw_body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    let chunked = head.lines().any(|line| {
        line.to_ascii_lowercase()
            .contains("transfer-encoding: chunked")
    });
    let body = if chunked {
        decode_chunked(raw_body)
    } else {
        raw_body.to_string()
    };
    let headers = head
        .lines()
        .skip(1)
        .filter_map(|line| {
            let (name, value) = line.split_once(':')?;
            Some((name.trim().to_ascii_lowercase(), value.trim().to_string()))
        })
        .collect();
    HttpResponse {
        status,
        body,
        headers,
    }
}

fn decode_chunked(mut raw: &str) -> String {
    let mut out = String::new();
    while let Some((size_line, rest)) = raw.split_once("\r\n") {
        let size = usize::from_str_radix(size_line.trim(), 16).unwrap_or(0);
        if size == 0 {
            break;
        }
        if rest.len() < size {
            break;
        }
        out.push_str(&rest[..size]);
        raw = rest[size..].strip_prefix("\r\n").unwrap_or("");
    }
    out
}
