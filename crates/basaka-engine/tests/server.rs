mod common;

use basaka_core::event::EventEnvelope;
use basaka_engine::start_server;
use common::{http_request, TestRepo};
use serde_json::{json, Value};

async fn rpc(
    addr: std::net::SocketAddr,
    token: Option<&str>,
    method: &str,
    params: Value,
) -> (u16, Value) {
    let body = json!({ "method": method, "params": params }).to_string();
    let auth = token.map(|token| format!("Bearer {token}"));
    let mut headers: Vec<(&str, &str)> = Vec::new();
    if let Some(auth) = auth.as_deref() {
        headers.push(("Authorization", auth));
    }
    let response = http_request(addr, "POST", "/rpc", &headers, Some(&body)).await;
    let parsed = serde_json::from_str(&response.body).unwrap_or(Value::Null);
    (response.status, parsed)
}

fn result_ok(body: &Value) -> &Value {
    assert_eq!(body["ok"], Value::Bool(true), "rpc body: {body}");
    &body["result"]
}

#[tokio::test]
async fn server_rejects_missing_token_bad_token_and_bad_origin() {
    let token = "test-secret-token";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();
    let body = json!({ "method": "merge.list", "params": {} }).to_string();

    // Missing token -> 401.
    let response = http_request(addr, "POST", "/rpc", &[], Some(&body)).await;
    assert_eq!(response.status, 401);

    // Wrong token -> 401.
    let response = http_request(
        addr,
        "POST",
        "/rpc",
        &[("Authorization", "Bearer wrong-token")],
        Some(&body),
    )
    .await;
    assert_eq!(response.status, 401);

    // Missing token on /events -> 401.
    let response = http_request(addr, "GET", "/events", &[], None).await;
    assert_eq!(response.status, 401);

    // Valid token but browser Origin -> 403.
    let auth_value = format!("Bearer {token}");
    let response = http_request(
        addr,
        "POST",
        "/rpc",
        &[
            ("Authorization", auth_value.as_str()),
            ("Origin", "https://evil.example"),
        ],
        Some(&body),
    )
    .await;
    assert_eq!(response.status, 403);

    // Valid token but non-loopback Host -> 403.
    let response = http_request(
        addr,
        "POST",
        "/rpc",
        &[
            ("Authorization", auth_value.as_str()),
            ("Host", "evil.example"),
        ],
        Some(&body),
    )
    .await;
    assert_eq!(response.status, 403);

    // Loopback Origin and valid token are accepted (no repo open yet -> 400).
    let origin = format!("http://127.0.0.1:{}", addr.port());
    let (status, body) = rpc_with_headers(
        addr,
        &body,
        &[
            ("Authorization", auth_value.as_str()),
            ("Origin", origin.as_str()),
        ],
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(body["ok"], Value::Bool(false));
    assert_eq!(body["error"]["code"], "NO_REPOSITORY");

    server.shutdown().await;
}

async fn rpc_with_headers(
    addr: std::net::SocketAddr,
    body: &str,
    headers: &[(&str, &str)],
) -> (u16, Value) {
    let response = http_request(addr, "POST", "/rpc", headers, Some(body)).await;
    let parsed = serde_json::from_str(&response.body).unwrap_or(Value::Null);
    (response.status, parsed)
}

#[tokio::test]
async fn rpc_round_trip_open_scan_worktree_list_and_events() {
    let repo = TestRepo::with_initial_commit();
    let head = repo.head_oid();
    let token = "round-trip-token";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();

    let (status, body) = rpc(
        addr,
        Some(token),
        "repo.open",
        json!({ "path": repo.path().to_string_lossy() }),
    )
    .await;
    assert_eq!(status, 200);
    let opened = result_ok(&body);
    assert!(opened["repo_id"].as_str().unwrap().starts_with("r_"));
    assert!(opened["repository"]["root_path"]
        .as_str()
        .unwrap()
        .ends_with("repo"));
    assert!(opened["latest_seq"].as_i64().unwrap() > 0);

    let (status, body) = rpc(addr, Some(token), "repo.scan", json!({})).await;
    assert_eq!(status, 200);
    let scan = result_ok(&body);
    assert_eq!(scan["changed_count"], 0);
    assert_eq!(scan["trigger"], "manual");
    assert!(scan["events"].as_array().unwrap().len() >= 1);

    let (status, body) = rpc(addr, Some(token), "worktree.list", json!({})).await;
    assert_eq!(status, 200);
    let worktrees = result_ok(&body).as_array().unwrap();
    assert_eq!(worktrees.len(), 1);
    assert_eq!(worktrees[0]["branch_checked_out"], "refs/heads/main");
    assert_eq!(
        worktrees[0]["head"]["kind"],
        "branch",
        "head: {}",
        worktrees[0]
    );

    let (status, body) = rpc(addr, Some(token), "refs.list", json!({})).await;
    assert_eq!(status, 200);
    let refs = result_ok(&body).as_array().unwrap();
    assert!(refs.iter().any(|entry| entry["name"] == "refs/heads/main"));

    let (status, body) = rpc(addr, Some(token), "status.get", json!({})).await;
    assert_eq!(status, 200);
    let status_result = result_ok(&body);
    assert_eq!(status_result["worktrees"].as_array().unwrap().len(), 1);
    assert!(status_result["latest_seq"].as_i64().unwrap() > 0);

    let (status, body) = rpc(addr, Some(token), "graph.page", json!({ "limit": 10 })).await;
    assert_eq!(status, 200);
    let commits = result_ok(&body).as_array().unwrap();
    assert_eq!(commits.len(), 1);
    assert_eq!(commits[0]["oid"], head);

    let (status, body) = rpc(addr, Some(token), "diff.commit", json!({ "oid": head })).await;
    assert_eq!(status, 200);
    assert!(result_ok(&body).is_array());

    // events since_seq over GET /events.
    let auth = format!("Bearer {token}");
    let first = http_request(
        addr,
        "GET",
        "/events?since_seq=0&limit=2",
        &[("Authorization", auth.as_str())],
        None,
    )
    .await;
    assert_eq!(first.status, 200);
    let first_events: Vec<EventEnvelope> = serde_json::from_str(&first.body).unwrap();
    assert_eq!(first_events.len(), 2);
    assert!(first_events[0].seq < first_events[1].seq);
    let since = first_events[1].seq;
    let rest = http_request(
        addr,
        "GET",
        &format!("/events?since_seq={since}&limit=100"),
        &[("Authorization", auth.as_str())],
        None,
    )
    .await;
    assert_eq!(rest.status, 200);
    let rest_events: Vec<EventEnvelope> = serde_json::from_str(&rest.body).unwrap();
    assert!(!rest_events.is_empty());
    assert!(rest_events.iter().all(|event| event.seq > since));
    let mut all_types: Vec<&str> = first_events
        .iter()
        .chain(rest_events.iter())
        .map(|event| event.payload.event_type())
        .collect();
    assert!(all_types.contains(&"repo.opened"), "{all_types:?}");
    assert!(all_types.contains(&"repo.scan_completed"), "{all_types:?}");

    // Same range via RPC events.subscribe.
    let (status, body) = rpc(
        addr,
        Some(token),
        "events.subscribe",
        json!({ "since_seq": since, "limit": 100 }),
    )
    .await;
    assert_eq!(status, 200);
    let via_rpc = result_ok(&body).as_array().unwrap();
    assert_eq!(via_rpc.len(), rest_events.len());
    all_types.clear();

    // Unknown method is rejected as a bad request.
    let (status, body) = rpc(addr, Some(token), "no.such.method", json!({})).await;
    assert_eq!(status, 400);
    assert_eq!(body["error"]["code"], "UNKNOWN_METHOD");

    server.shutdown().await;
}

#[tokio::test]
async fn rpc_worktree_create_and_remove() {
    let repo = TestRepo::with_initial_commit();
    let token = "worktree-token";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();

    let (status, body) = rpc(
        addr,
        Some(token),
        "repo.open",
        json!({ "path": repo.path().to_string_lossy() }),
    )
    .await;
    assert_eq!(status, 200);
    result_ok(&body);

    let wt_path = repo.sibling("wt-feat");
    let (status, body) = rpc(
        addr,
        Some(token),
        "worktree.create",
        json!({
            "path": wt_path.to_string_lossy(),
            "branch": { "new": "feat" }
        }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let created = result_ok(&body);
    assert_eq!(created["branch_checked_out"], "refs/heads/feat");
    assert!(wt_path.is_dir());

    let (status, body) = rpc(addr, Some(token), "worktree.list", json!({})).await;
    assert_eq!(status, 200);
    assert_eq!(result_ok(&body).as_array().unwrap().len(), 2);

    let (status, body) = rpc(
        addr,
        Some(token),
        "worktree.remove",
        json!({ "path": wt_path.to_string_lossy() }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert!(!wt_path.exists());

    let (status, body) = rpc(addr, Some(token), "worktree.list", json!({})).await;
    assert_eq!(status, 200);
    assert_eq!(result_ok(&body).as_array().unwrap().len(), 1);

    server.shutdown().await;
}

#[tokio::test]
async fn rpc_merge_flow_over_http() {
    let repo = TestRepo::with_initial_commit();
    repo.git_ok(&["checkout", "-q", "-b", "feat"]);
    repo.commit_file("feat.txt", "feat\n", "feat change");
    repo.git_ok(&["checkout", "-q", "main"]);
    repo.commit_file("main.txt", "main\n", "main change");
    let token = "merge-token";
    let server = start_server(None, 0, token.to_string()).await.unwrap();
    let addr = server.addr();

    let (status, body) = rpc(
        addr,
        Some(token),
        "repo.open",
        json!({ "path": repo.path().to_string_lossy() }),
    )
    .await;
    assert_eq!(status, 200);
    result_ok(&body);

    let (status, body) = rpc(
        addr,
        Some(token),
        "merge.create",
        json!({
            "source_ref": "feat",
            "target_ref": "main",
            "strategy": "merge_commit"
        }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let gate = result_ok(&body);
    assert_eq!(gate["state"], "draft");
    let gate_id = gate["id"].as_str().unwrap().to_string();

    let (status, body) = rpc(
        addr,
        Some(token),
        "merge.preflight",
        json!({ "gate_id": gate_id }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(result_ok(&body)["state"], "ready");

    let (status, body) = rpc(
        addr,
        Some(token),
        "merge.approve",
        json!({ "gate_id": gate_id, "approved_by": "human" }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(result_ok(&body)["state"], "approved");

    let (status, body) = rpc(
        addr,
        Some(token),
        "merge.execute",
        json!({ "gate_id": gate_id }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let executed = result_ok(&body);
    assert_eq!(executed["state"], "merged");
    let result_oid = executed["result_oid"].as_str().unwrap();
    assert_eq!(repo.head_oid(), result_oid);

    let (status, body) = rpc(addr, Some(token), "merge.list", json!({})).await;
    assert_eq!(status, 200);
    let gates = result_ok(&body).as_array().unwrap();
    assert_eq!(gates.len(), 1);
    assert_eq!(gates[0]["state"], "merged");

    server.shutdown().await;
}

#[tokio::test]
async fn cli_prints_listening_address_json_and_serves() {
    use std::process::Stdio;
    use std::time::Duration;
    use tokio::io::{AsyncBufReadExt, BufReader};

    let repo = TestRepo::with_initial_commit();
    let token_file = repo.sibling("cli.token");
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_basaka-engine"))
        .arg("--repo")
        .arg(repo.path())
        .arg("--port")
        .arg("0")
        .arg("--token-file")
        .arg(&token_file)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn basaka-engine binary");
    let stdout = child.stdout.take().expect("piped stdout");
    let mut lines = BufReader::new(stdout).lines();
    let line = tokio::time::timeout(Duration::from_secs(20), lines.next_line())
        .await
        .expect("cli start timeout")
        .expect("read stdout")
        .expect("stdout was closed without an address line");
    let info: Value = serde_json::from_str(&line).expect("address line is JSON");
    let addr: std::net::SocketAddr = info["address"]
        .as_str()
        .expect("address field")
        .parse()
        .expect("address parses");
    assert_eq!(addr.ip().to_string(), "127.0.0.1");
    assert_eq!(info["port"].as_u64().unwrap() as u16, addr.port());

    let token = std::fs::read_to_string(&token_file)
        .expect("token file created")
        .trim()
        .to_string();
    assert!(!token.is_empty());
    let (status, body) = rpc(addr, Some(&token), "worktree.list", json!({})).await;
    let listed = result_ok(&body).as_array().unwrap().len();
    let _ = child.kill().await;
    let _ = child.wait().await;
    assert_eq!(status, 200);
    assert_eq!(listed, 1);
}
