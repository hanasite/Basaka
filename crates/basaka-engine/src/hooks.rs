//! Hook command construction and the `basaka-hook` forwarding shim.
//!
//! The shim reads hook JSON from stdin and POSTs it to `BASAKA_HOOK_URL` with
//! `Authorization: Bearer $BASAKA_HOOK_TOKEN`. It never blocks the agent:
//! network I/O is bounded by a ~2s deadline and failures are reported through
//! the exit code only (never printing the token or hook body).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use basaka_agent::claude::validate_hook_command;
use basaka_core::error::BasakaError;
use basaka_core::Result;

/// Environment variable selecting the `basaka-hook` executable.
pub const HOOK_BIN_ENV: &str = "BASAKA_HOOK_BIN";
/// Hook endpoint URL passed to the agent as an env var.
pub const HOOK_URL_ENV: &str = "BASAKA_HOOK_URL";
/// Per-run hook token passed to the agent as an env var.
pub const HOOK_TOKEN_ENV: &str = "BASAKA_HOOK_TOKEN";
/// Subcommand appended to the shim path in hook settings.
pub const HOOK_SHIM_SUBCOMMAND: &str = "hook-forward";
/// Overall forward timeout; keeps hooks from blocking the agent.
pub const DEFAULT_HOOK_TIMEOUT: Duration = Duration::from_secs(2);

/// Per-request hook ingest failure classes mapped to HTTP statuses by the
/// server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookIngestError {
    Unauthorized,
    InvalidPayload(String),
    Internal(String),
}

impl std::fmt::Display for HookIngestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HookIngestError::Unauthorized => write!(f, "invalid or missing hook token"),
            HookIngestError::InvalidPayload(message) => {
                write!(f, "invalid hook payload: {message}")
            }
            HookIngestError::Internal(message) => write!(f, "hook ingest failed: {message}"),
        }
    }
}

impl std::error::Error for HookIngestError {}

/// Constant-time byte comparison (length mismatch still scans the longer
/// slice). Used for run hook tokens.
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    let mut diff = a.len() ^ b.len();
    let max = a.len().max(b.len());
    for i in 0..max {
        let x = a.get(i).copied().unwrap_or(0);
        let y = b.get(i).copied().unwrap_or(0);
        diff |= usize::from(x ^ y);
    }
    diff == 0
}

/// Resolved hook invocation: the bare command written into hook settings and
/// the directory prepended to the child `PATH` so it resolves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookLaunch {
    pub command: String,
    pub shim_dir: Option<PathBuf>,
}

/// Build the hook command string for a shim executable path.
///
/// Only the executable's file name is used (e.g. `basaka-hook.exe hook-forward`):
/// the launch plan prepends the executable's directory to the child `PATH`, so
/// the command needs no shell-specific path quoting under PowerShell (the
/// Windows hook shell) or POSIX shells, and paths containing spaces are safe.
pub fn hook_command_for(program: &Path) -> Result<String> {
    let name = program
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| "basaka-hook".to_string());
    if name.contains(char::is_whitespace) {
        return Err(BasakaError::Internal(
            "hook shim file name must not contain whitespace".into(),
        ));
    }
    let command = format!("{name} {HOOK_SHIM_SUBCOMMAND}");
    validate_hook_command(&command)?;
    Ok(command)
}

/// Directory to prepend to the child `PATH` so `program` resolves as a bare
/// command. Returns `None` when the program has no parent directory.
pub fn hook_shim_dir_for(program: &Path) -> Option<PathBuf> {
    let parent = program.parent().filter(|dir| !dir.as_os_str().is_empty())?;
    Some(if parent.is_absolute() {
        parent.to_path_buf()
    } else {
        std::env::current_dir().ok()?.join(parent)
    })
}

