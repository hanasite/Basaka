//! Phase 5 Task S3: 1-hour soak harness (ignored by default).
//!
//! Run with:
//!   BASAKA_SOAK_SECONDS=3600 cargo test -p basaka-engine --test phase5_soak -- --ignored --nocapture
//! Smoke:
//!   BASAKA_SOAK_SECONDS=20 cargo test -p basaka-engine --test phase5_soak -- --ignored --nocapture
//!
//! Drives a real engine child with two live fixture-agent runs, external git
//! commits in two worktrees, dirty bursts and WS pings; asserts a contiguous
//! event stream (zero gaps/resyncs), PONG output continuity, projection ==
//! git, and prints a machine-readable `SOAK_OK ...` summary line.

mod common;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine as _;
use common::{TempDir, TestRepo};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio_tungstenite::tungstenite::Message;

#[derive(Default)]
struct SoakStats {
    events: u64,
    last_seq: i64,
    gap_count: u64,
    max_gap: i64,
    resync_count: u64,
    run_resync_count: u64,
    protocol_errors: Vec<(String, String)>,
    seen_commits: HashSet<String>,
    pongs: u64,
    pings_sent: u64,
    last_offsets: HashMap<String, u64>,
    non_monotonic_offsets: u64,
    run_outputs: u64,
    ws_closed: bool,
    ws_errors: u64,
    snapshots: HashSet<String>,
    per_run_text: HashMap<String, String>,
    per_run_pongs: HashMap<String, u64>,
}

fn find_crlf(raw: &[u8]) -> Option<usize> {
    raw.windows(2).position(|pair| pair == b"\r\n")
}

fn decode_chunked(raw: &[u8]) -> String {
    let mut out = Vec::new();
    let mut rest = raw;
    while let Some(pos) = find_crlf(rest) {
        let size_line = String::from_utf8_lossy(&rest[..pos]);
        let size = usize::from_str_radix(size_line.trim(), 16).unwrap_or(0);
        let after = &rest[pos + 2..];
        if size == 0 || after.len() < size {
            break;
        }
        out.extend_from_slice(&after[..size]);
        rest = after[size..].strip_prefix(b"\r\n").unwrap_or(&after[size..]);
    }
    String::from_utf8_lossy(&out).into_owned()
}

async fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    token: &str,
    body: Option<&str>,
) -> (u16, String) {
    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connect to soak engine");
    let mut request = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n"
    );
    if let Some(body) = body {
        request.push_str("Content-Type: application/json\r\n");
        request.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    if let Some(body) = body {
        request.push_str(body);
    }
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write soak http request");
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .await
        .expect("read soak http response");
    let head_end = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("http header terminator");
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);
    let chunked = head
        .lines()
        .any(|line| line.to_ascii_lowercase().contains("transfer-encoding: chunked"));
    let body = if chunked {
        decode_chunked(&raw[head_end + 4..])
    } else {
        String::from_utf8_lossy(&raw[head_end + 4..]).into_owned()
    };
    (status, body)
}

async fn rpc_result(addr: SocketAddr, token: &str, method: &str, params: Value) -> Value {
    let body = json!({ "method": method, "params": params }).to_string();
    let (status, text) = http_request(addr, "POST", "/rpc", token, Some(&body)).await;
    assert_eq!(status, 200, "rpc {method} failed with HTTP {status}: {text}");
    let parsed: Value = serde_json::from_str(&text).expect("rpc json");
    assert_eq!(parsed["ok"], Value::Bool(true), "rpc {method}: {parsed}");
    parsed["result"].clone()
}

async fn git(cwd: PathBuf, args: Vec<String>) -> String {
    tokio::task::spawn_blocking(move || {
        let output = std::process::Command::new("git")
            .args(&args)
            .current_dir(&cwd)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .output()
            .expect("spawn git");
        assert!(
            output.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).into_owned()
    })
    .await
    .expect("git task")
}

async fn git_refs(cwd: &Path) -> BTreeSet<(String, String)> {
    let out = git(
        cwd.to_path_buf(),
        vec![
            "for-each-ref".into(),
            "--format=%(refname) %(objectname)".into(),
            "refs/heads".into(),
        ],
    )
    .await;
    out.lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let (name, oid) = line.split_once(' ').expect("for-each-ref pair");
            (name.to_string(), oid.to_string())
        })
        .collect()
}

async fn sample_rss_mb(pid: u32) -> Option<f64> {
    if cfg!(windows) {
        tokio::task::spawn_blocking(move || {
            let output = std::process::Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-Command",
                    &format!("(Get-Process -Id {pid}).WorkingSet64"),
                ])
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&output.stdout);
            let bytes: u64 = text.trim().parse().ok()?;
            Some(bytes as f64 / (1024.0 * 1024.0))
        })
        .await
        .ok()
        .flatten()
    } else {
        None
    }
}

