//! Phase 3 engine RPC tests: `lanes.list`, lane display overrides and
//! `profiles.list`.

mod common;

use basaka_engine::start_server;
use common::{http_request, TestRepo};
use serde_json::{json, Value};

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

fn lane<'a>(lanes: &'a Value, key: &str) -> &'a Value {
    lanes
        .as_array()
        .unwrap()
        .iter()
        .find(|lane| lane["key"] == key)
        .unwrap_or_else(|| panic!("lane {key} missing from {lanes}"))
}

#[tokio::test(flavor = "current_thread")]
async fn lanes_list_and_display_overrides() {
    let repo = TestRepo::with_initial_commit();
    repo.git_ok(&["checkout", "-q", "-b", "feat/x"]);
    repo.commit_file("feature.txt", "feature\n", "feature commit");
    let feat_tip = repo.head_oid();
    repo.git_ok(&["checkout", "-q", "main"]);
    let wt_path = repo.sibling("wt-x");
    repo.git_ok(&[
        "worktree",
        "add",
        "-q",
        wt_path.to_str().unwrap(),
        "feat/x",
    ]);

    let token = "phase3-rpc-token";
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

    let (status, body) = rpc(addr, token, "worktree.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let worktrees = result_ok(&body).as_array().unwrap().clone();
    let main_id = worktrees
        .iter()
        .find(|wt| wt["is_main"] == Value::Bool(true))
        .expect("main worktree")["id"]
        .as_str()
        .unwrap()
        .to_string();
    let feat_wt_id = worktrees
        .iter()
        .find(|wt| wt["branch_checked_out"] == "refs/heads/feat/x")
        .expect("feat worktree")["id"]
        .as_str()
        .unwrap()
        .to_string();
    let main_key = format!("wt:{main_id}+ref:refs/heads/main");
    let feat_key = format!("wt:{feat_wt_id}+ref:refs/heads/feat/x");

    let (status, body) = rpc(addr, token, "lanes.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let lanes = result_ok(&body).clone();
    let keys: Vec<&str> = lanes
        .as_array()
        .unwrap()
        .iter()
        .map(|lane| lane["key"].as_str().unwrap())
        .collect();
    assert_eq!(keys, vec![main_key.as_str(), feat_key.as_str()]);
    let feat_lane = lane(&lanes, &feat_key);
    assert_eq!(feat_lane["tip_oid"], feat_tip);
    assert_eq!(feat_lane["worktree_id"], feat_wt_id);
    assert_eq!(feat_lane["ref_name"], "refs/heads/feat/x");
    assert_eq!(feat_lane["display"]["hidden"], false);

    // Override the feat lane: color, order and hidden are echoed and applied.
    let (status, body) = rpc(
        addr,
        token,
        "lane.display_set",
        json!({ "key": feat_key, "color": "#ff8800", "order": 1, "hidden": true }),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let config = result_ok(&body);
    assert_eq!(config["key"], feat_key);
    assert_eq!(config["color"], "#ff8800");
    assert_eq!(config["order"], 1);
    assert_eq!(config["hidden"], true);
    assert!(config.get("title").is_none_or(Value::is_null));

    let (status, body) = rpc(addr, token, "lanes.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let lanes = result_ok(&body).clone();
    let array = lanes.as_array().unwrap();
    // Configured order sorts before unconfigured lanes.
    assert_eq!(array[0]["key"], feat_key);
    let feat_lane = lane(&lanes, &feat_key);
    assert_eq!(feat_lane["display"]["color"], "#ff8800");
    assert_eq!(feat_lane["display"]["order"], 1);
    assert_eq!(feat_lane["display"]["hidden"], true);
    assert_eq!(lane(&lanes, &main_key)["display"]["hidden"], false);

    // Clearing the override restores derived defaults and derivation order.
    let (status, body) = rpc(addr, token, "lane.display_clear", json!({ "key": feat_key })).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(result_ok(&body)["cleared"], true);
    let (status, body) = rpc(addr, token, "lanes.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let lanes = result_ok(&body).clone();
    let array = lanes.as_array().unwrap();
    assert_eq!(array[0]["key"], main_key);
    let feat_lane = lane(&lanes, &feat_key);
    assert_eq!(feat_lane["display"]["hidden"], false);
    assert!(feat_lane["display"]
        .get("color")
        .is_none_or(Value::is_null));
    assert!(feat_lane["display"]
        .get("order")
        .is_none_or(Value::is_null));

    // Validation: empty key and mismatched repo_id.
    let (status, body) = rpc(addr, token, "lane.display_set", json!({ "key": "" })).await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"]["code"], "INVALID_PARAMS");
    let (status, body) = rpc(addr, token, "lane.display_clear", json!({ "key": "" })).await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"]["code"], "INVALID_PARAMS");
    let (status, body) = rpc(
        addr,
        token,
        "lanes.list",
        json!({ "repo_id": "r_other" }),
    )
    .await;
    assert_eq!(status, 400, "{body}");
    assert_eq!(body["error"]["code"], "INVALID_PARAMS");

    server.shutdown().await;
}

#[tokio::test(flavor = "current_thread")]
async fn profiles_list_returns_builtin_default_without_env() {
    let repo = TestRepo::with_initial_commit();
    let token = "phase3-profiles-token";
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

    let (status, body) = rpc(addr, token, "profiles.list", json!({})).await;
    assert_eq!(status, 200, "{body}");
    let profiles = result_ok(&body);
    assert_eq!(
        profiles,
        &json!([{
            "id": "claude-default",
            "provider_id": "claude",
            "model": null,
            "isolation": null,
            "is_default": true,
        }])
    );
    let serialized = body["result"].to_string();
    assert!(!serialized.contains("\"env\""), "{serialized}");
    assert!(!serialized.contains("extra_args"), "{serialized}");

    server.shutdown().await;
}
