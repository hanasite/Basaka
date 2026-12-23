//! Real Claude Code end-to-end smoke test. Ignored by default; consumes quota.
//!
//! Run on demand with:
//! `cargo test -p basaka-engine --test real_claude -- --ignored --nocapture`
//!
//! Verifies against the real `claude` CLI (2.1.357 probe facts):
//! - isolated BASAKA_HOME/CLAUDE_CONFIG_DIR, temp repo + worktree
//! - hooks drive SessionStart -> WaitingForInput, prompt -> Running -> NeedsReview
//! - session id bound, transcript file written and parseable
//! - memory diff empty after a plain turn, then diff/apply works on a synthetic file
//! - stop terminates the process; resume keeps the same provider session id

mod common;

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use basaka_engine::start_server;
use common::{http_request, TempDir, TestRepo};
use serde_json::{json, Value};

const HOOK_BIN: &str = env!("CARGO_BIN_EXE_basaka-hook");

type Outcome = std::result::Result<(), String>;

async fn rpc(addr: std::net::SocketAddr, token: &str, method: &str, params: Value) -> (u16, Value) {
    let body = json!({ "method": method, "params": params }).to_string();
    let auth = format!("Bearer {token}");
    let response = http_request(
        addr,
        "POST",
        "/rpc",
        &[("Authorization", auth.as_str())],
        Some(&body),
    )
    .await;
    let parsed = serde_json::from_str(&response.body).unwrap_or(Value::Null);
    (response.status, parsed)
}

async fn call_ok(
    addr: std::net::SocketAddr,
    token: &str,
    method: &str,
    params: Value,
) -> std::result::Result<Value, String> {
    let (status, body) = rpc(addr, token, method, params).await;
    if status != 200 || body["ok"] != Value::Bool(true) {
        return Err(format!("{method} failed: status={status} body={body}"));
    }
    Ok(body["result"].clone())
}

async fn events(addr: std::net::SocketAddr, token: &str) -> Vec<Value> {
    let (status, body) = rpc(
        addr,
        token,
        "events.subscribe",
        json!({ "since_seq": 0, "limit": 1000 }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    body["result"].as_array().cloned().unwrap_or_default()
}

async fn wait_for<F>(
    timeout: Duration,
    what: &str,
    mut probe: F,
) -> std::result::Result<Value, String>
where
    F: FnMut() -> Option<Value>,
{
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(value) = probe() {
            return Ok(value);
        }
        if Instant::now() >= deadline {
            return Err(format!("timed out waiting for {what}"));
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
}

async fn wait_state(
    addr: std::net::SocketAddr,
    token: &str,
    run_id: &str,
    expected: &str,
    timeout: Duration,
    what: &str,
) -> Outcome {
    let deadline = Instant::now() + timeout;
    loop {
        let attach = call_ok(addr, token, "run.attach", json!({ "run_id": run_id })).await?;
        let state = attach["state"].as_str().unwrap_or("").to_string();
        if state == expected {
            return Ok(());
        }
        let last = format!(
            "state={state} output={}",
            attach["output"].as_str().unwrap_or("")
        );
        if Instant::now() >= deadline {
            return Err(format!(
                "timed out waiting for {what} ({expected}); last {last}"
            ));
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

async fn stop_run(addr: std::net::SocketAddr, token: &str, run_id: &str) {
    let _ = rpc(addr, token, "run.stop", json!({ "run_id": run_id })).await;
}

fn resolve_real_user_settings_path() -> PathBuf {
    if let Some(value) = std::env::var_os("BASAKA_USER_CLAUDE_SETTINGS") {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    if let Some(dir) = std::env::var_os("CLAUDE_CONFIG_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("settings.json");
        }
    }
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()));
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()));
    PathBuf::from(home.expect("user home directory"))
        .join(".claude")
        .join("settings.json")
}

/// On Windows npm installs `claude.cmd` next to the node_modules package;
/// portable-pty needs the real `.exe` path.
fn resolve_claude_bin() -> PathBuf {
    if let Some(value) = std::env::var_os("BASAKA_REAL_CLAUDE_BIN") {
        if !value.is_empty() {
            return PathBuf::from(value);
        }
    }
    #[cfg(windows)]
    {
        if let Some(path_env) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_env) {
                let cmd = dir.join("claude.cmd");
                if cmd.is_file() {
                    let exe = dir
                        .join("node_modules")
                        .join("@anthropic-ai")
                        .join("claude-code")
                        .join("bin")
                        .join("claude.exe");
                    if exe.is_file() {
                        return exe;
                    }
                }
                let exe = dir.join("claude.exe");
                if exe.is_file() {
                    return exe;
                }
            }
        }
    }
    PathBuf::from("claude")
}