fn default_hook_program() -> PathBuf {
    if let Some(value) = std::env::var_os(HOOK_BIN_ENV).filter(|value| !value.is_empty()) {
        return PathBuf::from(value);
    }
    let file_name = if cfg!(windows) {
        "basaka-hook.exe"
    } else {
        "basaka-hook"
    };
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join(file_name);
            if candidate.exists() {
                return candidate;
            }
        }
    }
    PathBuf::from("basaka-hook")
}

/// Resolve and validate the hook command used for launch.
///
/// `explicit_override` wins (used by tests and embedders), then
/// `BASAKA_HOOK_BIN`, then a sibling `basaka-hook` binary next to the current
/// executable, then a bare `basaka-hook` looked up on PATH.
pub fn resolve_hook_launch(explicit_override: Option<&str>) -> Result<HookLaunch> {
    if let Some(command) = explicit_override {
        validate_hook_command(command)?;
        return Ok(HookLaunch {
            command: command.to_string(),
            shim_dir: None,
        });
    }
    let program = default_hook_program();
    let command = hook_command_for(&program)?;
    let shim_dir = hook_shim_dir_for(&program);
    Ok(HookLaunch { command, shim_dir })
}

/// Resolve and validate the hook command used for launch.
pub fn resolve_hook_command(explicit_override: Option<&str>) -> Result<String> {
    Ok(resolve_hook_launch(explicit_override)?.command)
}

struct HttpUrl {
    host: String,
    port: u16,
    path: String,
}

fn parse_http_url(url: &str) -> std::result::Result<HttpUrl, String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| "hook URL must use http://".to_string())?;
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], rest[index..].to_string()),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        return Err("hook URL is missing a host".into());
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) if !host.contains(':') => {
            let port = port
                .parse::<u16>()
                .map_err(|_| "hook URL has an invalid port".to_string())?;
            if port == 0 {
                return Err("hook URL port must be non-zero".into());
            }
            (host.to_string(), port)
        }
        _ => (authority.to_string(), 80),
    };
    let lower = host.to_ascii_lowercase();
    if lower != "127.0.0.1" && lower != "localhost" && lower != "[::1]" {
        return Err("hook URL host must be loopback".into());
    }
    Ok(HttpUrl { host, port, path })
}

fn read_http_response(
    stream: &mut TcpStream,
    deadline: Instant,
) -> std::result::Result<(u16, String), String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| "hook request timed out".to_string())?;
        stream
            .set_read_timeout(Some(remaining))
            .map_err(|err| format!("socket timeout setup failed: {err}"))?;
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(head_end) = find_subslice(&buf, b"\r\n\r\n") {
                    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                    let content_length = parse_content_length(&head);
                    let body_len = buf.len() - (head_end + 4);
                    if let Some(expected) = content_length {
                        if body_len >= expected {
                            break;
                        }
                    } else if head.to_ascii_lowercase().contains("connection: close") {
                        continue;
                    } else {
                        // No length and no close hint: small JSON responses are
                        // complete once the header block plus some body arrived.
                        if body_len > 0 {
                            break;
                        }
                    }
                }
            }
            Err(err)
                if err.kind() == std::io::ErrorKind::WouldBlock
                    || err.kind() == std::io::ErrorKind::TimedOut =>
            {
                return Err("hook request timed out".into());
            }
            Err(err) => return Err(format!("hook response read failed: {err}")),
        }
    }
    let Some(head_end) = find_subslice(&buf, b"\r\n\r\n") else {
        return Err("hook response missing headers".into());
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| "hook response has no status code".to_string())?;
    let body = String::from_utf8_lossy(&buf[head_end + 4..]).into_owned();
    Ok((status, body))
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_content_length(head: &str) -> Option<usize> {
    for line in head.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("content-length") {
                return value.trim().parse().ok();
            }
        }
    }
    None
}

