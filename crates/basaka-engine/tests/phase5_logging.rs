//! Phase 5 Task S1: logging, rotating log files, secret-free log export,
//! CLI `--version` / `logs export`, and startup orphan reconciliation.

mod common;

use std::ffi::OsString;
use std::process::Command;
use std::sync::Mutex;

use basaka_core::agent::{ConversationKind, ConversationState, RunState};
use basaka_core::event::{
    EventPayload, RunCreatedPayload, RunStartedPayload, RunStateChangedPayload,
};
use basaka_engine::{
    EventStore, NewEvent, RunManager, RunManagerConfig, BASAKA_LOG_DIR_ENV,
};
use common::TempDir;
use serde_json::Value;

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

#[test]
fn log_line_writes_sanitized_lines_rotates_and_exports_without_secrets() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    let temp = TempDir::new();
    let log_dir = temp.join("logs");
    let engine_secret = "s3cr3t-engine-token-value";
    let provider_secret = "s3cr3t-provider-token-value";
    let _env = EnvGuard::set(&[
        (BASAKA_LOG_DIR_ENV, log_dir.to_string_lossy().into_owned()),
        ("BASAKA_ENGINE_TOKEN", engine_secret.to_string()),
        ("ANTHROPIC_AUTH_TOKEN", provider_secret.to_string()),
    ]);

    basaka_engine::init_logging().expect("init logging");
    let log_path = log_dir.join(basaka_engine::LOG_FILE_NAME);
    let start = std::fs::read_to_string(&log_path).unwrap();
    assert!(
        start.contains("info [engine] logging initialized version="),
        "{start}"
    );
    assert!(start.contains(env!("CARGO_PKG_VERSION")), "{start}");
    let first_line = start.lines().next().unwrap();
    let timestamp = first_line.split_whitespace().next().unwrap();
    assert!(timestamp.ends_with('Z'), "missing UTC timestamp: {first_line}");
    assert_eq!(&timestamp[4..5], "-");
    assert_eq!(&timestamp[10..11], "T");

    // Newlines are flattened into a single log line.
    basaka_engine::log_line("warn", "unit", "hello\nworld\r\nend");
    let after = std::fs::read_to_string(&log_path).unwrap();
    assert!(after.contains("warn [unit] hello world  end"), "{after}");
    let new_lines: Vec<&str> = after.lines().collect();
    assert_eq!(new_lines.len(), 2, "newlines must be stripped: {after}");

    // Rotation: writing past LOG_ROTATE_BYTES moves the old file to .1.
    let payload = "x".repeat(8192);
    let rotated = log_dir.join(format!("{}.1", basaka_engine::LOG_FILE_NAME));
    for i in 0..600 {
        basaka_engine::log_line("info", "rotate", &format!("{i} {payload}"));
        if rotated.exists() {
            break;
        }
    }
    assert!(rotated.exists(), "engine.log.1 was not created");
    let current_size = std::fs::metadata(&log_path).unwrap().len();
    assert!(current_size < basaka_engine::LOG_ROTATE_BYTES);
    let current = std::fs::read_to_string(&log_path).unwrap();
    assert!(current.contains("[rotate]"), "{current}");
    let old = std::fs::read_to_string(&rotated).unwrap();
    assert!(old.contains("logging initialized"), "old log moved to .1");

    // Export copies *.log* files and writes diagnostics without secrets.
    let output_dir = temp.join("export");
    let report = basaka_engine::export_logs(&output_dir).expect("export logs");
    assert_eq!(report.output_dir, output_dir);
    assert!(report.files.contains(&"logs/engine.log".to_string()), "{:?}", report.files);
    assert!(
        report.files.contains(&"logs/engine.log.1".to_string()),
        "{:?}",
        report.files
    );
    assert_eq!(report.diagnostics_path, output_dir.join("diagnostics.json"));
    let diagnostics: Value =
        serde_json::from_slice(&std::fs::read(&report.diagnostics_path).unwrap()).unwrap();
    assert_eq!(diagnostics["basaka_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(diagnostics["os"], std::env::consts::OS);
    assert_eq!(diagnostics["arch"], std::env::consts::ARCH);
    assert!(diagnostics["exported_at"].as_str().unwrap().contains('T'));
    assert_eq!(
        diagnostics["log_files"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>(),
        report.files.iter().map(String::as_str).collect::<Vec<_>>()
    );
    assert!(output_dir.join("logs/engine.log").is_file());
    assert!(output_dir.join("logs/engine.log.1").is_file());

    let mut exported_text = std::fs::read_to_string(report.diagnostics_path).unwrap();
    for name in &report.files {
        exported_text.push_str(&std::fs::read_to_string(output_dir.join(name)).unwrap());
    }
    assert!(!exported_text.contains(engine_secret));
    assert!(!exported_text.contains(provider_secret));
}

#[test]
fn cli_binaries_report_version() {
    let engine = Command::new(env!("CARGO_BIN_EXE_basaka-engine"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(engine.status.success());
    assert_eq!(
        String::from_utf8_lossy(&engine.stdout).trim(),
        format!("basaka-engine {}", env!("CARGO_PKG_VERSION"))
    );

    let hook = Command::new(env!("CARGO_BIN_EXE_basaka-hook"))
        .arg("--version")
        .output()
        .unwrap();
    assert!(hook.status.success());
    assert_eq!(
        String::from_utf8_lossy(&hook.stdout).trim(),
        format!("basaka-hook {}", env!("CARGO_PKG_VERSION"))
    );

    let cli = Command::new(env!("CARGO_BIN_EXE_basaka"))
        .arg("-V")
        .output()
        .unwrap();
    assert!(cli.status.success());
    assert_eq!(
        String::from_utf8_lossy(&cli.stdout).trim(),
        format!("basaka {}", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn cli_logs_export_prints_report_and_writes_diagnostics() {
    let temp = TempDir::new();
    let log_dir = temp.join("logs");
    std::fs::create_dir_all(&log_dir).unwrap();
    std::fs::write(log_dir.join("engine.log"), "line one\nline two\n").unwrap();
    std::fs::write(log_dir.join("engine.log.1"), "older line\n").unwrap();

    let output_dir = temp.join("out");
    let output = Command::new(env!("CARGO_BIN_EXE_basaka"))
        .args([
            "logs",
            "export",
            "--output",
            output_dir.to_str().unwrap(),
            "--json",
        ])
        .env(BASAKA_LOG_DIR_ENV, &log_dir)
        .env("BASAKA_ENGINE_TOKEN", "cli-secret-token")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["output_dir"], output_dir.to_str().unwrap());
    assert_eq!(report["diagnostics_path"], output_dir.join("diagnostics.json").to_str().unwrap());
    let files: Vec<&str> = report["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|value| value.as_str().unwrap())
        .collect();
    assert_eq!(files, vec!["logs/engine.log", "logs/engine.log.1"]);
    assert_eq!(
        std::fs::read_to_string(output_dir.join("logs/engine.log")).unwrap(),
        "line one\nline two\n"
    );
    let diagnostics = std::fs::read_to_string(output_dir.join("diagnostics.json")).unwrap();
    assert!(diagnostics.contains(env!("CARGO_PKG_VERSION")));
    assert!(!diagnostics.contains("cli-secret-token"));

    // Human-readable mode.
    let human_dir = temp.join("out-human");
    let human = Command::new(env!("CARGO_BIN_EXE_basaka"))
        .args(["logs", "export", "--output", human_dir.to_str().unwrap()])
        .env(BASAKA_LOG_DIR_ENV, &log_dir)
        .output()
        .unwrap();
    assert!(human.status.success());
    let text = String::from_utf8_lossy(&human.stdout);
    assert!(text.contains("exported 2 log file(s)"), "{text}");
    assert!(text.contains("diagnostics:"), "{text}");
}

#[tokio::test(flavor = "current_thread")]
async fn orphan_reconciliation_marks_live_runs_failed_and_is_idempotent() {
    let temp = TempDir::new();
    let store = EventStore::open(temp.path().join("state.db")).unwrap();
    let conversations = basaka_engine::ConversationStore::new(store.clone());
    let conversation = conversations
        .create_conversation("r_test", ConversationKind::Top, None, "claude", None)
        .unwrap();

    let dead_pid: u32 = 9_999_999;
    let alive_pid: u32 = std::process::id();
    for (run_id, pid) in [("run_dead", dead_pid), ("run_alive", alive_pid)] {
        store
            .append(
                NewEvent::engine(EventPayload::RunCreated(RunCreatedPayload {
                    run_id: run_id.to_string(),
                    conversation_id: conversation.id.clone(),
                    worktree_id: "w_main".to_string(),
                }))
                .with_repo("r_test")
                .with_conversation(conversation.id.clone())
                .with_run(run_id.to_string()),
            )
            .unwrap();
        store
            .append(
                NewEvent::engine(EventPayload::RunStarted(RunStartedPayload {
                    run_id: run_id.to_string(),
                    pid,
                }))
                .with_repo("r_test")
                .with_conversation(conversation.id.clone())
                .with_run(run_id.to_string()),
            )
            .unwrap();
        store
            .append(
                NewEvent::engine(EventPayload::RunStateChanged(RunStateChangedPayload {
                    run_id: run_id.to_string(),
                    state: RunState::Running,
                    reason: Some("spawned".into()),
                }))
                .with_repo("r_test")
                .with_conversation(conversation.id.clone())
                .with_run(run_id.to_string()),
            )
            .unwrap();
    }
    assert_eq!(
        conversations.get_conversation(&conversation.id).unwrap().unwrap().state,
        ConversationState::Active
    );
    let seq_before = store.latest_seq().unwrap();

    let mut config = RunManagerConfig::new("r_test", temp.path().to_path_buf());
    config.basaka_home = Some(temp.join("basaka-home"));
    let manager = RunManager::new(store.clone(), config).expect("manager with reconcile");
    assert_eq!(manager.reconcile_orphaned_runs().unwrap(), 0);

    let runs = manager.list_runs(None).unwrap();
    assert_eq!(runs.len(), 2);
    for run in &runs {
        assert_eq!(run.state, RunState::Failed, "run {} should be failed", run.id);
    }
    let conv = manager.get_conversation(&conversation.id).unwrap().unwrap();
    assert_eq!(conv.state, ConversationState::Idle);

    let events = store.events_since(seq_before, 1000).unwrap();
    let state_events: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::RunStateChanged(p) => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(state_events.len(), 2, "one state_changed per orphaned run");
    let dead = state_events
        .iter()
        .find(|p| p.run_id == "run_dead")
        .expect("dead state event");
    assert_eq!(dead.state, RunState::Failed);
    assert_eq!(dead.reason.as_deref(), Some("orphaned: engine restarted"));
    let alive = state_events
        .iter()
        .find(|p| p.run_id == "run_alive")
        .expect("alive state event");
    assert_eq!(alive.state, RunState::Failed);
    assert_eq!(
        alive.reason.as_deref(),
        Some(
            format!("orphaned: process still running (pid {alive_pid}); not killed").as_str()
        )
    );

    let exit_events: Vec<_> = events
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::RunExited(p) => Some(p),
            _ => None,
        })
        .collect();
    assert_eq!(exit_events.len(), 2);
    for exit in &exit_events {
        assert_eq!(exit.exit_code, None);
        assert_eq!(exit.signal.as_deref(), Some("orphaned"));
        assert_eq!(exit.duration_ms, 0);
    }
    let conversation_events: Vec<_> = events
        .iter()
        .filter(|event| matches!(event.payload, EventPayload::ConversationStateChanged(_)))
        .collect();
    assert_eq!(conversation_events.len(), 1, "conversation goes idle once");

    // A second manager over the same store reconciles nothing and appends no
    // duplicate events.
    let seq_after_first = store.latest_seq().unwrap();
    let mut config = RunManagerConfig::new("r_test", temp.path().to_path_buf());
    config.basaka_home = Some(temp.join("basaka-home"));
    let second = RunManager::new(store.clone(), config).unwrap();
    assert_eq!(second.reconcile_orphaned_runs().unwrap(), 0);
    assert_eq!(store.latest_seq().unwrap(), seq_after_first);
}
