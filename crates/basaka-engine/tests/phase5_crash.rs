//! Phase 5 Task S2: crash / orphan release-gate tests using the real engine
//! and fixture agent binaries.

mod common;

use std::net::SocketAddr;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use common::{http_request, TempDir, TestRepo};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};

struct TestEngine {
    child: tokio::process::Child,
    addr: SocketAddr,
    token: String,
}

impl TestEngine {
    async fn shutdown(mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }
}

async fn spawn_engine(
    temp: &TempDir,
    repo: &Path,
    token_file: &Path,
    extra_env: &[(&str, String)],
) -> TestEngine {
    let settings = temp.join("user-settings.json");
    if !settings.exists() {
        std::fs::write(
            &settings,
            serde_json::to_vec(&json!({
                "env": {
                    "ANTHROPIC_AUTH_TOKEN": "placeholder-provider-token",
                    "ANTHROPIC_BASE_URL": "http://127.0.0.1:15721",
                    "ANTHROPIC_DEFAULT_SONNET_MODEL": "deepseek-flash"
                }
            }))
            .unwrap(),
        )
        .unwrap();
    }
    let mut command = tokio::process::Command::new(env!("CARGO_BIN_EXE_basaka-engine"));
    command
        .args([
            "--repo",
            repo.to_str().unwrap(),
            "--port",
            "0",
            "--token-file",
            token_file.to_str().unwrap(),
        ])
        .env("BASAKA_HOME", temp.join("home"))
        .env("BASAKA_LOG_DIR", temp.join("logs"))
        .env("BASAKA_USER_CLAUDE_SETTINGS", &settings)
        .env("BASAKA_CLAUDE_BIN", env!("CARGO_BIN_EXE_basaka-fixture-agent"))
        .env("BASAKA_HOOK_BIN", env!("CARGO_BIN_EXE_basaka-hook"))
        .env("BASAKA_HOME", temp.join("home"))
        .env("FAKE_AGENT_MODE", "interactive")
        .env("FAKE_AGENT_ENV_DIR", temp.join("agent-env"))
        .env("FAKE_AGENT_ARGS_FILE", temp.join("agent-args"));
    for (key, value) in extra_env {
        command.env(key, value);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let mut child = command.spawn().expect("spawn basaka-engine");
    let stdout = child.stdout.take().expect("engine stdout");
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let read = tokio::time::timeout(Duration::from_secs(20), reader.read_line(&mut line))
        .await
        .expect("engine address timeout")
        .expect("read engine address");
    assert!(read > 0, "engine closed stdout before printing address");
    let info: Value = serde_json::from_str(line.trim()).expect("address json");
    let addr: SocketAddr = info["address"]
        .as_str()
        .expect("address field")
        .parse()
        .expect("address parse");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    let token = loop {
        if let Ok(text) = std::fs::read_to_string(token_file) {
            let token = text.trim().to_string();
            if !token.is_empty() {
                break token;
            }
        }
        if std::time::Instant::now() >= deadline {
            panic!("timed out waiting for engine token file");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    TestEngine { child, addr, token }
}

async fn rpc(addr: SocketAddr, token: &str, method: &str, params: Value) -> (u16, Value) {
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

fn result_ok(body: &Value) -> &Value {
    assert_eq!(body["ok"], Value::Bool(true), "rpc body: {body}");
    &body["result"]
}

async fn rpc_ok(addr: SocketAddr, token: &str, method: &str, params: Value) -> Value {
    let (status, body) = rpc(addr, token, method, params).await;
    assert_eq!(status, 200, "{body}");
    result_ok(&body).clone()
}

async fn open_repo(addr: SocketAddr, token: &str, repo: &TestRepo) {
    let (status, body) = rpc(
        addr,
        token,
        "repo.open",
        json!({ "path": repo.path().to_string_lossy() }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    result_ok(&body);
}

async fn wait_for<T, F, Fut>(label: &str, timeout_ms: u64, mut probe: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    let deadline = tokio::time::Instant::now() + Duration::from_millis(timeout_ms);
    loop {
        if let Some(value) = probe().await {
            return value;
        }
        if tokio::time::Instant::now() >= deadline {
            panic!("timed out after {timeout_ms}ms waiting for {label}");
        }
        tokio::time::sleep(Duration::from_millis(40)).await;
    }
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

fn kill_pid(pid: u32, tree: bool) {
    if cfg!(windows) {
        let mut args = vec!["/PID".to_string(), pid.to_string(), "/F".to_string()];
        if tree {
            args.push("/T".to_string());
        }
        let _ = std::process::Command::new("taskkill")
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    } else {
        let _ = std::process::Command::new("kill")
            .args(["-9", &pid.to_string()])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

async fn wait_pid_dead(label: &str, pid: u32, timeout_ms: u64) {
    wait_for(label, timeout_ms, || async move {
        if pid_alive(pid) {
            None
        } else {
            Some(())
        }
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn externally_killed_agent_marks_run_finished() {
    let repo = TestRepo::with_initial_commit();
    let temp = TempDir::new();
    let token_file = temp.join("engine.token");
    let engine = spawn_engine(&temp, repo.path(), &token_file, &[]).await;
    let addr = engine.addr;
    let token = engine.token.clone();
    open_repo(addr, &token, &repo).await;

    let conversation = rpc_ok(addr, &token, "conversation.create", json!({})).await;
    let conversation_id = conversation["id"].as_str().unwrap().to_string();
    let run = rpc_ok(
        addr,
        &token,
        "run.start",
        json!({ "conversation_id": conversation_id }),
    )
    .await;
    let run_id = run["id"].as_str().unwrap().to_string();
    let pid = run["pid"].as_u64().unwrap() as u32;
    assert_eq!(run["state"], "running");

    // Wait until the fixture agent is up and attachable.
    let live = wait_for("live attach", 10000, || async {
        let attached = rpc(addr, &token, "run.attach", json!({ "run_id": run_id })).await;
        let value = attached.1["result"].clone();
        let output = value["output"].as_str().unwrap_or("");
        (value["live"] == Value::Bool(true) && output.contains("FAKE-AGENT-READY"))
            .then_some(value)
    })
    .await;
    assert_eq!(live["state"], "running");

    kill_pid(pid, true);
    wait_pid_dead("killed agent pid", pid, 10000).await;

    let finished = wait_for("run to stop being live", 15000, || async {
        let (_, body) = rpc(addr, &token, "run.attach", json!({ "run_id": run_id })).await;
        let value = body["result"].clone();
        (value["live"] == Value::Bool(false)).then_some(value)
    })
    .await;
    let state = finished["state"].as_str().unwrap();
    assert!(
        state == "failed" || state == "completed",
        "unexpected state after external kill: {finished}"
    );

    let events = rpc_ok(
        addr,
        &token,
        "events.subscribe",
        json!({ "since_seq": 0, "limit": 1000 }),
    )
    .await;
    let exited = events
        .as_array()
        .unwrap()
        .iter()
        .find(|event| event["type"] == "run.exited" && event["payload"]["run_id"] == run_id)
        .unwrap_or_else(|| panic!("run.exited event missing: {events}"));
    let exit_code = exited["payload"]["exit_code"].as_i64();
    assert!(
        exit_code.map(|code| code != 0).unwrap_or(true),
        "killed agent should not report exit code 0: {exited}"
    );

    let _ = rpc(addr, &token, "run.stop", json!({ "run_id": run_id })).await;
    engine.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn engine_hard_kill_leaves_orphaned_run_that_restart_reconciles() {
    let repo = TestRepo::with_initial_commit();
    let temp = TempDir::new();
    let token_file = temp.join("engine.token");
    let mut engine1 = spawn_engine(&temp, repo.path(), &token_file, &[]).await;
    let addr1 = engine1.addr;
    let token = engine1.token.clone();
    open_repo(addr1, &token, &repo).await;

    let conversation = rpc_ok(addr1, &token, "conversation.create", json!({})).await;
    let conversation_id = conversation["id"].as_str().unwrap().to_string();
    let run = rpc_ok(
        addr1,
        &token,
        "run.start",
        json!({ "conversation_id": conversation_id }),
    )
    .await;
    let old_run_id = run["id"].as_str().unwrap().to_string();
    let agent_pid = run["pid"].as_u64().unwrap() as u32;
    wait_for("live attach before crash", 10000, || async {
        let (_, body) = rpc(addr1, &token, "run.attach", json!({ "run_id": old_run_id })).await;
        let value = &body["result"];
        let output = value["output"].as_str().unwrap_or("");
        (value["live"] == Value::Bool(true) && output.contains("FAKE-AGENT-READY"))
            .then_some(())
    })
    .await;

    // Hard-kill only the engine process (not the agent tree).
    let _ = engine1.child.kill().await;
    let _ = engine1.child.wait().await;
    let agent_survived = pid_alive(agent_pid);

    // Restart the engine against the same repo/home/token file.
    let engine2 = spawn_engine(&temp, repo.path(), &token_file, &[]).await;
    let addr2 = engine2.addr;
    open_repo(addr2, &token, &repo).await;

    let runs = rpc_ok(addr2, &token, "run.list", json!({})).await;
    let listed: Vec<Value> = runs
        .as_array()
        .unwrap()
        .iter()
        .filter(|run| run["conversation_id"] == conversation_id)
        .cloned()
        .collect();
    assert_eq!(listed.len(), 1, "{runs}");
    assert_eq!(listed[0]["state"], "failed", "orphaned run must not stay live: {listed:?}");

    let events = rpc_ok(
        addr2,
        &token,
        "events.subscribe",
        json!({ "since_seq": 0, "limit": 1000 }),
    )
    .await;
    let array = events.as_array().unwrap();
    let orphan_state = array
        .iter()
        .find(|event| {
            event["type"] == "run.state_changed"
                && event["payload"]["run_id"] == old_run_id
                && event["payload"]["state"] == "failed"
        })
        .unwrap_or_else(|| panic!("orphaned run.state_changed missing: {events}"));
    let reason = orphan_state["payload"]["reason"].as_str().unwrap_or("");
    assert!(reason.starts_with("orphaned:"), "unexpected reason: {reason}");
    if agent_survived {
        assert!(
            reason.contains("still running") && reason.contains(&format!("pid {agent_pid}")),
            "surviving agent should be reported, not killed: {reason}"
        );
        assert!(pid_alive(agent_pid), "engine restart must not kill the old agent");
    } else {
        assert_eq!(reason, "orphaned: engine restarted");
    }
    let orphan_exit = array
        .iter()
        .find(|event| event["type"] == "run.exited" && event["payload"]["run_id"] == old_run_id)
        .unwrap_or_else(|| panic!("orphaned run.exited missing: {events}"));
    assert!(orphan_exit["payload"]["exit_code"].is_null(), "{orphan_exit}");
    assert_eq!(orphan_exit["payload"]["signal"], "orphaned");
    assert_eq!(orphan_exit["payload"]["duration_ms"], 0);
    let idle_events = array
        .iter()
        .filter(|event| {
            event["type"] == "conversation.state_changed"
                && event["payload"]["conversation_id"] == conversation_id
                && event["payload"]["state"] == "idle"
        })
        .count();
    assert_eq!(idle_events, 1, "conversation should be idled exactly once");

    let conversations = rpc_ok(addr2, &token, "conversation.list", json!({})).await;
    let conv = conversations
        .as_array()
        .unwrap()
        .iter()
        .find(|conv| conv["id"] == conversation_id)
        .unwrap()
        .clone();
    assert_eq!(conv["state"], "idle", "{conv}");

    // Clean up the surviving old agent (if any) before resuming the conversation.
    if pid_alive(agent_pid) {
        kill_pid(agent_pid, true);
        wait_pid_dead("old agent cleanup", agent_pid, 10000).await;
    }

    // A new run can start on the same conversation.
    let new_run = rpc_ok(
        addr2,
        &token,
        "run.start",
        json!({ "conversation_id": conversation_id }),
    )
    .await;
    let new_run_id = new_run["id"].as_str().unwrap().to_string();
    assert_ne!(new_run_id, old_run_id);
    assert_eq!(new_run["state"], "running");
    let stopped = rpc_ok(addr2, &token, "run.stop", json!({ "run_id": new_run_id })).await;
    assert_eq!(stopped["id"], new_run_id);
    assert_eq!(stopped["state"], "completed");

    engine2.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn run_stop_kills_whole_process_tree() {
    let repo = TestRepo::with_initial_commit();
    let temp = TempDir::new();
    let token_file = temp.join("engine.token");
    let child_pid_file = temp.join("child.pid");
    let engine = spawn_engine(
        &temp,
        repo.path(),
        &token_file,
        &[
            ("FAKE_AGENT_MODE", "spawn-child".to_string()),
            (
                "FAKE_AGENT_CHILD_PID_FILE",
                child_pid_file.to_string_lossy().into_owned(),
            ),
        ],
    )
    .await;
    let addr = engine.addr;
    let token = engine.token.clone();
    open_repo(addr, &token, &repo).await;

    let conversation = rpc_ok(addr, &token, "conversation.create", json!({})).await;
    let conversation_id = conversation["id"].as_str().unwrap().to_string();
    let run = rpc_ok(
        addr,
        &token,
        "run.start",
        json!({ "conversation_id": conversation_id }),
    )
    .await;
    let run_id = run["id"].as_str().unwrap().to_string();
    let root_pid = run["pid"].as_u64().unwrap() as u32;

    let child_pid = wait_for("child pid file", 10000, || async {
        let Ok(text) = std::fs::read_to_string(&child_pid_file) else {
            return None;
        };
        text.trim().parse::<u32>().ok()
    })
    .await;
    assert!(pid_alive(root_pid), "root agent should be alive");
    assert!(pid_alive(child_pid), "child sleeper should be alive");

    let stopped = rpc_ok(addr, &token, "run.stop", json!({ "run_id": run_id })).await;
    assert_eq!(stopped["state"], "completed");

    wait_pid_dead("agent root pid", root_pid, 10000).await;
    wait_pid_dead("agent child pid", child_pid, 10000).await;

    engine.shutdown().await;
}
