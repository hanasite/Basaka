//! Phase 3 WebSocket gateway tests: handshake/auth, event replay + live push,
//! reconnect, protocol errors, and live run output streaming.

mod common;

use std::ffi::OsString;
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine as _;
use basaka_engine::{replay_decision, start_server, ReplayDecision};
use common::{http_request, TempDir, TestRepo};
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};

type Ws = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

const FIXTURE_AGENT: &str = env!("CARGO_BIN_EXE_basaka-fixture-agent");
const HOOK_BIN: &str = env!("CARGO_BIN_EXE_basaka-hook");
const PROVIDER_TOKEN: &str = "placeholder-provider-token";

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

async fn connect_raw(
    addr: std::net::SocketAddr,
    path_and_query: &str,
    headers: &[(&str, &str)],
) -> Result<Ws, tokio_tungstenite::tungstenite::Error> {
    let url = format!("ws://127.0.0.1:{}{}", addr.port(), path_and_query);
    let mut request = url.into_client_request().unwrap();
    for (key, value) in headers {
        request.headers_mut().insert(
            key.parse::<tokio_tungstenite::tungstenite::http::HeaderName>()
                .unwrap(),
            value.parse().unwrap(),
        );
    }
    connect_async(request).await.map(|(ws, _)| ws)
}

async fn connect(addr: std::net::SocketAddr, token: &str) -> Ws {
    connect_raw(
        addr,
        &format!("/ws?token={token}"),
        &[],
    )
    .await
    .expect("websocket connect")
}

async fn expect_http_rejection(
    addr: std::net::SocketAddr,
    path_and_query: &str,
    headers: &[(&str, &str)],
) -> u16 {
    match connect_raw(addr, path_and_query, headers).await {
        Err(tokio_tungstenite::tungstenite::Error::Http(response)) => {
            response.status().as_u16()
        }
        Err(err) => panic!("expected HTTP rejection, got error: {err}"),
        Ok(_) => panic!("expected HTTP rejection, got a websocket"),
    }
}

async fn send_json(ws: &mut Ws, value: Value) {
    ws.send(Message::text(value.to_string()))
        .await
        .expect("send ws frame");
}

async fn recv_json(ws: &mut Ws) -> Value {
    loop {
        let next = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("timed out waiting for ws frame");
        let message = next
            .expect("ws closed")
            .expect("ws transport error");
        match message {
            Message::Text(text) => return serde_json::from_str(&text).unwrap(),
            Message::Ping(_) | Message::Pong(_) => continue,
            other => panic!("unexpected ws frame: {other:?}"),
        }
    }
}

/// Send `ping` and collect every frame until `pong`; the server handles
/// client frames in order, so all replayed events arrive before the pong.
async fn ping_barrier(ws: &mut Ws) -> Vec<Value> {
    send_json(ws, json!({ "type": "ping" })).await;
    let mut frames = Vec::new();
    loop {
        let frame = recv_json(ws).await;
        if frame["type"] == "pong" {
            return frames;
        }
        frames.push(frame);
    }
}

fn event_seqs(frames: &[Value]) -> Vec<i64> {
    frames
        .iter()
        .filter(|frame| frame["type"] == "event")
        .map(|frame| frame["event"]["seq"].as_i64().expect("event seq"))
        .collect()
}

