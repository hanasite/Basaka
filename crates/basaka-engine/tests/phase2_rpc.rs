//! Server RPC and hook HTTP endpoint tests (conversation/run/session methods,
//! hook auth, and the basaka-hook shim).

mod common;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::Path;
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use basaka_core::event::{EventEnvelope, EventPayload};
use basaka_engine::start_server;
use common::{http_request, TempDir, TestRepo};
use serde_json::{json, Value};

const FIXTURE_AGENT: &str = env!("CARGO_BIN_EXE_basaka-fixture-agent");
const HOOK_BIN: &str = env!("CARGO_BIN_EXE_basaka-hook");
const PROVIDER_TOKEN: &str = "placeholder-provider-token";
const FIXTURE_SESSION_ID: &str = "e49465a1-2e15-4212-a0de-b621e8ac8158";

const SESSION_START_STARTUP: &str = include_str!("fixtures/hooks/SessionStart-startup.json");
const USER_PROMPT_SUBMIT: &str = include_str!("fixtures/hooks/UserPromptSubmit.json");
const STOP: &str = include_str!("fixtures/hooks/Stop.json");

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    saved: Vec<(&'static str, Option<OsString>)>,
}

impl EnvGuard {
    fn set(pairs: &[(&'static str, String)]) -> Self {
        let mut saved = Vec::new();
        for (key, value) in pairs {
            saved.push((*key, std::env::var_os(key)));
            std::env::set_var(key, value);
        }
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, previous) in self.saved.drain(..) {
            match previous {
                Some(value) => std::env::set_var(key, value),
                None => std::env::remove_var(key),
            }
        }
    }
}

struct Phase2Env {
    _lock: std::sync::MutexGuard<'static, ()>,
    _guard: EnvGuard,
    temp: TempDir,
    env_dir: std::path::PathBuf,
    args_file: std::path::PathBuf,
    home: std::path::PathBuf,
    user_config: std::path::PathBuf,
}

impl Phase2Env {
    fn new() -> Self {
        let lock = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = TempDir::new();
        let home = temp.join("basaka-home");
        let user_config = temp.join("user-claude");
        std::fs::create_dir_all(&user_config).unwrap();
        let env_dir = temp.join("agent-env");
        let args_file = temp.join("agent-args.txt");
        let settings_path = temp.join("user-settings.json");
        let settings = json!({
            "env": {
                "ANTHROPIC_AUTH_TOKEN": PROVIDER_TOKEN,
                "ANTHROPIC_BASE_URL": "http://127.0.0.1:15721",
                "ANTHROPIC_DEFAULT_SONNET_MODEL": "deepseek-flash"
            }
        });
        std::fs::write(
            &settings_path,
            serde_json::to_vec_pretty(&settings).unwrap(),
        )
        .unwrap();
        let guard = EnvGuard::set(&[
            ("BASAKA_CLAUDE_BIN", FIXTURE_AGENT.to_string()),
            (
                "BASAKA_USER_CLAUDE_SETTINGS",
                settings_path.to_string_lossy().into_owned(),
            ),
            (
                "CLAUDE_CONFIG_DIR",
                user_config.to_string_lossy().into_owned(),
            ),
            ("BASAKA_HOOK_BIN", HOOK_BIN.to_string()),
            ("BASAKA_HOME", home.to_string_lossy().into_owned()),
            ("FAKE_AGENT_MODE", "interactive".to_string()),
            ("FAKE_AGENT_ENV_DIR", env_dir.to_string_lossy().into_owned()),
            (
                "FAKE_AGENT_ARGS_FILE",
                args_file.to_string_lossy().into_owned(),
            ),
        ]);
        Self {
            _lock: lock,
            _guard: guard,
            temp,
            env_dir,
            args_file,
            home,
            user_config,
        }
    }
}

fn read_env_map(path: &Path) -> Option<BTreeMap<String, String>> {
    let text = std::fs::read_to_string(path).ok()?;
    if !text.contains("BASAKA_HOOK_TOKEN") {
        return None;
    }
    let mut map = BTreeMap::new();
    for line in text.lines() {
        if let Some((key, value)) = line.split_once('=') {
            map.insert(key.to_string(), value.to_string());
        }
    }
    Some(map)
}

async fn wait_env(env_dir: &Path) -> BTreeMap<String, String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(map) = read_env_map(&env_dir.join("env.txt")) {
            return map;
        }
        if std::time::Instant::now() >= deadline {
            panic!("timed out waiting for fake agent env dump");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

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

fn result_ok(body: &Value) -> &Value {
    assert_eq!(body["ok"], Value::Bool(true), "rpc body: {body}");
    &body["result"]
}

async fn post_hook(addr: std::net::SocketAddr, token: Option<&str>, body: &str) -> (u16, Value) {
    let auth = token.map(|token| format!("Bearer {token}"));
    let mut headers: Vec<(&str, &str)> = Vec::new();
    if let Some(auth) = auth.as_deref() {
        headers.push(("Authorization", auth));
    }
    let response = http_request(addr, "POST", "/hook", &headers, Some(body)).await;
    let parsed = serde_json::from_str(&response.body).unwrap_or(Value::Null);
    (response.status, parsed)
}

#[tokio::test(flavor = "current_thread")]
async fn rpc_conversation_run_session_shapes_and_resume() {
    let env = Phase2Env::new();
    let repo = TestRepo::with_initial_commit();
    let token = "phase2-rpc-token";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();

    let (status, body) = rpc(
        addr,
        token,
        "repo.open",
        json!({ "path": repo.path().to_string_lossy() }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    result_ok(&body);

    // conversation.create defaults: top / claude.
    let (status, body) = rpc(addr, token, "conversation.create", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let conversation = result_ok(&body);
    let conversation_id = conversation["id"].as_str().unwrap().to_string();
    assert!(conversation_id.starts_with("conv_"));
    assert_eq!(conversation["kind"], "top");
    assert_eq!(conversation["provider_id"], "claude");
    assert_eq!(conversation["provider_session_id"], Value::Null);
    assert_eq!(conversation["state"], "active");
    assert!(conversation["title"].is_string());
    assert!(conversation["created_at"].is_string());
    assert!(conversation["last_active_at"].is_string());

    // Unknown provider/profile are business errors.
    let (status, body) = rpc(
        addr,
        token,
        "conversation.create",
        json!({ "provider": "not-a-provider" }),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body["ok"], Value::Bool(false));

    let (status, body) = rpc(addr, token, "conversation.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let conversations = result_ok(&body).as_array().unwrap();
    assert_eq!(conversations.len(), 1);
    assert_eq!(conversations[0]["id"], conversation_id);

    let (status, body) = rpc(addr, token, "session.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    assert!(result_ok(&body).as_array().unwrap().is_empty());

    let (status, body) = rpc(
        addr,
        token,
        "run.start",
        json!({ "conversation_id": "conv_missing" }),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["error"]["code"], "INVALID_PARAMS");

    // run.start returns a Run object.
    let (status, body) = rpc(
        addr,
        token,
        "run.start",
        json!({ "conversation_id": conversation_id }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let run = result_ok(&body);
    let run_id = run["id"].as_str().unwrap().to_string();
    assert!(run_id.starts_with("run_"));
    assert_eq!(run["conversation_id"], conversation_id);
    assert_eq!(run["state"], "running");
    assert_eq!(run["observation"], "full_hook");
    assert!(run["pid"].as_u64().unwrap() > 0);
    assert!(run["started_at"].is_string());
    assert_eq!(run["ended_at"], Value::Null);
    assert_eq!(run["exit_code"], Value::Null);
    assert!(!run["worktree_id"].as_str().unwrap().is_empty());

    let (status, body) = rpc(
        addr,
        token,
        "run.list",
        json!({ "conversation_id": conversation_id }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(result_ok(&body).as_array().unwrap().len(), 1);

    // Isolation config dir under temp BASAKA_HOME.
    let config_dir = env
        .home
        .join("conversations")
        .join(&conversation_id)
        .join("claude");
    let agent_env = wait_env(&env.env_dir).await;
    assert_eq!(
        agent_env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
        Some(config_dir.to_string_lossy().as_ref())
    );
    assert_eq!(
        agent_env.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str),
        Some(PROVIDER_TOKEN)
    );
    assert!(config_dir.starts_with(env.temp.path()));
    assert!(config_dir.join("settings.json").is_file());
    assert!(config_dir.join("basaka-hooks.json").is_file());
    let hook_token = agent_env.get("BASAKA_HOOK_TOKEN").unwrap().clone();

    // attach replays recent output.
    let attach_result = {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let (status, body) = rpc(addr, token, "run.attach", json!({ "run_id": run_id })).await;
            assert_eq!(status, 200, "{body}");
            let result = result_ok(&body).clone();
            if result["output"]
                .as_str()
                .unwrap_or("")
                .contains("FAKE-AGENT-READY")
            {
                break result;
            }
            if std::time::Instant::now() >= deadline {
                panic!("timed out waiting for attach output; last: {result:?}");
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    };
    assert_eq!(attach_result["run_id"], run_id);
    assert_eq!(attach_result["live"], true);
    assert_eq!(attach_result["state"], "running");
    assert_eq!(attach_result["observation"], "full_hook");
    assert_eq!(attach_result["cols"], 80);
    assert_eq!(attach_result["rows"], 24);
    assert_eq!(attach_result["truncated"], false);
    assert!(attach_result["pid"].as_u64().unwrap() > 0);

    // run.input validation and echo round-trip.
    let (status, body) = rpc(addr, token, "run.input", json!({ "run_id": run_id })).await;
    assert_eq!(status, 400);
    assert_eq!(body["error"]["code"], "INVALID_PARAMS");

    let (status, body) = rpc(
        addr,
        token,
        "run.input",
        json!({ "run_id": run_id, "text": "ping", "submit": true }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let input_result = result_ok(&body);
    assert_eq!(input_result["run_id"], run_id);
    assert_eq!(input_result["written"], 5);

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let (status, body) = rpc(addr, token, "run.attach", json!({ "run_id": run_id })).await;
        assert_eq!(status, 200, "{body}");
        let output = result_ok(&body)["output"]
            .as_str()
            .unwrap_or("")
            .to_string();
        if output.contains("PONG") {
            break;
        }
        if std::time::Instant::now() >= deadline {
            panic!("timed out waiting for PONG; output: {output}");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // run.resize updates size and is reflected in attach.
    let (status, body) = rpc(
        addr,
        token,
        "run.resize",
        json!({ "run_id": run_id, "cols": 100, "rows": 40 }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(result_ok(&body)["cols"], 100);
    assert_eq!(result_ok(&body)["rows"], 40);
    let (status, body) = rpc(
        addr,
        token,
        "run.resize",
        json!({ "run_id": run_id, "cols": 0, "rows": 40 }),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["error"]["code"], "INVALID_PARAMS");
    let (status, body) = rpc(addr, token, "run.attach", json!({ "run_id": run_id })).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(result_ok(&body)["cols"], 100);
    assert_eq!(result_ok(&body)["rows"], 40);

    // Unknown run id on attach.
    let (status, body) = rpc(
        addr,
        token,
        "run.attach",
        json!({ "run_id": "run_missing" }),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["error"]["code"], "INVALID_PARAMS");

    // Valid hook ingest binds the session; RPC views reflect it.
    let (status, body) = post_hook(addr, Some(&hook_token), SESSION_START_STARTUP).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], Value::Bool(true));
    assert_eq!(body["result"]["run_id"], run_id);
    assert_eq!(body["result"]["accepted_signals"], 1);

    let (status, body) = rpc(addr, token, "session.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let sessions = result_ok(&body).as_array().unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0]["provider_session_id"], FIXTURE_SESSION_ID);
    assert_eq!(sessions[0]["conversation_id"], conversation_id);
    assert_eq!(sessions[0]["provider_id"], "claude");
    assert_eq!(sessions[0]["resumable"], true);

    let (status, body) = rpc(
        addr,
        token,
        "conversation.list",
        json!({ "repo_id": "r_other" }),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["error"]["code"], "INVALID_PARAMS");
    let (status, body) = rpc(addr, token, "conversation.list", json!({})).await;
    assert_eq!(status, 200);
    assert_eq!(
        result_ok(&body)[0]["provider_session_id"],
        FIXTURE_SESSION_ID
    );

    let (status, body) = rpc(addr, token, "run.attach", json!({ "run_id": run_id })).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(result_ok(&body)["state"], "waiting_for_input");

    let (status, _body) = post_hook(addr, Some(&hook_token), STOP).await;
    assert_eq!(status, 200);
    let (status, body) = rpc(addr, token, "run.attach", json!({ "run_id": run_id })).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(result_ok(&body)["state"], "needs_review");

    // Stop ends the run, sets Idle, and keeps the run readable.
    let (status, body) = rpc(addr, token, "run.stop", json!({ "run_id": run_id })).await;
    assert_eq!(status, 200, "{body}");
    let stopped = result_ok(&body);
    assert_eq!(stopped["id"], run_id);
    assert_eq!(stopped["state"], "completed");
    assert!(stopped["ended_at"].is_string());
    let (status, body) = rpc(addr, token, "run.attach", json!({ "run_id": run_id })).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(result_ok(&body)["live"], false);
    let (status, body) = rpc(addr, token, "conversation.list", json!({})).await;
    assert_eq!(status, 200);
    assert_eq!(result_ok(&body)[0]["state"], "idle");

    // Resume: new run reuses the stored session id and emits session.resumed.
    let (status, body) = rpc(
        addr,
        token,
        "run.start",
        json!({ "conversation_id": conversation_id }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let resumed = result_ok(&body);
    let resumed_id = resumed["id"].as_str().unwrap().to_string();
    assert_ne!(resumed_id, run_id);
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(text) = std::fs::read_to_string(&env.args_file) {
            if text.contains("--resume") {
                assert!(text.contains(FIXTURE_SESSION_ID));
                assert!(!text.contains("--session-id"));
                break;
            }
        }
        if std::time::Instant::now() >= deadline {
            panic!("timed out waiting for resume args");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let (status, body) = rpc(
        addr,
        token,
        "events.subscribe",
        json!({ "since_seq": 0, "limit": 1000 }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let events: Vec<EventEnvelope> = serde_json::from_value(result_ok(&body).clone()).unwrap();
    assert!(events.windows(2).all(|pair| pair[0].seq < pair[1].seq));
    assert!(events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionResumed(payload)
            if payload.conversation_id == conversation_id
                && payload.provider_session_id == FIXTURE_SESSION_ID
                && payload.run_id == resumed_id
    )));
    assert!(events
        .iter()
        .any(|event| matches!(event.payload, EventPayload::ConversationCreated(_))));
    // No secret tokens in the event log.
    let serialized = serde_json::to_string(&events).unwrap();
    assert!(!serialized.contains(PROVIDER_TOKEN));
    assert!(!serialized.contains(&hook_token));

    let (status, body) = rpc(addr, token, "run.stop", json!({ "run_id": resumed_id })).await;
    assert_eq!(status, 200, "{body}");

    // Archive is idempotent and blocks new runs.
    let (status, body) = rpc(
        addr,
        token,
        "conversation.archive",
        json!({ "conversation_id": conversation_id }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(result_ok(&body)["state"], "archived");
    let (status, body) = rpc(
        addr,
        token,
        "conversation.archive",
        json!({ "conversation_id": conversation_id }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(result_ok(&body)["state"], "archived");
    let (status, body) = rpc(
        addr,
        token,
        "run.start",
        json!({ "conversation_id": conversation_id }),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body["ok"], Value::Bool(false));

    server.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn hook_http_auth_errors_and_basaka_hook_shim() {
    let env = Phase2Env::new();
    assert!(env.temp.path().is_dir());
    let repo = TestRepo::with_initial_commit();
    let token = "phase2-hook-token";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();

    let (status, body) = rpc(
        addr,
        token,
        "repo.open",
        json!({ "path": repo.path().to_string_lossy() }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    result_ok(&body);

    let (status, body) = rpc(addr, token, "conversation.create", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let conversation_id = result_ok(&body)["id"].as_str().unwrap().to_string();
    let (status, body) = rpc(
        addr,
        token,
        "run.start",
        json!({ "conversation_id": conversation_id }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let run_id = result_ok(&body)["id"].as_str().unwrap().to_string();
    let agent_env = wait_env(&env.env_dir).await;
    let hook_token = agent_env.get("BASAKA_HOOK_TOKEN").unwrap().clone();
    let hook_url = agent_env.get("BASAKA_HOOK_URL").unwrap().clone();
    assert_eq!(hook_url, format!("http://127.0.0.1:{}/hook", addr.port()));

    // Missing / wrong bearer token.
    let (status, body) = post_hook(addr, None, SESSION_START_STARTUP).await;
    assert_eq!(status, 401);
    assert_eq!(body["error"]["code"], "UNAUTHORIZED");
    let (status, _body) = post_hook(addr, Some("wrong-token"), SESSION_START_STARTUP).await;
    assert_eq!(status, 401);

    // Wrong host is rejected.
    let response = http_request(
        addr,
        "POST",
        "/hook",
        &[
            ("Authorization", &format!("Bearer {hook_token}")),
            ("Host", "evil.example"),
        ],
        Some(SESSION_START_STARTUP),
    )
    .await;
    assert_eq!(response.status, 403);

    // Valid token, bad payloads.
    let (status, body) = post_hook(addr, Some(&hook_token), "{not json").await;
    assert_eq!(status, 400);
    assert_eq!(body["error"]["code"], "INVALID_HOOK");
    let (status, body) = post_hook(
        addr,
        Some(&hook_token),
        r#"{"session_id":"s","hook_event_name":"Notification"}"#,
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["error"]["code"], "INVALID_HOOK");

    // Valid fixture.
    let (status, body) = post_hook(addr, Some(&hook_token), SESSION_START_STARTUP).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["result"]["run_id"], run_id);
    assert_eq!(body["result"]["accepted_signals"], 1);

    // basaka-hook shim forwards stdin with Authorization: Bearer token.
    async fn run_shim(
        hook_url: &str,
        token_value: &str,
        body: &'static str,
    ) -> std::process::Output {
        use tokio::io::AsyncWriteExt;
        let mut child = tokio::process::Command::new(HOOK_BIN)
            .arg("hook-forward")
            .env("BASAKA_HOOK_URL", hook_url)
            .env("BASAKA_HOOK_TOKEN", token_value)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn basaka-hook");
        child
            .stdin
            .as_mut()
            .expect("shim stdin")
            .write_all(body.as_bytes())
            .await
            .unwrap();
        drop(child.stdin.take());
        child.wait_with_output().await.expect("wait basaka-hook")
    }

    let ok_output = run_shim(&hook_url, &hook_token, USER_PROMPT_SUBMIT).await;
    assert!(
        ok_output.status.success(),
        "shim failed: {}",
        String::from_utf8_lossy(&ok_output.stderr)
    );
    let ok_stderr = String::from_utf8_lossy(&ok_output.stderr);
    assert!(!ok_stderr.contains(&hook_token));

    let bad_output = run_shim(&hook_url, "bad-token", USER_PROMPT_SUBMIT).await;
    assert!(!bad_output.status.success());
    let bad_stderr = String::from_utf8_lossy(&bad_output.stderr);
    assert!(!bad_stderr.contains("bad-token"));

    // Shim round-trip moved the run to Running.
    let (status, body) = rpc(addr, token, "run.attach", json!({ "run_id": run_id })).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(result_ok(&body)["state"], "running");

    let (status, body) = rpc(addr, token, "run.stop", json!({ "run_id": run_id })).await;
    assert_eq!(status, 200, "{body}");
    server.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn rpc_memory_and_import_endpoints() {
    let env = Phase2Env::new();
    let repo = TestRepo::with_initial_commit();
    let token = "phase2-memory-rpc-token";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();

    let (status, body) = rpc(
        addr,
        token,
        "repo.open",
        json!({ "path": repo.path().to_string_lossy() }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    result_ok(&body);

    let (status, body) = rpc(addr, token, "conversation.create", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let conversation_id = result_ok(&body)["id"].as_str().unwrap().to_string();

    // Import plan/apply from a temp user source dir.
    let source = env.temp.join("import-source");
    std::fs::create_dir_all(source.join("skills/demo")).unwrap();
    std::fs::write(source.join("CLAUDE.md"), "imported rules\n").unwrap();
    std::fs::write(source.join("skills/demo/SKILL.md"), "skill\n").unwrap();
    let settings = json!({
        "env": {"ANTHROPIC_AUTH_TOKEN": "import-secret-token"},
        "hooks": {"Stop": [{"hooks": [{"type": "command", "command": "user-hook"}]}]},
        "theme": "dark"
    });
    std::fs::write(
        source.join("settings.json"),
        serde_json::to_vec_pretty(&settings).unwrap(),
    )
    .unwrap();

    let (status, body) = rpc(
        addr,
        token,
        "import.plan",
        json!({
            "conversation_id": conversation_id,
            "source_dir": source.to_string_lossy()
        }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let plan = result_ok(&body);
    assert_eq!(plan["items"].as_array().unwrap().len(), 3);
    assert_eq!(plan["settings_keys"], json!(["theme"]));
    assert_eq!(plan["skipped_settings_keys"], json!(["env", "hooks"]));
    let plan_text = plan.to_string();
    assert!(!plan_text.contains("import-secret-token"));
    assert!(!plan_text.contains("user-hook"));
    let config_dir = env
        .home
        .join("conversations")
        .join(&conversation_id)
        .join("claude");
    assert!(!config_dir.join("CLAUDE.md").exists());

    let (status, body) = rpc(
        addr,
        token,
        "import.apply",
        json!({
            "conversation_id": conversation_id,
            "source_dir": source.to_string_lossy(),
            "include_hooks": false
        }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let report = result_ok(&body);
    assert_eq!(report["applied"].as_array().unwrap().len(), 3);
    assert!(!body.to_string().contains("import-secret-token"));
    assert_eq!(
        std::fs::read_to_string(config_dir.join("CLAUDE.md")).unwrap(),
        "imported rules\n"
    );
    let dest_settings = std::fs::read_to_string(config_dir.join("settings.json")).unwrap();
    assert!(!dest_settings.contains("import-secret-token"));
    assert!(!dest_settings.contains("user-hook"));
    assert!(dest_settings.contains("\"theme\": \"dark\""));

    // memory.list_changes: baseline captured at conversation start; a new
    // memory file shows up as added.
    let slug = basaka_agent::cwd_slug(&repo.path().to_string_lossy());
    let memory_dir = config_dir.join("projects").join(&slug).join("memory");
    std::fs::create_dir_all(&memory_dir).unwrap();
    std::fs::write(memory_dir.join("note.md"), "rpc memory body").unwrap();

    let (status, body) = rpc(
        addr,
        token,
        "memory.list_changes",
        json!({ "conversation_id": conversation_id }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let changes = result_ok(&body);
    assert_eq!(changes["isolation"], "isolated");
    assert_eq!(changes["slug"], slug);
    assert_eq!(changes["changed"].as_array().unwrap().len(), 1);
    assert_eq!(changes["changed"][0]["path"], "note.md");
    assert_eq!(changes["changed"][0]["kind"], "added");
    assert!(!changes.to_string().contains("rpc memory body"));

    // Dry-run apply writes nothing; explicit apply copies to temp user dir.
    let user_memory = env
        .user_config
        .join("projects")
        .join(&slug)
        .join("memory")
        .join("note.md");
    let (status, body) = rpc(
        addr,
        token,
        "memory.apply_to_user",
        json!({ "conversation_id": conversation_id, "paths": ["note.md"] }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let dry = result_ok(&body);
    assert_eq!(dry["dry_run"], true);
    assert_eq!(dry["applied"], false);
    assert_eq!(dry["files"].as_array().unwrap().len(), 1);
    assert_eq!(dry["remaining"].as_array().unwrap().len(), 1);
    assert!(!user_memory.exists());

    let (status, body) = rpc(
        addr,
        token,
        "memory.apply_to_user",
        json!({ "conversation_id": conversation_id, "paths": ["note.md"], "apply": true }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let applied = result_ok(&body);
    assert_eq!(applied["dry_run"], false);
    assert_eq!(applied["applied"], true);
    assert!(applied["remaining"].as_array().unwrap().is_empty());
    assert_eq!(
        std::fs::read_to_string(&user_memory).unwrap(),
        "rpc memory body"
    );

    let (status, body) = rpc(
        addr,
        token,
        "memory.list_changes",
        json!({ "conversation_id": conversation_id }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(result_ok(&body)["changed"].as_array().unwrap().is_empty());

    // Applying the same path again is a business error.
    let (status, body) = rpc(
        addr,
        token,
        "memory.apply_to_user",
        json!({ "conversation_id": conversation_id, "paths": ["note.md"], "apply": true }),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(body["ok"], Value::Bool(false));

    // Validation errors.
    let (status, body) = rpc(
        addr,
        token,
        "memory.apply_to_user",
        json!({ "conversation_id": conversation_id, "paths": [] }),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["error"]["code"], "INVALID_PARAMS");
    let (status, body) = rpc(
        addr,
        token,
        "memory.list_changes",
        json!({ "conversation_id": "conv_missing" }),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["error"]["code"], "INVALID_PARAMS");

    server.shutdown().await;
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

#[tokio::test(flavor = "current_thread")]
async fn repo_open_stops_live_runs_of_previous_repo() {
    let env = Phase2Env::new();
    std::env::set_var("FAKE_AGENT_MODE", "sleep");
    let repo1 = TestRepo::with_initial_commit();
    let repo2 = TestRepo::with_initial_commit();
    let token = "phase2-repo-switch-token";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();

    let (status, body) = rpc(
        addr,
        token,
        "repo.open",
        json!({ "path": repo1.path().to_string_lossy() }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let first_repo_id = result_ok(&body)["repo_id"].as_str().unwrap().to_string();

    let (status, body) = rpc(addr, token, "conversation.create", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let conversation_id = result_ok(&body)["id"].as_str().unwrap().to_string();
    let (status, body) = rpc(
        addr,
        token,
        "run.start",
        json!({ "conversation_id": conversation_id }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let run = result_ok(&body);
    assert_eq!(run["state"], "running");
    let pid = run["pid"].as_u64().unwrap() as u32;
    let agent_env = wait_env(&env.env_dir).await;
    let hook_token = agent_env.get("BASAKA_HOOK_TOKEN").unwrap().clone();
    assert!(pid_alive(pid), "old agent should be running before switch");

    let (status, body) = rpc(
        addr,
        token,
        "repo.open",
        json!({ "path": repo2.path().to_string_lossy() }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let second_repo_id = result_ok(&body)["repo_id"].as_str().unwrap().to_string();
    assert_ne!(first_repo_id, second_repo_id);

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while pid_alive(pid) {
        if std::time::Instant::now() >= deadline {
            panic!("old repo run pid {pid} survived repo.open switch");
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let (status, _body) = post_hook(addr, Some(&hook_token), SESSION_START_STARTUP).await;
    assert_eq!(status, 401);

    let (status, body) = rpc(addr, token, "conversation.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    assert!(result_ok(&body).as_array().unwrap().is_empty());
    server.shutdown().await;
}
