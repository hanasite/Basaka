//! Phase 5 CLI tests: generic `basaka rpc` / `basaka events` agent-friendly
//! commands against a real loopback engine server.

mod common;

use std::process::Output;

use basaka_engine::start_server;
use common::{TempDir, TestRepo};
use serde_json::{json, Value};

async fn run_cli(args: &[&str], env: &[(&str, &str)]) -> Output {
    let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
    let env: Vec<(String, String)> = env
        .iter()
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .collect();
    tokio::task::spawn_blocking(move || {
        let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_basaka"));
        command
            .args(&args)
            .env_remove("BASAKA_ENGINE_ADDR")
            .env_remove("BASAKA_ENGINE_TOKEN")
            .env_remove("BASAKA_TOKEN_FILE");
        for (key, value) in &env {
            command.env(key, value);
        }
        command.output().expect("run basaka cli")
    })
    .await
    .unwrap()
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_rpc_and_events_drive_the_engine() {
    let repo = TestRepo::with_initial_commit();
    let temp = TempDir::new();
    let token = "cli-secret-token-xyz".to_string();
    let server = start_server(None, 0, token.clone()).await.unwrap();
    let addr = server.addr().to_string();

    // repo.open with --params prints the result JSON.
    let params = json!({ "path": repo.path().to_string_lossy() }).to_string();
    let output = run_cli(
        &["rpc", "repo.open", "--params", &params, "--addr", &addr, "--token", &token],
        &[],
    )
    .await;
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let opened: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert!(opened["repo_id"].as_str().unwrap().starts_with("r_"), "{opened}");
    assert!(opened["latest_seq"].as_i64().is_some(), "{opened}");
    assert!(!stdout(&output).contains(&token));
    assert!(!stderr(&output).contains(&token));

    // Defaults from BASAKA_ENGINE_ADDR / BASAKA_ENGINE_TOKEN.
    let output = run_cli(
        &["rpc", "refs.list"],
        &[
            ("BASAKA_ENGINE_ADDR", addr.as_str()),
            ("BASAKA_ENGINE_TOKEN", token.as_str()),
        ],
    )
    .await;
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let refs: Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert!(refs
        .as_array()
        .unwrap()
        .iter()
        .any(|entry| entry["name"] == "refs/heads/main"));

    // Token file resolution.
    let token_file = temp.join("cli.token");
    std::fs::write(&token_file, format!("{token}\n")).unwrap();
    let output = run_cli(
        &[
            "rpc",
            "refs.list",
            "--addr",
            &addr,
            "--token-file",
            token_file.to_str().unwrap(),
        ],
        &[],
    )
    .await;
    assert!(output.status.success(), "stderr: {}", stderr(&output));

    // Unknown method: non-zero exit with the error envelope on stderr.
    let output = run_cli(
        &["rpc", "does.not.exist", "--addr", &addr, "--token", &token],
        &[],
    )
    .await;
    assert!(!output.status.success());
    assert!(stdout(&output).is_empty(), "stdout: {}", stdout(&output));
    let error: Value = serde_json::from_str(stderr(&output).trim()).unwrap();
    assert_eq!(error["ok"], Value::Bool(false), "{error}");
    assert_eq!(error["error"]["code"], "UNKNOWN_METHOD", "{error}");

    // Wrong token: non-zero exit, UNAUTHORIZED envelope, never echoes tokens.
    let output = run_cli(
        &["rpc", "refs.list", "--addr", &addr, "--token", "wrong-token"],
        &[],
    )
    .await;
    assert!(!output.status.success());
    let error: Value = serde_json::from_str(stderr(&output).trim()).unwrap();
    assert_eq!(error["error"]["code"], "UNAUTHORIZED", "{error}");
    assert!(!stderr(&output).contains(&token));
    assert!(!stdout(&output).contains("wrong-token"));

    // Non-loopback addresses are refused before connecting.
    let output = run_cli(
        &["rpc", "refs.list", "--addr", "192.0.2.10:19876", "--token", &token],
        &[],
    )
    .await;
    assert!(!output.status.success());
    assert!(stderr(&output).contains("non-loopback"), "{}", stderr(&output));

    // events: NDJSON, optionally capped by --limit, strictly increasing seq.
    let output = run_cli(
        &[
            "events",
            "--since-seq",
            "0",
            "--limit",
            "2",
            "--addr",
            &addr,
            "--token",
            &token,
        ],
        &[],
    )
    .await;
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let text = stdout(&output);
    let lines: Vec<&str> = text.lines().filter(|line| !line.is_empty()).collect();
    assert_eq!(lines.len(), 2, "{text}");
    let first: Value = serde_json::from_str(lines[0]).unwrap();
    let second: Value = serde_json::from_str(lines[1]).unwrap();
    assert_eq!(first["seq"], 1);
    assert_eq!(second["seq"], 2);
    assert!(first["type"].is_string() && first["payload"].is_object());

    let output = run_cli(
        &[
            "events",
            "--since-seq",
            "0",
            "--limit",
            "100",
            "--addr",
            &addr,
            "--token",
            &token,
        ],
        &[],
    )
    .await;
    assert!(output.status.success(), "stderr: {}", stderr(&output));
    let events: Vec<Value> = stdout(&output)
        .lines()
        .filter(|line| !line.is_empty())
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert!(events.len() >= 3, "expected engine startup events: {events:?}");
    assert!(events.windows(2).all(|pair| pair[0]["seq"].as_i64() < pair[1]["seq"].as_i64()));
    assert!(events.iter().any(|event| event["type"] == "repo.opened"));

    // events with a bad token exits non-zero with the error envelope.
    let output = run_cli(
        &["events", "--addr", &addr, "--token", "wrong-token"],
        &[],
    )
    .await;
    assert!(!output.status.success());
    let error: Value = serde_json::from_str(stderr(&output).trim()).unwrap();
    assert_eq!(error["error"]["code"], "UNAUTHORIZED", "{error}");

    // --help lists the rpc/events usage.
    let help = run_cli(&["--help"], &[]).await;
    assert!(help.status.success());
    let text = stdout(&help);
    assert!(text.contains("basaka rpc <method>"), "{text}");
    assert!(text.contains("basaka events"), "{text}");

    server.shutdown().await;
}