#[cfg(windows)]
fn pid_alive(pid: u32) -> bool {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(desired_access: u32, inherit: i32, process_id: u32) -> *mut c_void;
        fn GetExitCodeProcess(handle: *mut c_void, code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;
    if pid == 0 {
        return false;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code);
        CloseHandle(handle);
        ok != 0 && code == STILL_ACTIVE
    }
}

#[cfg(unix)]
fn pid_alive(pid: u32) -> bool {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    unsafe { kill(pid as i32, 0) == 0 }
}

#[cfg(not(any(windows, unix)))]
fn pid_alive(_pid: u32) -> bool {
    false
}

async fn wait_pid_dead(pid: u32) -> Outcome {
    let deadline = Instant::now() + Duration::from_secs(10);
    while pid_alive(pid) {
        if Instant::now() >= deadline {
            return Err(format!("process {pid} still alive after run.stop"));
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(())
}

fn worktree_add(repo: &TestRepo, path: &Path, branch: &str) {
    let path_str = path.to_string_lossy().into_owned();
    TestRepo::git_ok_in(
        repo.path(),
        &["worktree", "add", "-b", branch, path_str.as_str()],
    );
}

fn transcript_has_assistant_text(path: &Path, expected: &str) -> bool {
    let Ok(raw) = std::fs::read_to_string(path) else {
        return false;
    };
    let records = basaka_agent::claude::parse_transcript_jsonl(&raw);
    records.iter().any(|record| {
        record.kind == basaka_agent::claude::TranscriptRecordKind::Assistant
            && record.content.iter().any(|block| match block {
                basaka_agent::claude::TranscriptContent::Text { text } => text.contains(expected),
                _ => false,
            })
    })
}

#[tokio::test]
#[ignore = "real_claude"]
async fn real_claude_smoke() {
    let temp = TempDir::new();
    let home = temp.join("real-claude-home");
    let user_config_dir = temp.join("user-claude");
    std::fs::create_dir_all(&user_config_dir).unwrap();
    let real_settings = resolve_real_user_settings_path();
    assert!(
        real_settings.is_file(),
        "real user Claude settings not found: {}",
        real_settings.display()
    );
    let claude_bin = resolve_claude_bin();
    eprintln!("real_claude: program={}", claude_bin.display());

    // Use the real provider env only for reading (adapter), while pointing the
    // memory apply target at a temp dir so the real user config is untouched.
    std::env::set_var("BASAKA_HOME", &home);
    std::env::set_var("BASAKA_HOOK_BIN", HOOK_BIN);
    std::env::set_var("BASAKA_CLAUDE_BIN", &claude_bin);
    std::env::set_var("BASAKA_USER_CLAUDE_SETTINGS", &real_settings);
    std::env::set_var("CLAUDE_CONFIG_DIR", &user_config_dir);

    let repo = TestRepo::with_initial_commit();
    let worktree_path = repo.sibling("wt-smoke");
    worktree_add(&repo, &worktree_path, "basaka-real-smoke");

    let token = "real-claude-smoke-token";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();
    let live_runs: Mutex<Vec<String>> = Mutex::new(Vec::new());

    let outcome: Outcome = async {
        call_ok(
            addr,
            token,
            "repo.open",
            json!({ "path": repo.path().to_string_lossy() }),
        )
        .await?;
        let worktrees = call_ok(addr, token, "worktree.list", json!({})).await?;
        let worktree_id = worktrees
            .as_array()
            .and_then(|list| {
                list.iter()
                    .find(|wt| {
                        wt["path"]
                            .as_str()
                            .map(|p| Path::new(p) == worktree_path.as_path())
                            .unwrap_or(false)
                    })
                    .and_then(|wt| wt["id"].as_str())
            })
            .ok_or_else(|| format!("worktree not found in projection: {worktrees}"))?
            .to_string();

        let conversation = call_ok(
            addr,
            token,
            "conversation.create",
            json!({ "kind": "lane", "worktree_id": worktree_id }),
        )
        .await?;
        let conversation_id = conversation["id"]
            .as_str()
            .ok_or("missing conversation id")?
            .to_string();
        let config_dir = home
            .join("conversations")
            .join(&conversation_id)
            .join("claude");
        let slug = basaka_agent::cwd_slug(&worktree_path.to_string_lossy());

        // --- Run 1: startup, one short turn, Stop hook -> NeedsReview ---
        let run = call_ok(
            addr,
            token,
            "run.start",
            json!({ "conversation_id": conversation_id }),
        )
        .await?;
        let run_id = run["id"].as_str().ok_or("missing run id")?.to_string();
        live_runs.lock().unwrap().push(run_id.clone());
        eprintln!(
            "real_claude: run1={run_id} pid={:?} config_dir={}",
            run["pid"],
            config_dir.display()
        );

        let wait_before = Instant::now() + Duration::from_secs(120);
        loop {
            let conv = call_ok(addr, token, "conversation.list", json!({})).await?;
            let bound = conv
                .as_array()
                .and_then(|list| list.first())
                .and_then(|c| c["provider_session_id"].as_str())
                .map(str::to_string);
            let attach = call_ok(addr, token, "run.attach", json!({ "run_id": run_id })).await?;
            let state = attach["state"].as_str().unwrap_or("");
            if bound.is_some() && state == "waiting_for_input" {
                break;
            }
            if Instant::now() >= wait_before {
                return Err(format!(
                    "SessionStart hook timeout: bound={bound:?} state={state} output={}",
                    attach["output"].as_str().unwrap_or("")
                ));
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }

        // Give the interactive TUI a moment to finish painting before input.
        tokio::time::sleep(Duration::from_secs(3)).await;
        let prompt = "Reply with exactly: PONG";
        call_ok(
            addr,
            token,
            "run.input",
            json!({ "run_id": run_id, "text": prompt, "submit": true }),
        )
        .await?;
        eprintln!("real_claude: prompt submitted");

        // Wait for the UserPromptSubmit hook (turn started); resend once if
        // the TUI swallowed the first Enter.
        let mut turn_started = false;
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            let evs = events(addr, token).await;
            if evs.iter().any(|event| {
                event["type"] == "run.state_changed"
                    && event["payload"]["run_id"] == run_id
                    && event["payload"]["state"] == "running"
                    && event["payload"]["reason"]
                        .as_str()
                        .unwrap_or("")
                        .contains("turn_started")
            }) {
                turn_started = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        if !turn_started {
            eprintln!("real_claude: no turn_started yet; resending prompt");
            let _ = rpc(
                addr,
                token,
                "run.input",
                json!({ "run_id": run_id, "text": "", "submit": true }),
            )
            .await;
        }

        wait_state(
            addr,
            token,
            &run_id,
            "needs_review",
            Duration::from_secs(150),
            "Stop hook -> NeedsReview",
        )
        .await?;
        eprintln!("real_claude: run1 reached needs_review");

        let evs = events(addr, token).await;
        let run_events: Vec<&Value> = evs
            .iter()
            .filter(|event| event["run_id"] == run_id)
            .collect();
        if !run_events
            .iter()
            .any(|event| event["type"] == "session.bound")
        {
            return Err(format!(
                "session.bound missing from events: {}",
                serde_json::to_string(&run_events).unwrap_or_default()
            ));
        }
        let reasons: Vec<String> = run_events
            .iter()
            .filter(|event| event["type"] == "run.state_changed")
            .filter_map(|event| event["payload"]["reason"].as_str().map(str::to_string))
            .collect();
        if !reasons.iter().any(|r| r == "hook:session_started") {
            return Err(format!("missing hook:session_started in {reasons:?}"));
        }
        if !reasons.iter().any(|r| r == "hook:turn_started") {
            return Err(format!("missing hook:turn_started in {reasons:?}"));
        }
        if !reasons.iter().any(|r| r == "hook:turn_completed") {
            return Err(format!("missing hook:turn_completed in {reasons:?}"));
        }

        let conv = call_ok(addr, token, "conversation.list", json!({})).await?;
        let session_id = conv
            .as_array()
            .and_then(|list| list.first())
            .and_then(|c| c["provider_session_id"].as_str())
            .ok_or("missing bound provider_session_id")?
            .to_string();
        let transcript_path = config_dir
            .join("projects")
            .join(&slug)
            .join(format!("{session_id}.jsonl"));
        eprintln!(
            "real_claude: session_id={session_id} transcript={}",
            transcript_path.display()
        );
        wait_for(Duration::from_secs(30), "assistant transcript text", || {
            transcript_has_assistant_text(&transcript_path, "PONG").then_some(json!(true))
        })
        .await?;

        // --- Memory: empty diff after plain turn, then diff/apply on temp dirs ---
        let changes = call_ok(
            addr,
            token,
            "memory.list_changes",
            json!({ "conversation_id": conversation_id }),
        )
        .await?;
        if !changes["changed"]
            .as_array()
            .map(|a| a.is_empty())
            .unwrap_or(false)
        {
            return Err(format!("expected empty memory diff, got {changes}"));
        }
        let memory_dir = config_dir.join("projects").join(&slug).join("memory");
        std::fs::create_dir_all(&memory_dir).map_err(|e| e.to_string())?;
        std::fs::write(memory_dir.join("real-smoke-note.md"), "smoke memory body\n")
            .map_err(|e| e.to_string())?;
        let changes = call_ok(
            addr,
            token,
            "memory.list_changes",
            json!({ "conversation_id": conversation_id }),
        )
        .await?;
        if changes["changed"][0]["path"] != "real-smoke-note.md"
            || changes["changed"][0]["kind"] != "added"
        {
            return Err(format!("unexpected memory diff: {changes}"));
        }
        let user_memory_file = user_config_dir
            .join("projects")
            .join(&slug)
            .join("memory")
            .join("real-smoke-note.md");
        call_ok(
            addr,
            token,
            "memory.apply_to_user",
            json!({
                "conversation_id": conversation_id,
                "paths": ["real-smoke-note.md"],
                "apply": false
            }),
        )
        .await?;
        if user_memory_file.exists() {
            return Err("dry-run memory apply wrote to user area".into());
        }
        call_ok(
            addr,
            token,
            "memory.apply_to_user",
            json!({
                "conversation_id": conversation_id,
                "paths": ["real-smoke-note.md"],
                "apply": true
            }),
        )
        .await?;
        if !user_memory_file.is_file() {
            return Err("memory apply did not write to temp user config dir".into());
        }
        let changes = call_ok(
            addr,
            token,
            "memory.list_changes",
            json!({ "conversation_id": conversation_id }),
        )
        .await?;
        if !changes["changed"]
            .as_array()
            .map(|a| a.is_empty())
            .unwrap_or(false)
        {
            return Err(format!("memory diff not cleared after apply: {changes}"));
        }

        // --- Stop: process tree must be gone ---
        let pid = run["pid"].as_u64().ok_or("missing run pid")? as u32;
        let stopped = call_ok(addr, token, "run.stop", json!({ "run_id": run_id })).await?;
        if stopped["state"] != "completed" {
            return Err(format!("run1 stop state: {}", stopped["state"]));
        }
        wait_pid_dead(pid).await?;
        eprintln!("real_claude: run1 stopped, pid {pid} dead");

        // --- Resume: same provider session id ---
        let run2 = call_ok(
            addr,
            token,
            "run.start",
            json!({ "conversation_id": conversation_id }),
        )
        .await?;
        let run2_id = run2["id"].as_str().ok_or("missing run2 id")?.to_string();
        live_runs.lock().unwrap().push(run2_id.clone());
        let run2_pid = run2["pid"].as_u64().ok_or("missing run2 pid")? as u32;
        let resumed_events = events(addr, token).await;
        if !resumed_events.iter().any(|event| {
            event["type"] == "session.resumed"
                && event["payload"]["provider_session_id"] == session_id
                && event["payload"]["run_id"] == run2_id
        }) {
            return Err("session.resumed with same provider_session_id missing".into());
        }
        wait_state(
            addr,
            token,
            &run2_id,
            "waiting_for_input",
            Duration::from_secs(120),
            "resume SessionStart hook",
        )
        .await?;
        let conv = call_ok(addr, token, "conversation.list", json!({})).await?;
        let session_after = conv
            .as_array()
            .and_then(|list| list.first())
            .and_then(|c| c["provider_session_id"].as_str())
            .unwrap_or("");
        if session_after != session_id {
            return Err(format!(
                "resume changed session id: {session_after} != {session_id}"
            ));
        }
        if !transcript_path.is_file() {
            return Err("transcript missing after resume".into());
        }
        call_ok(addr, token, "run.stop", json!({ "run_id": run2_id })).await?;
        wait_pid_dead(run2_pid).await?;
        eprintln!("real_claude: resume ok (same session id), run2 stopped");
        Ok(())
    }
    .await;

    // Best-effort cleanup regardless of outcome.
    let to_stop = live_runs.lock().unwrap().clone();
    for run_id in to_stop {
        stop_run(addr, token, &run_id).await;
    }
    server.shutdown().await;
    let worktree_path_str = worktree_path.to_string_lossy().into_owned();
    let _ = TestRepo::run_git_in(
        repo.path(),
        &["worktree", "remove", "--force", worktree_path_str.as_str()],
    );
    let _ = std::fs::remove_dir_all(&worktree_path);
    // temp HOME is removed by TempDir::drop, but clean best-effort now too.
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_dir_all(&user_config_dir);

    if let Err(err) = outcome {
        panic!("real claude smoke failed: {err}");
    }
}