/// POST a hook payload to the engine. Returns `(status, body)`.
///
/// The token is sent only in the `Authorization` header and never appears in
/// errors or logs.
pub fn post_hook_payload(
    url: &str,
    token: &str,
    body: &[u8],
    timeout: Duration,
) -> std::result::Result<(u16, String), String> {
    let parsed = parse_http_url(url)?;
    let deadline = Instant::now() + timeout;
    let addrs: Vec<SocketAddr> = (parsed.host.as_str(), parsed.port)
        .to_socket_addrs()
        .map_err(|err| format!("cannot resolve hook URL host: {err}"))?
        .collect();
    if addrs.is_empty() {
        return Err("hook URL host resolved to no addresses".into());
    }
    let mut last_err = String::from("connect failed");
    let mut stream = None;
    for addr in addrs {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err("hook request timed out".into());
        }
        match TcpStream::connect_timeout(&addr, remaining) {
            Ok(sock) => {
                stream = Some(sock);
                break;
            }
            Err(err) => last_err = format!("hook connect failed: {err}"),
        }
    }
    let mut stream = stream.ok_or(last_err)?;
    let _ = stream.set_nodelay(true);
    let host_header = if parsed.host.contains(':') {
        format!(
            "[{}]:{}",
            parsed.host.trim_matches(|c| c == '[' || c == ']'),
            parsed.port
        )
    } else {
        format!("{}:{}", parsed.host, parsed.port)
    };
    let mut request = format!(
        "POST {} HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        parsed.path,
        host_header,
        token,
        body.len()
    )
    .into_bytes();
    request.extend_from_slice(body);
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .filter(|d| !d.is_zero())
        .ok_or_else(|| "hook request timed out".to_string())?;
    stream
        .set_write_timeout(Some(remaining))
        .map_err(|err| format!("socket timeout setup failed: {err}"))?;
    stream
        .write_all(&request)
        .map_err(|err| format!("hook request write failed: {err}"))?;
    let _ = stream.flush();
    read_http_response(&mut stream, deadline)
}

