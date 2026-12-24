//! Phase 5 Task S2: release-gate security tests. Every endpoint rejects
//! missing/wrong tokens (401) and foreign Origin/Host (403); token rotation is
//! a file rewrite + restart; engine token values never reach events or logs.

mod common;

use std::net::SocketAddr;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use basaka_engine::{load_or_create_token, start_server};
use common::{http_request, TempDir, TestRepo};
use futures_util::StreamExt;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::connect_async;

struct SpawnedEngine {
    child: tokio::process::Child,
    addr: SocketAddr,
    token: String,
}

impl SpawnedEngine {
    async fn shutdown(mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }
}

async fn spawn_engine(repo: &Path, temp: &TempDir) -> SpawnedEngine {
    let token_file = temp.join("engine.token");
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
        .env("ANTHROPIC_AUTH_TOKEN", "provider-secret-value")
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
    loop {
        if let Ok(text) = std::fs::read_to_string(&token_file) {
            let token = text.trim().to_string();
            if !token.is_empty() {
                return SpawnedEngine { child, addr, token };
            }
        }
        if std::time::Instant::now() >= deadline {
            panic!("timed out waiting for engine token file");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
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

async fn ws_status(addr: SocketAddr, path_and_query: &str, headers: &[(&str, &str)]) -> u16 {
    let url = format!("ws://127.0.0.1:{}{}", addr.port(), path_and_query);
    let mut request = url.into_client_request().unwrap();
    for (key, value) in headers {
        request.headers_mut().insert(
            key.parse::<tokio_tungstenite::tungstenite::http::HeaderName>()
                .unwrap(),
            value.parse().unwrap(),
        );
    }
    match connect_async(request).await {
        Ok((mut ws, _)) => {
            // Success means the connection was upgraded; read the hello frame.
            let frame = tokio::time::timeout(Duration::from_secs(5), ws.next())
                .await
                .expect("hello timeout")
                .expect("ws closed")
                .expect("ws error");
            let text = frame.into_text().unwrap();
            let hello: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(hello["type"], "hello", "{hello}");
            101
        }
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            response.status().as_u16()
        }
        Err(err) => panic!("unexpected websocket error: {err}"),
    }
}

#[tokio::test(flavor = "current_thread")]
async fn every_endpoint_rejects_bad_auth_origin_host_and_logs_no_secrets() {
    let repo = TestRepo::with_initial_commit();
    let temp = TempDir::new();
    let engine = spawn_engine(repo.path(), &temp).await;
    let addr = engine.addr;
    let token = engine.token.clone();

    // Repo opens with the valid token.
    let (status, body) = rpc(addr, &token, "repo.open", json!({ "path": repo.path().to_string_lossy() })).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], Value::Bool(true));

    // --- /rpc ---
    let rpc_body = json!({ "method": "refs.list", "params": {} }).to_string();
    let missing = http_request(addr, "POST", "/rpc", &[], Some(&rpc_body)).await;
    assert_eq!(missing.status, 401, "{}", missing.body);
    let wrong_auth = "Bearer wrong-token".to_string();
    let wrong = http_request(
        addr,
        "POST",
        "/rpc",
        &[("Authorization", wrong_auth.as_str())],
        Some(&rpc_body),
    )
    .await;
    assert_eq!(wrong.status, 401, "{}", wrong.body);
    let good_auth = format!("Bearer {token}");
    let evil_origin = http_request(
        addr,
        "POST",
        "/rpc",
        &[
            ("Authorization", good_auth.as_str()),
            ("Origin", "https://evil.example"),
        ],
        Some(&rpc_body),
    )
    .await;
    assert_eq!(evil_origin.status, 403, "{}", evil_origin.body);
    let evil_host = http_request(
        addr,
        "POST",
        "/rpc",
        &[("Authorization", good_auth.as_str()), ("Host", "evil.example")],
        Some(&rpc_body),
    )
    .await;
    assert_eq!(evil_host.status, 403, "{}", evil_host.body);
    let (status, body) = rpc(addr, &token, "refs.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["ok"], Value::Bool(true));

    // --- /events ---
    assert_eq!(http_request(addr, "GET", "/events?since_seq=0", &[], None).await.status, 401);
    assert_eq!(
        http_request(
            addr,
            "GET",
            "/events?since_seq=0",
            &[("Authorization", wrong_auth.as_str())],
            None,
        )
        .await
        .status,
        401
    );
    assert_eq!(
        http_request(
            addr,
            "GET",
            "/events?since_seq=0",
            &[("Authorization", good_auth.as_str()), ("Origin", "https://evil.example")],
            None,
        )
        .await
        .status,
        403
    );
    assert_eq!(
        http_request(
            addr,
            "GET",
            "/events?since_seq=0",
            &[("Authorization", good_auth.as_str()), ("Host", "evil.example")],
            None,
        )
        .await
        .status,
        403
    );
    let ok_events = http_request(
        addr,
        "GET",
        "/events?since_seq=0",
        &[("Authorization", good_auth.as_str())],
        None,
    )
    .await;
    assert_eq!(ok_events.status, 200, "{}", ok_events.body);

    // --- /hook (per-run token auth; wrong/missing token is 401) ---
    let hook_body = r#"{"session_id":"s","hook_event_name":"Stop"}"#;
    assert_eq!(http_request(addr, "POST", "/hook", &[], Some(hook_body)).await.status, 401);
    assert_eq!(
        http_request(
            addr,
            "POST",
            "/hook",
            &[("Authorization", wrong_auth.as_str())],
            Some(hook_body),
        )
        .await
        .status,
        401
    );
    assert_eq!(
        http_request(
            addr,
            "POST",
            "/hook",
            &[("Authorization", good_auth.as_str()), ("Origin", "https://evil.example")],
            Some(hook_body),
        )
        .await
        .status,
        403
    );
    assert_eq!(
        http_request(
            addr,
            "POST",
            "/hook",
            &[("Authorization", good_auth.as_str()), ("Host", "evil.example")],
            Some(hook_body),
        )
        .await
        .status,
        403
    );
    // The engine token is not a valid per-run hook token either.
    assert_eq!(
        http_request(
            addr,
            "POST",
            "/hook",
            &[("Authorization", good_auth.as_str())],
            Some(hook_body),
        )
        .await
        .status,
        401
    );

    // --- /ws (auth enforced before upgrade) ---
    assert_eq!(ws_status(addr, "/ws", &[]).await, 401);
    assert_eq!(ws_status(addr, "/ws?token=wrong-token", &[]).await, 401);
    assert_eq!(
        ws_status(addr, &format!("/ws?token={token}"), &[("Origin", "https://evil.example")]).await,
        403
    );
    assert_eq!(
        ws_status(addr, &format!("/ws?token={token}"), &[("Host", "evil.example")]).await,
        403
    );
    assert_eq!(ws_status(addr, &format!("/ws?token={token}"), &[]).await, 101);
    assert_eq!(ws_status(addr, "/ws", &[("Authorization", good_auth.as_str())]).await, 101);

    // Trigger a logged RPC error (method + code only, never params/token).
    let (status, body) = rpc(addr, &token, "does.not.exist", json!({ "secret": token })).await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"]["code"], "UNKNOWN_METHOD");

    // Events never contain the engine token.
    let (status, body) = rpc(
        addr,
        &token,
        "events.subscribe",
        json!({ "since_seq": 0, "limit": 1000 }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(!body.to_string().contains(&token), "engine token leaked into events");

    // Log file: has the expected lifecycle/error lines but no secrets.
    let log_path = temp.join("logs").join("engine.log");
    let log = std::fs::read_to_string(&log_path).expect("engine.log written");
    assert!(log.contains("listening on 127.0.0.1:"), "{log}");
    assert!(log.contains("method=does.not.exist code=UNKNOWN_METHOD"), "{log}");
    assert!(log.contains("rejected: missing or invalid token"), "{log}");
    assert!(!log.contains(&token), "engine token leaked into engine.log");
    assert!(!log.contains("wrong-token"), "rejected token value logged");
    assert!(!log.contains("provider-secret-value"), "env secret leaked into engine.log");

    engine.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn token_rotation_is_file_rewrite_plus_restart() {
    let temp = TempDir::new();
    let token_file = temp.join("engine.token");
    std::fs::write(&token_file, "token-aaa\n").unwrap();
    let token_a = load_or_create_token(&token_file).unwrap();
    assert_eq!(token_a, "token-aaa");

    let server_a = start_server(None, 0, token_a.clone()).await.unwrap();
    let addr_a = server_a.addr();
    // With a valid token the request passes auth and reaches the handler
    // (which reports NO_REPOSITORY while no repo is open).
    let accepted_a = http_request(
        addr_a,
        "GET",
        "/events?since_seq=0",
        &[("Authorization", "Bearer token-aaa")],
        None,
    )
    .await;
    assert_eq!(accepted_a.status, 400, "{}", accepted_a.body);
    assert!(accepted_a.body.contains("NO_REPOSITORY"), "{}", accepted_a.body);

    // Rotation: overwrite the token file, then restart the engine with the
    // new token. The old token is rejected by the new server.
    std::fs::write(&token_file, "token-bbb\n").unwrap();
    let token_b = load_or_create_token(&token_file).unwrap();
    assert_eq!(token_b, "token-bbb");
    let server_b = start_server(None, 0, token_b).await.unwrap();
    let addr_b = server_b.addr();
    assert_eq!(
        http_request(
            addr_b,
            "GET",
            "/events?since_seq=0",
            &[("Authorization", "Bearer token-aaa")],
            None
        )
        .await
        .status,
        401
    );
    let accepted_b = http_request(
        addr_b,
        "GET",
        "/events?since_seq=0",
        &[("Authorization", "Bearer token-bbb")],
        None,
    )
    .await;
    assert_eq!(accepted_b.status, 400, "{}", accepted_b.body);
    assert!(accepted_b.body.contains("NO_REPOSITORY"), "{}", accepted_b.body);
    let _ = server_a.shutdown().await;
    server_b.shutdown().await;
}

/// Browser-context access from the Tauri webview: the dev server
/// (`http://localhost:5173`) and packaged shell (`http://tauri.localhost`)
/// origins may call `/rpc`, `/events` and `/ws` with the bearer token, and
/// preflight `OPTIONS` requests are answered with CORS headers. Foreign
/// origins stay rejected.
#[tokio::test(flavor = "current_thread")]
async fn cors_preflight_and_loopback_tauri_origins_are_allowed() {
    let repo = TestRepo::with_initial_commit();
    let temp = TempDir::new();
    let engine = spawn_engine(repo.path(), &temp).await;
    let addr = engine.addr;
    let token = engine.token.clone();
    let auth = format!("Bearer {token}");

    // Preflight from the Tauri dev server origin.
    let preflight = http_request(
        addr,
        "OPTIONS",
        "/rpc",
        &[
            ("Origin", "http://localhost:5173"),
            ("Access-Control-Request-Method", "POST"),
            ("Access-Control-Request-Headers", "authorization,content-type"),
        ],
        None,
    )
    .await;
    assert_eq!(preflight.status, 204, "{}", preflight.body);
    let header = |name: &str| {
        preflight
            .headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    assert_eq!(header("access-control-allow-origin"), "http://localhost:5173");
    assert!(header("access-control-allow-methods").contains("POST"));
    assert!(header("access-control-allow-methods").contains("OPTIONS"));
    assert!(header("access-control-allow-headers").contains("authorization"));
    assert!(header("access-control-allow-headers").contains("content-type"));
    assert!(header("vary").contains("Origin"));

    // Real POST from the dev origin succeeds and carries CORS headers.
    let open_body = json!({
        "method": "repo.open",
        "params": { "path": repo.path().to_string_lossy() }
    })
    .to_string();
    let single_origin = [("Origin", "http://localhost:5173"), ("Authorization", auth.as_str())];
    let dev_post = http_request(addr, "POST", "/rpc", &single_origin, Some(&open_body)).await;
    assert_eq!(dev_post.status, 200, "{}", dev_post.body);
    assert!(dev_post.headers.iter().any(|(k, v)| {
        k == "access-control-allow-origin" && v == "http://localhost:5173"
    }));

    // Packaged Tauri origin can call /events (and /ws below).
    let prod_events = http_request(
        addr,
        "GET",
        "/events?since_seq=0",
        &[
            ("Origin", "http://tauri.localhost"),
            ("Authorization", auth.as_str()),
        ],
        None,
    )
    .await;
    assert_eq!(prod_events.status, 200, "{}", prod_events.body);
    assert!(prod_events
        .headers
        .iter()
        .any(|(k, v)| k == "access-control-allow-origin" && v == "http://tauri.localhost"));

    // WebSocket upgrade from both webview origins succeeds.
    assert_eq!(
        ws_status(
            addr,
            &format!("/ws?token={token}"),
            &[("Origin", "http://localhost:5173")],
        )
        .await,
        101
    );
    assert_eq!(
        ws_status(
            addr,
            &format!("/ws?token={token}"),
            &[("Origin", "tauri://localhost")],
        )
        .await,
        101
    );

    // Foreign origins are still rejected on preflight, POST, GET and WS.
    let evil_preflight = http_request(
        addr,
        "OPTIONS",
        "/rpc",
        &[("Origin", "https://evil.example")],
        None,
    )
    .await;
    assert_eq!(evil_preflight.status, 403, "{}", evil_preflight.body);
    assert!(!evil_preflight
        .headers
        .iter()
        .any(|(k, _)| k == "access-control-allow-origin"));
    let evil_post = http_request(
        addr,
        "POST",
        "/rpc",
        &[
            ("Origin", "https://localhost.evil.example"),
            ("Authorization", auth.as_str()),
        ],
        Some(&open_body),
    )
    .await;
    assert_eq!(evil_post.status, 403, "{}", evil_post.body);

    engine.shutdown().await;
}
