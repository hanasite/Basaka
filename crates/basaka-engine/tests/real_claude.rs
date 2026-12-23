//! Real Claude Code smoke test. Ignored by default; consumes quota.
//!
//! Run on demand with:
//! `cargo test -p basaka-engine --test real_claude -- --ignored --nocapture`

mod common;

use std::time::Duration;

use basaka_engine::start_server;
use common::{http_request, TempDir, TestRepo};
use serde_json::{json, Value};

const HOOK_BIN: &str = env!("CARGO_BIN_EXE_basaka-hook");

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

#[tokio::test]
#[ignore = "real_claude"]
async fn real_claude_smoke() {
    let temp = TempDir::new();
    let home = temp.join("real-claude-home");
    std::env::set_var("BASAKA_HOME", &home);
    std::env::set_var("BASAKA_HOOK_BIN", HOOK_BIN);
    std::env::remove_var("BASAKA_CLAUDE_BIN");
    std::env::remove_var("BASAKA_USER_CLAUDE_SETTINGS");

    let repo = TestRepo::with_initial_commit();
    let token = "real-claude-smoke-token";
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
    assert_eq!(body["ok"], Value::Bool(true), "{body}");

    let (status, body) = rpc(addr, token, "conversation.create", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let conversation_id = body["result"]["id"].as_str().unwrap().to_string();

    let (status, body) = rpc(
        addr,
        token,
        "run.start",
        json!({ "conversation_id": conversation_id }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], Value::Bool(true), "{body}");
    let run_id = body["result"]["id"].as_str().unwrap().to_string();

    // Wait for the SessionStart hook to bind the provider session / drive the
    // run to WaitingForInput.
    let deadline = std::time::Instant::now() + Duration::from_secs(90);
    loop {
        let (status, body) = rpc(addr, token, "conversation.list", json!({})).await;
        assert_eq!(status, 200);
        let bound = body["result"][0]["provider_session_id"].is_string();
        let (status, attach_body) =
            rpc(addr, token, "run.attach", json!({ "run_id": run_id })).await;
        assert_eq!(status, 200);
        let state = attach_body["result"]["state"].as_str().unwrap_or("");
        if bound && state == "waiting_for_input" {
            break;
        }
        if std::time::Instant::now() >= deadline {
            panic!(
                "real claude smoke timed out: bound={bound} state={state} output={}",
                attach_body["result"]["output"].as_str().unwrap_or("")
            );
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }

    let (status, body) = rpc(
        addr,
        token,
        "events.subscribe",
        json!({ "since_seq": 0, "limit": 1000 }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let events = body["result"].as_array().unwrap();
    assert!(events.iter().any(|event| event["type"] == "session.bound"));

    let (status, body) = rpc(addr, token, "run.stop", json!({ "run_id": run_id })).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], Value::Bool(true), "{body}");
    assert_eq!(body["result"]["state"], "completed");

    let (status, body) = rpc(addr, token, "conversation.list", json!({})).await;
    assert_eq!(status, 200);
    assert_eq!(body["result"][0]["state"], "idle");

    server.shutdown().await;
    let _ = std::fs::remove_dir_all(&home);
}