/// Read hook JSON from stdin and forward it to the engine endpoint configured
/// by `BASAKA_HOOK_URL` / `BASAKA_HOOK_TOKEN`.
pub fn forward_stdin_to_engine() -> std::result::Result<(), String> {
    let url = std::env::var(HOOK_URL_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("{HOOK_URL_ENV} is not set"))?;
    let token = std::env::var(HOOK_TOKEN_ENV)
        .ok()
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("{HOOK_TOKEN_ENV} is not set"))?;
    let mut body = Vec::new();
    std::io::stdin()
        .take(4 * 1024 * 1024)
        .read_to_end(&mut body)
        .map_err(|err| format!("failed to read hook stdin: {err}"))?;
    let (status, _response) = post_hook_payload(&url, &token, &body, DEFAULT_HOOK_TIMEOUT)?;
    if (200..300).contains(&status) {
        Ok(())
    } else {
        Err(format!("hook endpoint returned HTTP {status}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn constant_time_eq_matches_length_and_content() {
        assert!(constant_time_eq(b"secret", b"secret"));
        assert!(!constant_time_eq(b"secret", b"secrex"));
        assert!(!constant_time_eq(b"secret", b"secre"));
        assert!(!constant_time_eq(b"", b"a"));
        assert!(constant_time_eq(b"", b""));
    }

    #[test]
    fn parse_url_accepts_only_loopback_http() {
        let parsed = parse_http_url("http://127.0.0.1:1234/hook").unwrap();
        assert_eq!(parsed.host, "127.0.0.1");
        assert_eq!(parsed.port, 1234);
        assert_eq!(parsed.path, "/hook");

        let parsed = parse_http_url("http://localhost:9").unwrap();
        assert_eq!(parsed.port, 9);
        assert_eq!(parsed.path, "/");

        assert!(parse_http_url("https://127.0.0.1:9/hook").is_err());
        assert!(parse_http_url("http://evil.example:9/hook").is_err());
        assert!(parse_http_url("http://127.0.0.1:0/hook").is_err());
        assert!(parse_http_url("http://127.0.0.1:notaport/hook").is_err());
    }

    #[test]
    fn hook_command_is_bare_name_and_shim_dir_resolves_parent() {
        let base = std::env::current_dir().unwrap();
        let program = base.join("opt").join("basaka").join("basaka-hook");
        let command = hook_command_for(&program).unwrap();
        assert_eq!(command, "basaka-hook hook-forward");
        assert!(!command.contains('"'));
        assert_eq!(
            hook_shim_dir_for(&program),
            Some(base.join("opt").join("basaka"))
        );

        let spaced = base.join("opt").join("my tools").join("basaka-hook");
        assert_eq!(
            hook_command_for(&spaced).unwrap(),
            "basaka-hook hook-forward"
        );
        assert_eq!(
            hook_shim_dir_for(&spaced),
            Some(base.join("opt").join("my tools"))
        );

        // Bare names have no parent directory to prepend.
        assert_eq!(hook_shim_dir_for(Path::new("basaka-hook")), None);

        // A relative program dir resolves against the current directory.
        let relative = Path::new("tools/basaka-hook");
        assert_eq!(
            hook_shim_dir_for(relative),
            Some(std::env::current_dir().unwrap().join("tools"))
        );

        let explicit = resolve_hook_command(Some("basaka-hook hook-forward")).unwrap();
        assert_eq!(explicit, "basaka-hook hook-forward");
        let launch = resolve_hook_launch(Some("basaka-hook hook-forward")).unwrap();
        assert_eq!(launch.shim_dir, None);
        assert!(resolve_hook_command(Some("\"bad\" command")).is_err());

        let spaced_name = base.join("opt").join("tools").join("basaka hook");
        assert!(hook_command_for(&spaced_name).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn hook_command_uses_bare_windows_file_name() {
        let program = Path::new(r"C:\tools\basaka-hook.exe");
        let command = hook_command_for(program).unwrap();
        assert_eq!(command, "basaka-hook.exe hook-forward");
        assert_eq!(hook_shim_dir_for(program), Some(PathBuf::from(r"C:\tools")));

        let spaced = Path::new(r"C:\my tools\basaka-hook.exe");
        assert_eq!(
            hook_command_for(spaced).unwrap(),
            "basaka-hook.exe hook-forward"
        );
        assert_eq!(
            hook_shim_dir_for(spaced),
            Some(PathBuf::from(r"C:\my tools"))
        );
        assert!(!hook_command_for(spaced).unwrap().contains('\\'));
    }

    #[test]
    fn post_hook_payload_sends_bearer_and_body() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let n = stream.read(&mut chunk).unwrap();
                if n == 0 {
                    break;
                }
                buf.extend_from_slice(&chunk[..n]);
                if find_subslice(&buf, b"\r\n\r\n").is_some() {
                    break;
                }
            }
            let text = String::from_utf8_lossy(&buf).into_owned();
            assert!(text.starts_with("POST /hook HTTP/1.1\r\n"));
            assert!(text.contains("Authorization: Bearer test-token"));
            assert!(text.contains("Host: 127.0.0.1:"));
            let response =
                "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}";
            stream.write_all(response.as_bytes()).unwrap();
        });
        let url = format!("http://127.0.0.1:{}/hook", addr.port());
        let (status, body) =
            post_hook_payload(&url, "test-token", b"{\"hello\":1}", Duration::from_secs(2))
                .unwrap();
        handle.join().unwrap();
        assert_eq!(status, 200);
        assert!(body.contains("ok"));
    }

    #[test]
    fn post_hook_payload_times_out_quickly() {
        // Non-routable / closed port should fail fast or at the deadline.
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let url = format!("http://127.0.0.1:{port}/hook");
        let started = Instant::now();
        let result = post_hook_payload(&url, "tok", b"{}", Duration::from_millis(300));
        assert!(result.is_err());
        assert!(started.elapsed() < Duration::from_secs(2));
    }
}