impl SoakStats {
    fn handle_frame(&mut self, text: &str) {
        let Ok(frame) = serde_json::from_str::<Value>(text) else {
            self.protocol_errors.push(("PARSE".into(), "invalid json".into()));
            return;
        };
        match frame["type"].as_str() {
            Some("event") => {
                let event = &frame["event"];
                let seq = event["seq"].as_i64().unwrap_or(-1);
                if seq != self.last_seq + 1 {
                    self.gap_count += 1;
                    let gap = seq - self.last_seq - 1;
                    if gap > self.max_gap {
                        self.max_gap = gap;
                    }
                    if self.protocol_errors.len() < 20 {
                        self.protocol_errors.push((
                            "SEQ_GAP".into(),
                            format!("expected {}, got {seq}", self.last_seq + 1),
                        ));
                    }
                }
                self.last_seq = seq;
                self.events += 1;
                if event["type"] == "commit.created" {
                    if let Some(oid) = event["payload"]["oid"].as_str() {
                        self.seen_commits.insert(oid.to_string());
                    }
                }
            }
            Some("run.snapshot") => {
                let run = &frame["run"];
                let run_id = run["run_id"].as_str().unwrap_or("").to_string();
                let offset = run["output_total_bytes"].as_u64().unwrap_or(0);
                self.snapshots.insert(run_id.clone());
                let entry = self.last_offsets.entry(run_id).or_insert(0);
                if offset > *entry {
                    *entry = offset;
                }
            }
            Some("run.output") => {
                let run_id = frame["run_id"].as_str().unwrap_or("").to_string();
                let end_offset = frame["end_offset"].as_u64().unwrap_or(0);
                let entry = self.last_offsets.entry(run_id.clone()).or_insert(0);
                if end_offset > *entry {
                    *entry = end_offset;
                } else {
                    self.non_monotonic_offsets += 1;
                }
                self.run_outputs += 1;
                if let Some(data) = frame["data"].as_str() {
                    if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(data) {
                        let chunk = String::from_utf8_lossy(&bytes);
                        let buffer = self.per_run_text.entry(run_id.clone()).or_default();
                        buffer.push_str(&chunk);
                        let total = buffer.matches("PONG").count() as u64;
                        let previous = *self.per_run_pongs.get(&run_id).unwrap_or(&0);
                        if total > previous {
                            self.pongs += total - previous;
                            self.per_run_pongs.insert(run_id, total);
                        }
                    }
                }
            }
            Some("error") => {
                let code = frame["code"].as_str().unwrap_or("").to_string();
                let message = frame["message"].as_str().unwrap_or("").to_string();
                match code.as_str() {
                    "RESYNC_REQUIRED" => self.resync_count += 1,
                    "RUN_RESYNC_REQUIRED" => self.run_resync_count += 1,
                    _ => self.protocol_errors.push((code, message)),
                }
            }
            Some("hello") | Some("pong") => {}
            other => self
                .protocol_errors
                .push(("UNKNOWN_FRAME".into(), format!("{other:?}"))),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore]
async fn soak_engine_runs_watcher_and_ws_stream() {
    let duration_secs: u64 = std::env::var("BASAKA_SOAK_SECONDS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(3600);
    let commit_interval_secs: u64 = std::env::var("BASAKA_SOAK_COMMIT_INTERVAL_SECS")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(5)
        .max(1);
    let started = Instant::now();

    // --- Repo with two extra worktrees committed before the engine starts ---
    let temp = TempDir::new();
    let repo = TestRepo::with_initial_commit();
    let repo_dir = repo.path().to_path_buf();
    let wt1 = temp.join("soak-wt1");
    let wt2 = temp.join("soak-wt2");
    git(
        repo_dir.clone(),
        vec![
            "worktree".into(),
            "add".into(),
            "-q".into(),
            "-b".into(),
            "soak-wt1".into(),
            wt1.to_string_lossy().into_owned(),
            "main".into(),
        ],
    )
    .await;
    git(
        repo_dir.clone(),
        vec![
            "worktree".into(),
            "add".into(),
            "-q".into(),
            "-b".into(),
            "soak-wt2".into(),
            wt2.to_string_lossy().into_owned(),
            "main".into(),
        ],
    )
    .await;
    let worktrees = [wt1.clone(), wt2.clone()];

    // --- Engine child ---
    let settings = temp.join("user-settings.json");
    std::fs::write(&settings, "{}").unwrap();
    let token_file = temp.join("engine.token");
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_basaka-engine"));
    command
        .args([
            "--repo",
            repo_dir.to_str().unwrap(),
            "--port",
            "0",
            "--token-file",
            token_file.to_str().unwrap(),
        ])
        .env("BASAKA_HOME", temp.join("basaka-home"))
        .env("BASAKA_USER_CLAUDE_SETTINGS", &settings)
        .env("BASAKA_CLAUDE_BIN", env!("CARGO_BIN_EXE_basaka-fixture-agent"))
        .env("BASAKA_HOOK_BIN", env!("CARGO_BIN_EXE_basaka-hook"))
        .env("BASAKA_LOG_DIR", temp.join("logs"))
        .env("FAKE_AGENT_MODE", "interactive")
        .env("FAKE_AGENT_ENV_DIR", temp.join("agent-env"))
        .env("FAKE_AGENT_ARGS_FILE", temp.join("agent-args"))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().expect("spawn soak engine");
    let engine_pid = child.id().expect("engine pid");
    let stdout = child.stdout.take().expect("engine stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(20), reader.read_line(&mut line))
        .await
        .expect("engine address timeout")
        .expect("read engine address");
    let info: Value = serde_json::from_str(line.trim()).expect("address json");
    let addr: SocketAddr = info["address"]
        .as_str()
        .expect("address field")
        .parse()
        .expect("address parse");
    let token = loop {
        if let Ok(text) = std::fs::read_to_string(&token_file) {
            let token = text.trim().to_string();
            if !token.is_empty() {
                break token;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };

    // --- Conversations and live runs (one per extra worktree) ---
    let listed_wts = rpc_result(addr, &token, "worktree.list", json!({})).await;
    let mut worktree_ids = Vec::new();
    for wt_path in &worktrees {
        let target = wt_path
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
        let found = listed_wts
            .as_array()
            .unwrap()
            .iter()
            .find(|wt| {
                wt["path"]
                    .as_str()
                    .unwrap_or("")
                    .replace('\\', "/")
                    .to_ascii_lowercase()
                    == target
            })
            .unwrap_or_else(|| panic!("worktree missing from list: {listed_wts}"));
        worktree_ids.push(found["id"].as_str().unwrap().to_string());
    }
    let mut run_ids = Vec::new();
    for conv_wt in &worktree_ids {
        let conversation = rpc_result(
            addr,
            &token,
            "conversation.create",
            json!({ "worktree_id": conv_wt }),
        )
        .await;
        let run = rpc_result(
            addr,
            &token,
            "run.start",
            json!({ "conversation_id": conversation["id"] }),
        )
        .await;
        assert_eq!(run["state"], "running", "{run}");
        run_ids.push(run["id"].as_str().unwrap().to_string());
    }

    // --- WebSocket: subscribe from 0, follow both runs ---
    let url = format!("ws://127.0.0.1:{}/ws?token={token}", addr.port());
    let (ws, _) = tokio_tungstenite::connect_async(url)
        .await
        .expect("connect soak ws");
    let (mut sink, mut stream) = ws.split();
    // First frames: hello + subscribe.
    let hello = tokio::time::timeout(Duration::from_secs(10), stream.next())
        .await
        .expect("hello timeout")
        .expect("ws closed")
        .expect("ws error");
    let hello_text = hello.into_text().unwrap();
    let hello: Value = serde_json::from_str(&hello_text).unwrap();
    assert_eq!(hello["type"], "hello", "{hello}");
    sink.send(Message::text(
        json!({ "type": "subscribe", "since_seq": 0 }).to_string(),
    ))
    .await
    .unwrap();
    for run_id in &run_ids {
        sink.send(Message::text(
            json!({ "type": "run.follow", "run_id": run_id }).to_string(),
        ))
        .await
        .unwrap();
    }

    let stats = Arc::new(Mutex::new(SoakStats::default()));
    let stats_reader = stats.clone();
    let reader_handle = tokio::spawn(async move {
        loop {
            let next = match stream.next().await {
                Some(Ok(message)) => message,
                Some(Err(_)) => {
                    let mut stats = stats_reader.lock().unwrap();
                    stats.ws_errors += 1;
                    stats.ws_closed = true;
                    break;
                }
                None => {
                    let mut stats = stats_reader.lock().unwrap();
                    stats.ws_closed = true;
                    break;
                }
            };
            match next {
                Message::Text(text) => stats_reader.lock().unwrap().handle_frame(&text),
                Message::Close(_) => {
                    let mut stats = stats_reader.lock().unwrap();
                    stats.ws_closed = true;
                    break;
                }
                Message::Ping(_) | Message::Pong(_) | Message::Binary(_) => {}
                Message::Frame(_) => {}
            }
        }
    });

    // Wait for both run snapshots so inputs go to a live PTY.
    let snapshot_deadline = Instant::now() + Duration::from_secs(15);
    loop {
        {
            let stats = stats.lock().unwrap();
            if run_ids.iter().all(|id| stats.snapshots.contains(id)) {
                break;
            }
        }
        assert!(
            Instant::now() < snapshot_deadline,
            "timed out waiting for run.snapshot frames"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let rss_start = sample_rss_mb(engine_pid).await;
    let mut rss_end = rss_start;

    let mut expected_commits: HashSet<String> = HashSet::new();
    let mut health_checks = 0u64;
    let mut commit_counter = 0u64;
    let mut burst_counter = 0u64;
    let mut burst_files: Vec<PathBuf> = Vec::new();
    let mut next_commit = Instant::now() + Duration::from_secs(commit_interval_secs);
    let mut next_burst = Instant::now() + Duration::from_secs(30);
    let mut next_health = Instant::now() + Duration::from_secs(60);
    let end_at = started + Duration::from_secs(duration_secs);

    async fn check_health(
        addr: SocketAddr,
        token: &str,
        repo_dir: &Path,
        stats: &Arc<Mutex<SoakStats>>,
    ) {
        let refs = rpc_result(addr, token, "refs.list", json!({})).await;
        let mut projected: BTreeSet<(String, String)> = BTreeSet::new();
        for entry in refs.as_array().unwrap() {
            let name = entry["name"].as_str().unwrap().to_string();
            if name.starts_with("refs/heads/") {
                projected.insert((name, entry["target_oid"].as_str().unwrap().to_string()));
            }
        }
        let expected = git_refs(repo_dir).await;
        assert_eq!(projected, expected, "health: engine refs diverged from git");
        let stats = stats.lock().unwrap();
        assert_eq!(stats.gap_count, 0, "health: WS seq gaps {}", stats.gap_count);
        assert_eq!(stats.resync_count, 0, "health: WS resyncs {}", stats.resync_count);
    }

    check_health(addr, &token, &repo_dir, &stats).await;
    health_checks += 1;

    while Instant::now() < end_at {
        let now = Instant::now();

        if now >= next_commit {
            next_commit = now + Duration::from_secs(commit_interval_secs);
            commit_counter += 1;
            let index = (commit_counter as usize - 1) % worktrees.len();
            let wt = &worktrees[index];
            let file = wt.join(format!("soak-commit-{commit_counter}.txt"));
            std::fs::write(&file, format!("soak content {commit_counter}\n")).unwrap();
            git(wt.clone(), vec!["add".into(), "-A".into()]).await;
            git(
                wt.clone(),
                vec![
                    "commit".into(),
                    "-q".into(),
                    "-m".into(),
                    format!("soak commit {commit_counter}"),
                ],
            )
            .await;
            let oid = git(wt.clone(), vec!["rev-parse".into(), "HEAD".into()])
                .await
                .trim()
                .to_string();
            expected_commits.insert(oid);

            let run_id = &run_ids[index % run_ids.len()];
            sink.send(Message::text(
                json!({ "type": "run.input", "run_id": run_id, "text": "ping\r", "submit": false })
                    .to_string(),
            ))
            .await
            .unwrap();
            stats.lock().unwrap().pings_sent += 1;
        }

        if now >= next_burst {
            next_burst = now + Duration::from_secs(30);
            burst_counter += 1;
            for old in burst_files.drain(..) {
                let _ = std::fs::remove_file(old);
            }
            let churn_dir = worktrees[0].join("soak-churn");
            std::fs::create_dir_all(&churn_dir).unwrap();
            for i in 0..20 {
                let path = churn_dir.join(format!("burst-{burst_counter}-{i}.txt"));
                std::fs::write(&path, format!("churn {burst_counter} {i}\n")).unwrap();
                burst_files.push(path);
            }
            for i in 0..10 {
                let run_id = &run_ids[i % run_ids.len()];
                sink.send(Message::text(
                    json!({ "type": "run.input", "run_id": run_id, "text": "ping\r", "submit": false })
                        .to_string(),
                ))
                .await
                .unwrap();
                stats.lock().unwrap().pings_sent += 1;
            }
        }

        if now >= next_health {
            next_health = now + Duration::from_secs(60);
            check_health(addr, &token, &repo_dir, &stats).await;
            health_checks += 1;
            rss_end = sample_rss_mb(engine_pid).await.or(rss_end);
        }

        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    // --- End-of-run checks ---
    // Let the watcher deliver the last commit events and echo the last pings.
    let settle_deadline = Instant::now() + Duration::from_secs(20);
    loop {
        {
            let stats = stats.lock().unwrap();
            if expected_commits.iter().all(|oid| stats.seen_commits.contains(oid))
                && stats.pongs >= stats.pings_sent
            {
                break;
            }
        }
        if Instant::now() >= settle_deadline {
            let stats = stats.lock().unwrap();
            let missing: Vec<&String> = expected_commits
                .iter()
                .filter(|oid| !stats.seen_commits.contains(*oid))
                .collect();
            panic!(
                "soak settle timeout: missing commit events {missing:?}, pongs={} pings={}",
                stats.pongs, stats.pings_sent
            );
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    check_health(addr, &token, &repo_dir, &stats).await;
    health_checks += 1;
    rss_end = sample_rss_mb(engine_pid).await.or(rss_end);

    let elapsed = started.elapsed().as_secs();
    let stats_snapshot = {
        let stats = stats.lock().unwrap();
        (
            stats.events,
            stats.pongs,
            stats.pings_sent,
            stats.last_seq,
            stats.gap_count,
            stats.max_gap,
            stats.resync_count,
            stats.run_resync_count,
            stats.protocol_errors.clone(),
            stats.seen_commits.clone(),
            stats.non_monotonic_offsets,
            stats.ws_closed,
            stats.ws_errors,
            stats.run_outputs,
        )
    };
    let (
        events,
        pongs,
        pings_sent,
        last_seq,
        gap_count,
        max_gap,
        resync_count,
        run_resync_count,
        protocol_errors,
        seen_commits,
        non_monotonic_offsets,
        ws_closed,
        ws_errors,
        run_outputs,
    ) = stats_snapshot;

    let missing_commits: Vec<&String> = expected_commits
        .iter()
        .filter(|oid| !seen_commits.contains(*oid))
        .collect();
    let extra_commits: Vec<&String> = seen_commits
        .iter()
        .filter(|oid| !expected_commits.contains(*oid))
        .collect();
    let alive = child.try_wait().map(|status| status.is_none()).unwrap_or(false);

    let failure_summary = format!(
        "seconds={elapsed} events={events} commits={} pongs={pongs} pings={pings_sent} last_seq={last_seq} max_gap={max_gap} gap_count={gap_count} resyncs={resync_count} run_resyncs={run_resync_count} errors={protocol_errors:?} missing_commits={missing_commits:?} extra_commits={extra_commits:?} non_monotonic_offsets={non_monotonic_offsets} run_outputs={run_outputs} ws_closed={ws_closed} ws_errors={ws_errors} engine_alive={alive} health_checks={health_checks}",
        expected_commits.len()
    );

    // Stop runs and shut the engine down before asserting so cleanup always
    // happens even if an assertion below fails.
    for run_id in &run_ids {
        let _ = http_request(
            addr,
            "POST",
            "/rpc",
            &token,
            Some(&json!({ "method": "run.stop", "params": { "run_id": run_id } }).to_string()),
        )
        .await;
    }
    reader_handle.abort();
    let _ = child.kill().await;
    let _ = child.wait().await;

    assert!(missing_commits.is_empty(), "{failure_summary}");
    assert!(extra_commits.is_empty(), "{failure_summary}");
    assert_eq!(gap_count, 0, "{failure_summary}");
    assert_eq!(max_gap, 0, "{failure_summary}");
    assert_eq!(resync_count, 0, "{failure_summary}");
    assert_eq!(run_resync_count, 0, "{failure_summary}");
    assert!(protocol_errors.is_empty(), "{failure_summary}");
    assert_eq!(non_monotonic_offsets, 0, "{failure_summary}");
    assert!(run_outputs > 0, "{failure_summary}");
    assert_eq!(pongs, pings_sent, "{failure_summary}");
    assert!(pongs > 0, "{failure_summary}");
    assert!(!ws_closed && ws_errors == 0, "{failure_summary}");
    assert!(alive, "engine exited during soak: {failure_summary}");

    println!(
        "SOAK_OK seconds={elapsed} events={events} commits={} pongs={pongs} rss_start_mb={} rss_end_mb={} max_gap=0 health_checks={health_checks} last_seq={last_seq}",
        expected_commits.len(),
        rss_start.map(|value| format!("{value:.1}")).unwrap_or_else(|| "n/a".into()),
        rss_end.map(|value| format!("{value:.1}")).unwrap_or_else(|| "n/a".into()),
    );
}
