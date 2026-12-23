//! Test fixture agent used by basaka-engine integration tests.
//!
//! It ignores Claude-style CLI flags, records its argv and selected
//! environment variables to files configured through `FAKE_AGENT_*` env vars,
//! and exposes a handful of input/exit modes. It is never used in production.

use std::io::{BufRead, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

fn env_var(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|value| !value.is_empty())
}

fn atomic_write(path: &Path, content: &str) {
    let tmp = path.with_extension("tmp");
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if std::fs::write(&tmp, content).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

fn dump_startup(args: &[String]) {
    if let Some(path) = env_var("FAKE_AGENT_ARGS_FILE") {
        atomic_write(Path::new(&path), &args.join("\n"));
    }
    if let Some(dir) = env_var("FAKE_AGENT_ENV_DIR") {
        let keys = [
            "BASAKA_HOOK_URL",
            "BASAKA_HOOK_TOKEN",
            "CLAUDE_CONFIG_DIR",
            "ANTHROPIC_AUTH_TOKEN",
            "ANTHROPIC_BASE_URL",
            "ANTHROPIC_DEFAULT_SONNET_MODEL",
            "FAKE_AGENT_MODE",
        ];
        let mut out = String::new();
        for key in keys {
            if let Ok(value) = std::env::var(key) {
                out.push_str(&format!("{key}={value}\n"));
            }
        }
        atomic_write(&PathBuf::from(dir).join("env.txt"), &out);
    }
}

#[cfg(windows)]
fn ignore_ctrlc() {
    #[link(name = "kernel32")]
    extern "system" {
        fn SetConsoleCtrlHandler(
            handler: Option<unsafe extern "system" fn(u32) -> i32>,
            add: i32,
        ) -> i32;
    }
    unsafe extern "system" fn handler(_ctrl_type: u32) -> i32 {
        1
    }
    unsafe {
        SetConsoleCtrlHandler(Some(handler), 1);
    }
}

#[cfg(unix)]
fn ignore_ctrlc() {
    unsafe {
        libc::signal(libc::SIGINT, libc::SIG_IGN);
    }
}

#[cfg(not(any(windows, unix)))]
fn ignore_ctrlc() {}

fn ready() {
    println!("FAKE-AGENT-READY");
    let _ = std::io::stdout().flush();
}

fn sleep_forever() -> ! {
    loop {
        std::thread::sleep(Duration::from_secs(60));
    }
}

fn spawn_child_sleeper() -> Option<u32> {
    let exe = std::env::current_exe().ok()?;
    let child = std::process::Command::new(exe)
        .env("FAKE_AGENT_MODE", "ignore-ctrlc")
        .env_remove("FAKE_AGENT_ENV_DIR")
        .env_remove("FAKE_AGENT_ARGS_FILE")
        .env_remove("FAKE_AGENT_CHILD_PID_FILE")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    Some(child.id())
}

fn post_hook_status(url: &str, token: &str, body: &str) -> Option<u16> {
    let rest = url.strip_prefix("http://")?;
    let (authority, path) = match rest.find('/') {
        Some(index) => (&rest[..index], &rest[index..]),
        None => (rest, "/"),
    };
    let mut stream = std::net::TcpStream::connect(authority).ok()?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(10)));
    let request = format!(
        "POST {path} HTTP/1.1\r\nHost: {authority}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    stream.write_all(request.as_bytes()).ok()?;
    stream.flush().ok()?;
    let mut response = String::new();
    stream.read_to_string(&mut response).ok()?;
    response
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .parse()
        .ok()
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    dump_startup(&args);
    let mode = env_var("FAKE_AGENT_MODE").unwrap_or_else(|| "interactive".to_string());

    if mode == "hook-on-start" {
        if let (Some(url), Some(token)) = (env_var("BASAKA_HOOK_URL"), env_var("BASAKA_HOOK_TOKEN"))
        {
            let body = r#"{"session_id":"e49465a1-2e15-4212-a0de-b621e8ac8158","hook_event_name":"SessionStart","source":"startup"}"#;
            let status = post_hook_status(&url, &token, body).unwrap_or(0);
            if let Some(path) = env_var("FAKE_AGENT_HOOK_STATUS_FILE") {
                atomic_write(Path::new(&path), &status.to_string());
            }
        }
        ready();
        sleep_forever();
    }

    if let Some(rest) = mode.strip_prefix("exit:") {
        let code: i32 = rest.parse().unwrap_or(0);
        ready();
        std::thread::sleep(Duration::from_millis(100));
        std::process::exit(code);
    }
    if let Some(rest) = mode.strip_prefix("big:") {
        let count: usize = rest.parse().unwrap_or(300_000);
        ready();
        let chunk = vec![b'a'; 8192];
        let mut out = std::io::stdout();
        let mut written = 0usize;
        while written < count {
            let take = chunk.len().min(count - written);
            if out.write_all(&chunk[..take]).is_err() {
                break;
            }
            written += take;
        }
        let _ = out.write_all(b"\nBIG-DONE\n");
        let _ = out.flush();
        sleep_forever();
    }
    if let Some(rest) = mode.strip_prefix("spam:") {
        let duration_ms: u64 = rest.parse().unwrap_or(1000);
        ready();
        let started = Instant::now();
        let mut index = 0u64;
        let mut out = std::io::stdout();
        while started.elapsed() < Duration::from_millis(duration_ms) {
            let _ = writeln!(out, "spam-line-{index}");
            let _ = out.flush();
            index += 1;
            std::thread::sleep(Duration::from_millis(5));
        }
        sleep_forever();
    }
    if mode == "ignore-ctrlc" || mode == "sleep" {
        ignore_ctrlc();
        ready();
        sleep_forever();
    }
    if mode == "spawn-child" {
        ignore_ctrlc();
        if let Some(pid) = spawn_child_sleeper() {
            if let Some(path) = env_var("FAKE_AGENT_CHILD_PID_FILE") {
                atomic_write(Path::new(&path), &pid.to_string());
            }
        }
        ready();
        sleep_forever();
    }
    if mode == "spawn-child-exit" {
        if let Some(pid) = spawn_child_sleeper() {
            if let Some(path) = env_var("FAKE_AGENT_CHILD_PID_FILE") {
                atomic_write(Path::new(&path), &pid.to_string());
            }
        }
        ready();
        std::thread::sleep(Duration::from_millis(150));
        std::process::exit(0);
    }

    // Interactive default: line-oriented echo/commands.
    ready();
    let stdin = std::io::stdin();
    let mut reader = std::io::BufReader::new(stdin.lock());
    let mut line = String::new();
    let mut out = std::io::stdout();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => {
                if env_var("FAKE_AGENT_STAY_ON_EOF").is_some() {
                    sleep_forever();
                }
                break;
            }
            Ok(_) => {
                let trimmed = line.trim();
                match trimmed {
                    "ping" => {
                        let _ = writeln!(out, "PONG");
                        let _ = out.flush();
                    }
                    "quit" | "exit" => {
                        let _ = writeln!(out, "BYE");
                        let _ = out.flush();
                        std::process::exit(0);
                    }
                    "sleep" => {
                        ignore_ctrlc();
                        sleep_forever();
                    }
                    "unicode" => {
                        let chunk = "\u{4e2d}".repeat(1024);
                        for _ in 0..40 {
                            let _ = write!(out, "{chunk}");
                        }
                        let _ = writeln!(out, "\nUNICODE-DONE");
                        let _ = out.flush();
                    }
                    other if other.starts_with("exit ") => {
                        let code: i32 = other[5..].trim().parse().unwrap_or(0);
                        std::process::exit(code);
                    }
                    other if other.starts_with("echo ") => {
                        let _ = writeln!(out, "ECHO:{}", &other[5..]);
                        let _ = out.flush();
                    }
                    other => {
                        let _ = writeln!(out, "RECEIVED:{other}");
                        let _ = out.flush();
                    }
                }
            }
            Err(_) => break,
        }
    }
    std::process::exit(0);
}