async fn open_repo(addr: std::net::SocketAddr, token: &str, repo: &TestRepo) {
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

#[test]
fn replay_decision_cases() {
    assert_eq!(
        replay_decision(0, Some(1), 10),
        ReplayDecision::ReplayFromStart
    );
    assert_eq!(replay_decision(0, None, 0), ReplayDecision::LiveOnly);
    assert_eq!(
        replay_decision(5, Some(5), 10),
        ReplayDecision::ResyncRequired
    );
    assert_eq!(replay_decision(5, Some(6), 10), ReplayDecision::ReplayLive);
    assert_eq!(replay_decision(10, None, 10), ReplayDecision::LiveOnly);
    assert_eq!(replay_decision(10, Some(11), 10), ReplayDecision::LiveOnly);
    assert_eq!(replay_decision(5, None, 10), ReplayDecision::ResyncRequired);
    assert_eq!(replay_decision(12, None, 10), ReplayDecision::ResyncRequired);
}

#[tokio::test(flavor = "current_thread")]
async fn handshake_auth_and_host_origin_checks() {
    let repo = TestRepo::with_initial_commit();
    let token = "phase3-ws-token";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();
    open_repo(addr, token, &repo).await;

    // Wrong token is rejected before upgrade.
    let status = expect_http_rejection(addr, "/ws?token=wrong-token", &[]).await;
    assert_eq!(status, 401);
    let status = expect_http_rejection(addr, "/ws", &[("Authorization", "Bearer wrong")]).await;
    assert_eq!(status, 401);

    // Disallowed Origin is rejected.
    let status = expect_http_rejection(
        addr,
        &format!("/ws?token={token}"),
        &[("Origin", "https://evil.example")],
    )
    .await;
    assert_eq!(status, 403);

    // Missing Origin is fine; bearer header token is also accepted.
    let mut ws = connect_raw(
        addr,
        "/ws",
        &[("Authorization", &format!("Bearer {token}"))],
    )
    .await
    .expect("websocket with bearer token");
    let hello = recv_json(&mut ws).await;
    assert_eq!(hello["type"], "hello", "{hello}");
    assert!(hello["latest_seq"].as_i64().unwrap() > 0, "{hello}");

    // Query token with no Origin also works.
    let mut ws2 = connect(addr, token).await;
    let hello = recv_json(&mut ws2).await;
    assert_eq!(hello["type"], "hello", "{hello}");

    server.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn subscribe_replays_history_then_pushes_live_events() {
    let repo = TestRepo::with_initial_commit();
    let token = "phase3-ws-replay-token";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();
    open_repo(addr, token, &repo).await;

    let mut ws = connect(addr, token).await;
    let hello = recv_json(&mut ws).await;
    assert_eq!(hello["type"], "hello");
    assert!(hello["latest_seq"].as_i64().unwrap() >= 1);

    send_json(&mut ws, json!({ "type": "subscribe", "since_seq": 0 })).await;
    let replayed = ping_barrier(&mut ws).await;
    let seqs = event_seqs(&replayed);
    assert!(replayed.iter().all(|frame| frame["type"] == "event"));
    assert!(!seqs.is_empty());
    assert_eq!(seqs[0], 1);
    assert!(seqs.windows(2).all(|pair| pair[1] == pair[0] + 1), "{seqs:?}");
    let last_replayed = *seqs.last().unwrap();

    // External commit, then a manual scan emits ref.updated + commit.created.
    repo.commit_file("live.txt", "live\n", "live commit");
    let (status, body) = rpc(addr, token, "repo.scan", json!({})).await;
    assert_eq!(status, 200, "{body}");
    result_ok(&body);

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut seen_ref_updated = false;
    let mut seen_commit_created = false;
    let mut live_seqs = Vec::new();
    while !(seen_ref_updated && seen_commit_created) {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for live events; seqs: {live_seqs:?}"
        );
        let frame = recv_json(&mut ws).await;
        assert_eq!(frame["type"], "event", "{frame}");
        let seq = frame["event"]["seq"].as_i64().unwrap();
        assert!(seq > last_replayed, "stale seq {seq} after {last_replayed}");
        live_seqs.push(seq);
        match frame["event"]["type"].as_str() {
            Some("ref.updated") => seen_ref_updated = true,
            Some("commit.created") => seen_commit_created = true,
            _ => {}
        }
    }
    let mut expected = last_replayed;
    for seq in &live_seqs {
        if *seq == expected + 1 {
            expected = *seq;
        }
    }
    assert_eq!(live_seqs[0], last_replayed + 1, "{live_seqs:?}");
    assert!(
        live_seqs.windows(2).all(|pair| pair[1] == pair[0] + 1),
        "live events not contiguous: {live_seqs:?} after {last_replayed}"
    );

    // A since_seq beyond the log end triggers RESYNC_REQUIRED with latest_seq.
    let mut ws2 = connect(addr, token).await;
    let hello = recv_json(&mut ws2).await;
    let latest = hello["latest_seq"].as_i64().unwrap();
    send_json(
        &mut ws2,
        json!({ "type": "subscribe", "since_seq": latest + 100 }),
    )
    .await;
    let frame = recv_json(&mut ws2).await;
    assert_eq!(frame["type"], "error", "{frame}");
    assert_eq!(frame["code"], "RESYNC_REQUIRED", "{frame}");
    assert_eq!(frame["latest_seq"].as_i64().unwrap(), latest);

    server.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn reconnect_since_seq_replays_only_new_events() {
    let repo = TestRepo::with_initial_commit();
    let token = "phase3-ws-reconnect-token";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();
    open_repo(addr, token, &repo).await;

    let mut ws = connect(addr, token).await;
    recv_json(&mut ws).await;
    send_json(&mut ws, json!({ "type": "subscribe", "since_seq": 0 })).await;
    let seqs = event_seqs(&ping_barrier(&mut ws).await);
    let last_seen = *seqs.last().unwrap();
    ws.close(None).await.unwrap();
    drop(ws);

    // Events appended while disconnected.
    repo.commit_file("offline.txt", "offline\n", "offline commit");
    let (status, body) = rpc(addr, token, "repo.scan", json!({})).await;
    assert_eq!(status, 200, "{body}");
    result_ok(&body);

    let mut ws2 = connect(addr, token).await;
    recv_json(&mut ws2).await;
    send_json(
        &mut ws2,
        json!({ "type": "subscribe", "since_seq": last_seen }),
    )
    .await;
    let frames = ping_barrier(&mut ws2).await;
    let seqs = event_seqs(&frames);
    assert!(!seqs.is_empty(), "expected replayed events after {last_seen}");
    assert_eq!(seqs[0], last_seen + 1, "{seqs:?}");
    assert!(seqs.windows(2).all(|pair| pair[1] == pair[0] + 1), "{seqs:?}");
    assert!(frames.iter().any(|frame| {
        frame["type"] == "event" && frame["event"]["type"] == "commit.created"
    }));

    // Resubscribing from the latest seq streams live only (no replay).
    let mut ws3 = connect(addr, token).await;
    let hello = recv_json(&mut ws3).await;
    let latest = hello["latest_seq"].as_i64().unwrap();
    send_json(
        &mut ws3,
        json!({ "type": "subscribe", "since_seq": latest }),
    )
    .await;
    let frames = ping_barrier(&mut ws3).await;
    assert!(event_seqs(&frames).is_empty(), "{frames:?}");

    server.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn ping_pong_and_malformed_frames_keep_socket_usable() {
    let repo = TestRepo::with_initial_commit();
    let token = "phase3-ws-protocol-token";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();
    open_repo(addr, token, &repo).await;

    let mut ws = connect(addr, token).await;
    recv_json(&mut ws).await;

    send_json(&mut ws, json!({ "type": "ping" })).await;
    assert_eq!(recv_json(&mut ws).await["type"], "pong");

    ws.send(Message::text("{not valid json"))
        .await
        .unwrap();
    let frame = recv_json(&mut ws).await;
    assert_eq!(frame["type"], "error", "{frame}");
    assert_eq!(frame["code"], "INVALID_MESSAGE", "{frame}");

    send_json(&mut ws, json!({ "type": "does.not.exist" })).await;
    let frame = recv_json(&mut ws).await;
    assert_eq!(frame["type"], "error", "{frame}");
    assert_eq!(frame["code"], "INVALID_MESSAGE", "{frame}");

    // Unknown run for input/resize surfaces an error frame, not a disconnect.
    send_json(
        &mut ws,
        json!({ "type": "run.input", "run_id": "run_missing", "text": "x", "submit": false }),
    )
    .await;
    let frame = recv_json(&mut ws).await;
    assert_eq!(frame["type"], "error", "{frame}");
    assert_eq!(frame["code"], "UNKNOWN_RUN", "{frame}");

    send_json(
        &mut ws,
        json!({ "type": "run.resize", "run_id": "run_missing", "cols": 0, "rows": 24 }),
    )
    .await;
    let frame = recv_json(&mut ws).await;
    assert_eq!(frame["type"], "error", "{frame}");
    assert_eq!(frame["code"], "INVALID_PARAMS", "{frame}");

    // Socket is still usable.
    send_json(&mut ws, json!({ "type": "ping" })).await;
    assert_eq!(recv_json(&mut ws).await["type"], "pong");

    server.shutdown().await;
}

struct RunEnv {
    _lock: std::sync::MutexGuard<'static, ()>,
    _guard: EnvGuard,
    _temp: TempDir,
}

impl RunEnv {
    fn new() -> Self {
        let lock = ENV_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let temp = TempDir::new();
        let home = temp.join("basaka-home");
        let user_config = temp.join("user-claude");
        std::fs::create_dir_all(&user_config).unwrap();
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
        ]);
        Self {
            _lock: lock,
            _guard: guard,
            _temp: temp,
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn run_follow_streams_snapshot_and_pty_output() {
    let _env = RunEnv::new();
    let repo = TestRepo::with_initial_commit();
    let token = "phase3-ws-run-token";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();
    open_repo(addr, token, &repo).await;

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

    let mut ws = connect(addr, token).await;
    recv_json(&mut ws).await;

    // Follow -> snapshot with live=true and numeric output_total_bytes.
    send_json(&mut ws, json!({ "type": "run.follow", "run_id": run_id })).await;
    let snapshot = loop {
        let frame = recv_json(&mut ws).await;
        match frame["type"].as_str() {
            Some("run.snapshot") => break frame,
            Some("run.output") => continue,
            other => panic!("unexpected frame while waiting for snapshot: {other:?} {frame}"),
        }
    };
    assert_eq!(snapshot["type"], "run.snapshot", "{snapshot}");
    let snapshot = &snapshot["run"];
    assert_eq!(snapshot["run_id"], run_id);
    assert_eq!(snapshot["live"], true, "{snapshot}");
    let snapshot_total = snapshot["output_total_bytes"]
        .as_u64()
        .unwrap_or_else(|| panic!("output_total_bytes missing: {snapshot}"));

    // Resize is reflected in the next snapshot.
    send_json(
        &mut ws,
        json!({ "type": "run.resize", "run_id": run_id, "cols": 100, "rows": 40 }),
    )
    .await;
    send_json(&mut ws, json!({ "type": "run.follow", "run_id": run_id })).await;
    let frame = loop {
        let frame = recv_json(&mut ws).await;
        match frame["type"].as_str() {
            Some("run.snapshot") => break frame,
            Some("run.output") => continue,
            other => panic!("unexpected frame while waiting for snapshot: {other:?} {frame}"),
        }
    };
    assert_eq!(frame["type"], "run.snapshot", "{frame}");
    assert_eq!(frame["run"]["cols"], 100);
    assert_eq!(frame["run"]["rows"], 40);

    // Input ping -> output chunks decode to bytes containing PONG with
    // strictly increasing end_offset.
    send_json(
        &mut ws,
        json!({ "type": "run.input", "run_id": run_id, "text": "ping", "submit": true }),
    )
    .await;
    let mut decoded: Vec<u8> = Vec::new();
    let mut end_offsets: Vec<u64> = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while !String::from_utf8_lossy(&decoded).contains("PONG") {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out waiting for PONG; decoded: {:?}",
            String::from_utf8_lossy(&decoded)
        );
        let frame = recv_json(&mut ws).await;
        if frame["type"] != "run.output" {
            continue;
        }
        assert_eq!(frame["run_id"], run_id, "{frame}");
        let end_offset = frame["end_offset"].as_u64().expect("end_offset");
        if let Some(prev) = end_offsets.last() {
            assert!(end_offset > *prev, "offset {end_offset} not after {prev}");
        }
        assert!(
            end_offset > snapshot_total || end_offsets.is_empty(),
            "chunk {end_offset} should follow snapshot offset {snapshot_total}"
        );
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(frame["data"].as_str().unwrap())
            .expect("base64 data");
        decoded.extend_from_slice(&bytes);
        end_offsets.push(end_offset);
    }
    assert!(!end_offsets.is_empty());

    // Unfollowing stops run.output forwarding for that run.
    send_json(&mut ws, json!({ "type": "run.unfollow", "run_id": run_id })).await;
    send_json(&mut ws, json!({ "type": "ping" })).await;
    loop {
        let frame = recv_json(&mut ws).await;
        if frame["type"] == "pong" {
            break;
        }
        assert_ne!(frame["type"], "run.output", "chunk after unfollow: {frame}");
    }
    send_json(
        &mut ws,
        json!({ "type": "run.input", "run_id": run_id, "text": "echo after-unfollow", "submit": true }),
    )
    .await;
    if let Ok(Some(Ok(message))) =
        tokio::time::timeout(Duration::from_millis(600), ws.next()).await
    {
        let text = message.to_text().unwrap().to_string();
        let frame: Value = serde_json::from_str(&text).unwrap();
        assert_ne!(frame["type"], "run.output", "chunk after unfollow: {frame}");
    }

    // Unknown run id -> UNKNOWN_RUN error.
    send_json(&mut ws, json!({ "type": "run.follow", "run_id": "run_missing" })).await;
    let frame = recv_json(&mut ws).await;
    assert_eq!(frame["type"], "error", "{frame}");
    assert_eq!(frame["code"], "UNKNOWN_RUN", "{frame}");

    // Finished run -> non-live snapshot with the final output offset.
    let (status, body) = rpc(addr, token, "run.stop", json!({ "run_id": run_id })).await;
    assert_eq!(status, 200, "{body}");
    result_ok(&body);
    send_json(&mut ws, json!({ "type": "run.follow", "run_id": run_id })).await;
    let frame = recv_json(&mut ws).await;
    assert_eq!(frame["type"], "run.snapshot", "{frame}");
    assert_eq!(frame["run"]["live"], false, "{frame}");
    assert!(frame["run"]["output_total_bytes"].as_u64().is_some(), "{frame}");

    server.shutdown().await;
}
