//! RunManager lifecycle, hook ingest, degradation, transcript fallback,
//! output throttling, isolation config dir, and secret handling tests.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use basaka_agent::claude::ClaudeAdapter;
use basaka_agent::{ManualClock, DEFAULT_SILENCE_THRESHOLD};
use basaka_core::agent::{
    AgentProfile, ConversationKind, ConversationState, IsolationMode, ObservationLevel, RunState,
};
use basaka_core::event::{EventEnvelope, EventPayload, MemoryChangeKind};
use basaka_engine::pty::OUTPUT_RING_BYTES;
use basaka_engine::{EventStore, HookIngestError, RunManager, RunManagerConfig};

const FIXTURE_AGENT: &str = env!("CARGO_BIN_EXE_basaka-fixture-agent");
const PROVIDER_TOKEN: &str = "placeholder-provider-token";

const SESSION_START_STARTUP: &str = include_str!("fixtures/hooks/SessionStart-startup.json");
const USER_PROMPT_SUBMIT: &str = include_str!("fixtures/hooks/UserPromptSubmit.json");
const PRE_TOOL_USE_WRITE: &str = include_str!("fixtures/hooks/PreToolUse-Write.json");
const STOP: &str = include_str!("fixtures/hooks/Stop.json");
const SESSION_END_OTHER: &str = include_str!("fixtures/hooks/SessionEnd-other.json");
const FIXTURE_SESSION_ID: &str = "e49465a1-2e15-4212-a0de-b621e8ac8158";

struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "basaka-runs-test-{name}-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn write_provider_settings(temp: &TempDir) -> PathBuf {
    let path = temp.path().join("user-settings.json");
    let body = serde_json::json!({
        "env": {
            "ANTHROPIC_AUTH_TOKEN": PROVIDER_TOKEN,
            "ANTHROPIC_BASE_URL": "http://127.0.0.1:15721",
            "ANTHROPIC_DEFAULT_SONNET_MODEL": "deepseek-flash",
            "ENABLE_TOOL_SEARCH": "true"
        },
        "hooks": {
            "Stop": [{"hooks": [{"type": "command", "command": "user-personal-hook"}]}]
        }
    });
    std::fs::write(&path, serde_json::to_vec_pretty(&body).unwrap()).unwrap();
    path
}

struct Harness {
    temp: TempDir,
    manager: RunManager,
    home: PathBuf,
    repo_root: PathBuf,
    env_dir: PathBuf,
    args_file: PathBuf,
}

fn harness(
    name: &str,
    fake_env: &[(&str, &str)],
    tweak: impl FnOnce(&mut RunManagerConfig, &Path),
) -> Harness {
    let temp = TempDir::new(name);
    let home = temp.path().join("basaka-home");
    let repo_root = temp.path().join("worktree");
    std::fs::create_dir_all(&repo_root).unwrap();
    let env_dir = temp.path().join("agent-env");
    let args_file = temp.path().join("agent-args.txt");
    let settings = write_provider_settings(&temp);

    let mut profile_env = BTreeMap::new();
    profile_env.insert(
        "FAKE_AGENT_ENV_DIR".to_string(),
        env_dir.to_string_lossy().into_owned(),
    );
    profile_env.insert(
        "FAKE_AGENT_ARGS_FILE".to_string(),
        args_file.to_string_lossy().into_owned(),
    );
    for (key, value) in fake_env {
        profile_env.insert((*key).to_string(), (*value).to_string());
    }

    let store = EventStore::open(temp.path().join("state.db")).unwrap();
    let mut config = RunManagerConfig::new("r_test", repo_root.clone());
    config.basaka_home = Some(home.clone());
    config.adapter = Arc::new(
        ClaudeAdapter::new()
            .with_program(FIXTURE_AGENT)
            .with_user_settings_path(settings),
    );
    config.profiles.insert(
        "claude-default".to_string(),
        AgentProfile {
            id: "claude-default".into(),
            provider_id: "claude".into(),
            model: None,
            extra_args: Vec::new(),
            env: profile_env,
            isolation: None,
        },
    );
    config.initial_hook_base_url = Some("http://127.0.0.1:9/hook".into());
    tweak(&mut config, &repo_root);
    let manager = RunManager::new(store, config).unwrap();
    Harness {
        temp,
        manager,
        home,
        repo_root,
        env_dir,
        args_file,
    }
}

async fn wait_for<T>(timeout: Duration, mut probe: impl FnMut() -> Option<T>, what: &str) -> T {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(value) = probe() {
            return value;
        }
        if std::time::Instant::now() >= deadline {
            panic!("timed out waiting for {what}");
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn read_env_file(env_dir: &Path) -> BTreeMap<String, String> {
    let path = env_dir.join("env.txt");
    let text = wait_for(
        Duration::from_secs(10),
        || {
            std::fs::read_to_string(&path)
                .ok()
                .filter(|t| t.contains("BASAKA_HOOK_TOKEN"))
        },
        "fake agent env dump",
    )
    .await;
    let mut map = BTreeMap::new();
    for line in text.lines() {
        if let Some((key, value)) = line.split_once('=') {
            map.insert(key.to_string(), value.to_string());
        }
    }
    map
}

fn events_all(manager: &RunManager) -> Vec<EventEnvelope> {
    manager.store().events_since(0, 10_000).unwrap()
}

fn event_types(events: &[EventEnvelope]) -> Vec<&'static str> {
    events
        .iter()
        .map(|event| event.payload.event_type())
        .collect()
}

#[tokio::test]
async fn hook_state_transitions_resume_and_event_ordering() {
    let h = harness(
        "states",
        &[("FAKE_AGENT_MODE", "interactive")],
        |config, _| {
            config.stop_grace = Duration::from_millis(400);
            config.transcript_poll_interval = None;
        },
    );
    let manager = &h.manager;
    let conversation = manager
        .create_conversation(ConversationKind::Top, None, Some("claude"), None)
        .unwrap();
    assert_eq!(conversation.state, ConversationState::Active);
    assert_eq!(conversation.provider_session_id, None);
    assert_eq!(conversation.provider_id, "claude");

    let run = manager.start_run(&conversation.id).await.unwrap();
    assert_eq!(run.state, RunState::Running);
    assert_eq!(run.observation, ObservationLevel::FullHook);
    assert!(run.pid.is_some());
    assert!(run.started_at.is_some());

    let env = read_env_file(&h.env_dir).await;
    assert_eq!(
        env.get("BASAKA_HOOK_URL").map(String::as_str),
        Some("http://127.0.0.1:9/hook")
    );
    let token = env.get("BASAKA_HOOK_TOKEN").unwrap().clone();
    assert_eq!(token.len(), 64);

    // Attach replays output and reports live state.
    let attached = wait_for(
        Duration::from_secs(10),
        || {
            let attached = manager.attach(&run.id).ok()?;
            attached
                .output
                .contains("FAKE-AGENT-READY")
                .then_some(attached)
        },
        "attach output",
    )
    .await;
    assert!(attached.live);
    assert_eq!(attached.state, RunState::Running);
    assert_eq!(attached.cols, 80);

    // Invalid token and payload are rejected.
    assert_eq!(
        manager
            .ingest_hook("wrong-token", SESSION_START_STARTUP)
            .unwrap_err(),
        HookIngestError::Unauthorized
    );
    assert!(matches!(
        manager.ingest_hook(&token, "not json").unwrap_err(),
        HookIngestError::InvalidPayload(_)
    ));

    // Hook signals drive state transitions and session binding.
    let ack = manager.ingest_hook(&token, SESSION_START_STARTUP).unwrap();
    assert_eq!(ack.run_id, run.id);
    assert_eq!(ack.accepted_signals, 1);
    let conversation_now = manager.get_conversation(&conversation.id).unwrap().unwrap();
    assert_eq!(
        conversation_now.provider_session_id.as_deref(),
        Some(FIXTURE_SESSION_ID)
    );
    assert_eq!(
        manager.get_run(&run.id).unwrap().unwrap().state,
        RunState::WaitingForInput
    );

    assert_eq!(
        manager
            .ingest_hook(&token, USER_PROMPT_SUBMIT)
            .unwrap()
            .accepted_signals,
        1
    );
    assert_eq!(
        manager.get_run(&run.id).unwrap().unwrap().state,
        RunState::Running
    );
    // Tool hooks keep Running without emitting duplicate state events.
    let before_tool_events = events_all(manager).len();
    manager.ingest_hook(&token, PRE_TOOL_USE_WRITE).unwrap();
    assert_eq!(events_all(manager).len(), before_tool_events);

    manager.ingest_hook(&token, STOP).unwrap();
    assert_eq!(
        manager.get_run(&run.id).unwrap().unwrap().state,
        RunState::NeedsReview
    );
    manager.ingest_hook(&token, SESSION_END_OTHER).unwrap();
    assert_eq!(
        manager.get_run(&run.id).unwrap().unwrap().state,
        RunState::NeedsReview
    );

    let finished = manager.stop_run(&run.id).await.unwrap();
    assert_eq!(finished.state, RunState::Completed);
    assert!(finished.ended_at.is_some());
    assert_eq!(
        manager
            .get_conversation(&conversation.id)
            .unwrap()
            .unwrap()
            .state,
        ConversationState::Idle
    );
    let attached_after = manager.attach(&run.id).unwrap();
    assert!(!attached_after.live);
    assert!(attached_after.output.contains("FAKE-AGENT-READY"));

    // Bound session is listed.
    let sessions = manager.list_sessions(Some(&conversation.id)).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].provider_session_id, FIXTURE_SESSION_ID);
    assert!(sessions[0].resumable);

    // Resume reuses the stored provider session id and emits session.resumed.
    let resumed = manager.start_run(&conversation.id).await.unwrap();
    assert_ne!(resumed.id, run.id);
    assert_eq!(resumed.state, RunState::Running);
    let args_text = wait_for(
        Duration::from_secs(10),
        || {
            std::fs::read_to_string(&h.args_file)
                .ok()
                .filter(|text| text.contains("--resume"))
        },
        "resume args",
    )
    .await;
    assert!(args_text.contains("--resume"));
    assert!(args_text.contains(FIXTURE_SESSION_ID));
    assert!(!args_text.contains("--session-id"));

    let resumed_events = events_all(manager);
    assert!(resumed_events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionResumed(payload)
            if payload.conversation_id == conversation.id
                && payload.provider_session_id == FIXTURE_SESSION_ID
                && payload.run_id == resumed.id
    )));
    manager.stop_run(&resumed.id).await.unwrap();

    // Event ordering: seq strictly increases and covers the expected types.
    let all = events_all(manager);
    let seqs: Vec<i64> = all.iter().map(|event| event.seq).collect();
    assert!(
        seqs.windows(2).all(|pair| pair[0] < pair[1]),
        "seq must strictly increase"
    );
    let types = event_types(&all);
    for expected in [
        "conversation.created",
        "conversation.state_changed",
        "run.created",
        "run.started",
        "agent.started",
        "run.state_changed",
        "run.exited",
        "agent.exited",
        "session.bound",
        "session.resumed",
    ] {
        assert!(
            types.contains(&expected),
            "missing event {expected} in {types:?}"
        );
    }
    let states: Vec<RunState> = all
        .iter()
        .filter_map(|event| match &event.payload {
            EventPayload::RunStateChanged(payload) if payload.run_id == run.id => {
                Some(payload.state)
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        states,
        vec![
            RunState::Starting,
            RunState::Running,
            RunState::WaitingForInput,
            RunState::Running,
            RunState::NeedsReview,
            RunState::Completed,
        ]
    );

    // Archive moves Idle -> Archived and blocks further runs.
    let archived = manager.archive_conversation(&conversation.id).unwrap();
    assert_eq!(archived.state, ConversationState::Archived);
    assert!(manager.start_run(&conversation.id).await.is_err());
    assert_eq!(manager.list_conversations().unwrap().len(), 1);
}

#[tokio::test]
async fn token_env_isolation_config_dir_and_no_secrets_in_events() {
    let h = harness(
        "secrets",
        &[("FAKE_AGENT_MODE", "interactive")],
        |config, _| {
            config.stop_grace = Duration::from_millis(400);
            config.transcript_poll_interval = None;
        },
    );
    let manager = &h.manager;
    let conversation = manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let run = manager.start_run(&conversation.id).await.unwrap();
    let env = read_env_file(&h.env_dir).await;
    let hook_token = env.get("BASAKA_HOOK_TOKEN").unwrap().clone();
    assert_eq!(hook_token.len(), 64);
    assert_eq!(
        env.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str),
        Some(PROVIDER_TOKEN)
    );
    assert_eq!(
        env.get("ANTHROPIC_BASE_URL").map(String::as_str),
        Some("http://127.0.0.1:15721")
    );

    // Config dir is isolated under the temp Basaka home, per conversation.
    let expected_config_dir = h
        .home
        .join("conversations")
        .join(&conversation.id)
        .join("claude");
    let expected_config_dir_text = expected_config_dir.to_string_lossy().into_owned();
    assert_eq!(
        env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
        Some(expected_config_dir_text.as_str())
    );
    assert!(expected_config_dir.join("settings.json").is_file());
    assert!(expected_config_dir.join("basaka-hooks.json").is_file());
    assert!(expected_config_dir.join(".claude.json").is_file());
    let settings: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(expected_config_dir.join("settings.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(settings["env"]["ANTHROPIC_AUTH_TOKEN"], PROVIDER_TOKEN);
    assert!(settings.get("hooks").is_none());

    let hook_settings: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(expected_config_dir.join("basaka-hooks.json")).unwrap(),
    )
    .unwrap();
    assert!(hook_settings.get("env").is_none());
    assert_eq!(hook_settings["hooks"].as_object().unwrap().len(), 10);

    manager.stop_run(&run.id).await.unwrap();

    // Neither the provider token nor the hook token appears in events or the
    // state database files.
    let events = events_all(manager);
    let serialized = serde_json::to_string(&events).unwrap();
    assert!(!serialized.contains(PROVIDER_TOKEN));
    assert!(!serialized.contains(&hook_token));
    assert!(!serialized.contains("BASAKA_HOOK_TOKEN"));
    for entry in std::fs::read_dir(h.temp.path()).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with("state.db") {
            let bytes = std::fs::read(&path).unwrap();
            let text = String::from_utf8_lossy(&bytes);
            assert!(
                !text.contains(PROVIDER_TOKEN),
                "provider token leaked into {name}"
            );
            assert!(!text.contains(&hook_token), "hook token leaked into {name}");
        }
    }
    // The isolated config dir keeps the provider token only in settings.json.
    let hook_text = std::fs::read_to_string(expected_config_dir.join("basaka-hooks.json")).unwrap();
    assert!(!hook_text.contains(PROVIDER_TOKEN));
    assert!(!hook_text.contains(&hook_token));
    assert!(hook_text.contains("hook-forward"));
}

#[tokio::test]
async fn tree_state_uses_worktree_path_in_launch_and_attach_defaults() {
    // Sanity check: repo_root fallback worktree id is main; TOP conversation
    // with no worktree runs in repo_root.
    let h = harness("worktree", &[("FAKE_AGENT_MODE", "exit:0")], |config, _| {
        config.transcript_poll_interval = None;
    });
    let conversation = h
        .manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let run = h.manager.start_run(&conversation.id).await.unwrap();
    assert_eq!(run.worktree_id, "main");
    let args_text = wait_for(
        Duration::from_secs(10),
        || std::fs::read_to_string(&h.args_file).ok(),
        "args file",
    )
    .await;
    assert!(args_text.contains("--session-id"));
    // Wait for exit code 0 -> Completed.
    let done = wait_for(
        Duration::from_secs(10),
        || {
            let run = h.manager.get_run(&run.id).ok()??;
            (run.state == RunState::Completed).then_some(run)
        },
        "completed run",
    )
    .await;
    assert_eq!(done.exit_code, Some(0));
    assert!(done.ended_at.is_some());
    assert_eq!(
        h.manager
            .get_conversation(&conversation.id)
            .unwrap()
            .unwrap()
            .state,
        ConversationState::Idle
    );
}

#[tokio::test]
async fn nonzero_exit_marks_run_failed() {
    let h = harness("failed", &[("FAKE_AGENT_MODE", "exit:3")], |config, _| {
        config.transcript_poll_interval = None;
    });
    let conversation = h
        .manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let run = h.manager.start_run(&conversation.id).await.unwrap();
    let done = wait_for(
        Duration::from_secs(10),
        || {
            let run = h.manager.get_run(&run.id).ok()??;
            (!run.state.is_live()).then_some(run)
        },
        "failed run",
    )
    .await;
    assert_eq!(done.state, RunState::Failed);
    assert_eq!(done.exit_code, Some(3));
    let events = events_all(&h.manager);
    assert!(events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::RunExited(payload) if payload.run_id == run.id && payload.exit_code == Some(3)
    )));
}

#[tokio::test]
async fn spawn_failure_marks_run_failed_and_conversation_idle() {
    let h = harness(
        "spawnfail",
        &[("FAKE_AGENT_MODE", "interactive")],
        |config, _| {
            config.adapter = Arc::new(
                ClaudeAdapter::new()
                    .with_program("/definitely/not/a/real/agent-binary-xyz")
                    .with_user_settings_path(Path::new("/nonexistent/user-settings.json")),
            );
            config.transcript_poll_interval = None;
        },
    );
    let conversation = h
        .manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let err = h.manager.start_run(&conversation.id).await.unwrap_err();
    assert!(!err.to_string().contains(PROVIDER_TOKEN));
    let runs = h.manager.list_runs(Some(&conversation.id)).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].state, RunState::Failed);
    assert!(runs[0].pid.is_none());
    assert_eq!(
        h.manager
            .get_conversation(&conversation.id)
            .unwrap()
            .unwrap()
            .state,
        ConversationState::Idle
    );
    let events = events_all(&h.manager);
    assert!(!events
        .iter()
        .any(|event| matches!(event.payload, EventPayload::AgentStarted(_))));
}

#[tokio::test]
async fn degradation_is_tick_driven_with_injected_clock_and_recovers_on_hook() {
    let clock = Arc::new(ManualClock::new(
        chrono::DateTime::parse_from_rfc3339("2026-12-23T00:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc),
    ));
    let h = harness("degrade", &[("FAKE_AGENT_MODE", "sleep")], |config, _| {
        config.clock = Some(clock.clone());
        config.silence_threshold = Duration::from_secs(30);
        config.tick_interval = Duration::from_secs(3600);
        config.transcript_poll_interval = Some(Duration::from_millis(30));
        config.stop_grace = Duration::from_millis(200);
    });
    let manager = &h.manager;
    let conversation = manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let run = manager.start_run(&conversation.id).await.unwrap();
    let env = read_env_file(&h.env_dir).await;
    let token = env.get("BASAKA_HOOK_TOKEN").unwrap().clone();

    // No degradation before the threshold.
    clock.advance(Duration::from_secs(29));
    manager.tick_run(&run.id).unwrap();
    assert!(!events_all(manager)
        .iter()
        .any(|event| matches!(event.payload, EventPayload::SessionObservationDegraded(_))));

    clock.advance(Duration::from_secs(1));
    manager.tick_run(&run.id).unwrap();
    let degraded = events_all(manager);
    assert!(degraded.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionObservationDegraded(payload)
            if payload.run_id == run.id
                && payload.from == ObservationLevel::FullHook
                && payload.to == ObservationLevel::Transcript
                && payload.reason == "hook_silent"
    )));
    assert_eq!(
        manager.get_run(&run.id).unwrap().unwrap().observation,
        ObservationLevel::Transcript
    );

    // Repeated ticks do not re-emit degradation.
    manager.tick_run(&run.id).unwrap();
    let degraded_count = events_all(manager)
        .iter()
        .filter(|event| matches!(event.payload, EventPayload::SessionObservationDegraded(_)))
        .count();
    assert_eq!(degraded_count, 1);

    // A hook signal recovers FullHook and applies its state change.
    manager.ingest_hook(&token, USER_PROMPT_SUBMIT).unwrap();
    let events = events_all(manager);
    assert!(events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionObservationRecovered(payload)
            if payload.run_id == run.id
                && payload.from == ObservationLevel::Transcript
                && payload.to == ObservationLevel::FullHook
    )));
    assert_eq!(
        manager.get_run(&run.id).unwrap().unwrap().observation,
        ObservationLevel::FullHook
    );
    assert_eq!(
        manager.get_run(&run.id).unwrap().unwrap().state,
        RunState::Running
    );

    manager.stop_run(&run.id).await.unwrap();
}

#[tokio::test]
async fn background_tick_degrades_silent_hooks() {
    let h = harness("bg-tick", &[("FAKE_AGENT_MODE", "sleep")], |config, _| {
        config.silence_threshold = Duration::from_millis(80);
        config.tick_interval = Duration::from_millis(10);
        config.transcript_poll_interval = None;
        config.stop_grace = Duration::from_millis(200);
    });
    let conversation = h
        .manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let run = h.manager.start_run(&conversation.id).await.unwrap();
    let _env = read_env_file(&h.env_dir).await;
    let events = wait_for(
        Duration::from_secs(5),
        || {
            let events = events_all(&h.manager);
            events
                .iter()
                .any(|event| matches!(event.payload, EventPayload::SessionObservationDegraded(_)))
                .then_some(events)
        },
        "background degradation tick",
    )
    .await;
    assert!(events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionObservationDegraded(payload)
            if payload.run_id == run.id && payload.reason == "hook_silent"
    )));
    h.manager.stop_run(&run.id).await.unwrap();
}

#[tokio::test]
async fn transcript_fallback_binds_session_and_emits_state() {
    let h = harness(
        "transcript",
        &[("FAKE_AGENT_MODE", "sleep")],
        |config, _| {
            config.silence_threshold = Duration::from_millis(50);
            config.tick_interval = Duration::from_millis(10);
            config.transcript_poll_interval = Some(Duration::from_millis(25));
            config.stop_grace = Duration::from_millis(200);
        },
    );
    let manager = &h.manager;
    let conversation = manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let run = manager.start_run(&conversation.id).await.unwrap();
    let _env = read_env_file(&h.env_dir).await;

    let args_text = wait_for(
        Duration::from_secs(10),
        || std::fs::read_to_string(&h.args_file).ok(),
        "args file",
    )
    .await;
    let lines: Vec<&str> = args_text.lines().collect();
    let session_index = lines
        .iter()
        .position(|line| *line == "--session-id")
        .expect("--session-id in argv");
    let session_id = lines[session_index + 1].to_string();

    // Wait for hook silence degradation to Transcript.
    wait_for(
        Duration::from_secs(5),
        || {
            let events = events_all(manager);
            events
                .iter()
                .any(|event| {
                    matches!(
                        &event.payload,
                        EventPayload::SessionObservationDegraded(payload)
                            if payload.run_id == run.id
                                && payload.to == ObservationLevel::Transcript
                    )
                })
                .then_some(())
        },
        "degraded to transcript",
    )
    .await;

    // Write transcript records at the computed path.
    let slug = basaka_agent::cwd_slug(&h.repo_root.to_string_lossy());
    let transcript_path = h
        .home
        .join("conversations")
        .join(&conversation.id)
        .join("claude")
        .join("projects")
        .join(&slug)
        .join(format!("{session_id}.jsonl"));
    std::fs::create_dir_all(transcript_path.parent().unwrap()).unwrap();
    let records = [
        serde_json::json!({
            "type": "user",
            "sessionId": session_id,
            "uuid": "b2f082f9-a7c7-42ab-b773-d1d51b9d4a79",
            "timestamp": "2026-12-23T00:00:01Z",
            "cwd": h.repo_root.to_string_lossy(),
            "message": {"role": "user", "content": "hello"}
        })
        .to_string(),
        serde_json::json!({
            "type": "assistant",
            "sessionId": session_id,
            "uuid": "b2f082f9-a7c7-42ab-b773-d1d51b9d4a7a",
            "parentUuid": "b2f082f9-a7c7-42ab-b773-d1d51b9d4a79",
            "timestamp": "2026-12-23T00:00:02Z",
            "message": {
                "role": "assistant",
                "stop_reason": "end_turn",
                "content": [{"type": "text", "text": "DONE"}]
            }
        })
        .to_string(),
    ];
    std::fs::write(
        &transcript_path,
        format!("{}\n{}\n", records[0], records[1]),
    )
    .unwrap();

    let events =
        wait_for(
            Duration::from_secs(5),
            || {
                let events = events_all(manager);
                events
                .iter()
                .any(|event| matches!(
                    &event.payload,
                    EventPayload::RunStateChanged(payload)
                        if payload.run_id == run.id && payload.state == RunState::NeedsReview
                ))
                .then_some(events)
            },
            "transcript-derived needs_review",
        )
        .await;
    assert!(events.iter().any(|event| matches!(
        &event.payload,
        EventPayload::SessionBound(payload)
            if payload.conversation_id == conversation.id && payload.provider_session_id == session_id
    )));
    assert_eq!(
        manager.get_run(&run.id).unwrap().unwrap().state,
        RunState::NeedsReview
    );
    assert_eq!(
        manager.get_run(&run.id).unwrap().unwrap().observation,
        ObservationLevel::Transcript
    );
    h.manager.stop_run(&run.id).await.unwrap();
}

#[tokio::test]
async fn session_output_events_are_throttled() {
    let h = harness(
        "throttle",
        &[("FAKE_AGENT_MODE", "spam:1000")],
        |config, _| {
            config.transcript_poll_interval = None;
            config.stop_grace = Duration::from_millis(200);
        },
    );
    let conversation = h
        .manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let run = h.manager.start_run(&conversation.id).await.unwrap();
    let _env = read_env_file(&h.env_dir).await;

    // Let the 1s spam burst play out and flush a few times.
    wait_for(
        Duration::from_secs(10),
        || {
            let outputs: Vec<EventEnvelope> = events_all(&h.manager)
                .into_iter()
                .filter(|event| matches!(&event.payload, EventPayload::SessionOutput(_)))
                .collect();
            (outputs.len() >= 2).then_some(())
        },
        "session.output events",
    )
    .await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    h.manager.stop_run(&run.id).await.unwrap();

    let outputs: Vec<(i64, String)> = events_all(&h.manager)
        .into_iter()
        .filter_map(|event| match event.payload {
            EventPayload::SessionOutput(payload) if payload.run_id == run.id => {
                Some((event.ts.timestamp_millis(), payload.text_excerpt))
            }
            _ => None,
        })
        .collect();
    assert!(
        outputs.len() >= 2,
        "expected multiple throttled output events"
    );
    assert!(
        outputs.len() <= 7,
        "expected <= ~4/s throttling, got {} events",
        outputs.len()
    );
    assert!(outputs
        .iter()
        .any(|(_, excerpt)| excerpt.contains("spam-line")));
    for pair in outputs.windows(2) {
        let gap = pair[1].0 - pair[0].0;
        assert!(
            gap >= 180,
            "session.output events too close together: {gap}ms"
        );
    }
}

#[tokio::test]
async fn output_ring_truncation_is_reported_by_attach() {
    let h = harness("big", &[("FAKE_AGENT_MODE", "big:300000")], |config, _| {
        config.transcript_poll_interval = None;
        config.stop_grace = Duration::from_millis(200);
    });
    let conversation = h
        .manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let run = h.manager.start_run(&conversation.id).await.unwrap();
    let attached = wait_for(
        Duration::from_secs(15),
        || {
            let attached = h.manager.attach(&run.id).ok()?;
            (attached.truncated && attached.output.contains("BIG-DONE")).then_some(attached)
        },
        "big output truncation",
    )
    .await;
    assert!(attached.live);
    assert_eq!(attached.output.len(), OUTPUT_RING_BYTES);
    h.manager.stop_run(&run.id).await.unwrap();
}

#[tokio::test]
async fn unicode_spam_over_pending_cap_completes_without_panic() {
    let h = harness("unicode", &[], |config, _| {
        config.output_throttle = Duration::from_secs(5);
        config.transcript_poll_interval = None;
        config.tick_interval = Duration::from_secs(3600);
        config.stop_grace = Duration::from_millis(200);
    });
    let manager = &h.manager;
    let conversation = manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let run = manager.start_run(&conversation.id).await.unwrap();
    wait_for(
        Duration::from_secs(10),
        || {
            let attached = manager.attach(&run.id).ok()?;
            attached.output.contains("FAKE-AGENT-READY").then_some(())
        },
        "agent ready",
    )
    .await;

    manager.input(&run.id, "unicode", true).unwrap();
    wait_for(
        Duration::from_secs(15),
        || {
            let attached = manager.attach(&run.id).ok()?;
            attached.output.contains("UNICODE-DONE").then_some(())
        },
        "unicode spam output",
    )
    .await;
    manager.input(&run.id, "quit", true).unwrap();
    let done = wait_for(
        Duration::from_secs(10),
        || {
            let run = manager.get_run(&run.id).ok()??;
            (!run.state.is_live()).then_some(run)
        },
        "unicode run exit",
    )
    .await;
    assert_eq!(done.state, RunState::Completed);
    assert_eq!(done.exit_code, Some(0));
    let events = events_all(manager);
    assert!(events
        .iter()
        .any(|event| matches!(&event.payload, EventPayload::RunExited(p) if p.run_id == run.id)));
    assert!(events
        .iter()
        .any(|event| matches!(&event.payload, EventPayload::AgentExited(p) if p.run_id == run.id)));

    // Clean exit binds the pre-assigned session id as a fallback.
    let args_text = wait_for(
        Duration::from_secs(10),
        || std::fs::read_to_string(&h.args_file).ok(),
        "args file",
    )
    .await;
    let lines: Vec<&str> = args_text.lines().collect();
    let idx = lines
        .iter()
        .position(|line| *line == "--session-id")
        .expect("--session-id in argv");
    let session_id = lines[idx + 1];
    assert_eq!(
        manager
            .get_conversation(&conversation.id)
            .unwrap()
            .unwrap()
            .provider_session_id
            .as_deref(),
        Some(session_id)
    );
}

#[tokio::test]
async fn failed_run_does_not_bind_session_and_next_run_uses_new_session_id() {
    let h = harness(
        "failed-bind",
        &[("FAKE_AGENT_MODE", "exit:5")],
        |config, _| {
            config.transcript_poll_interval = None;
            config.stop_grace = Duration::from_millis(200);
        },
    );
    let manager = &h.manager;
    let conversation = manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let first = manager.start_run(&conversation.id).await.unwrap();
    let first_done = wait_for(
        Duration::from_secs(10),
        || {
            let run = manager.get_run(&first.id).ok()??;
            (!run.state.is_live()).then_some(run)
        },
        "first failed run",
    )
    .await;
    assert_eq!(first_done.state, RunState::Failed);
    assert!(manager
        .list_sessions(Some(&conversation.id))
        .unwrap()
        .is_empty());
    assert_eq!(
        manager
            .get_conversation(&conversation.id)
            .unwrap()
            .unwrap()
            .provider_session_id,
        None
    );
    assert!(!events_all(manager)
        .iter()
        .any(|event| matches!(&event.payload, EventPayload::SessionBound(_))));

    let args1 = wait_for(
        Duration::from_secs(10),
        || std::fs::read_to_string(&h.args_file).ok(),
        "first args file",
    )
    .await;
    assert!(args1.contains("--session-id"));
    let first_session = args1
        .lines()
        .skip_while(|line| *line != "--session-id")
        .nth(1)
        .unwrap()
        .to_string();
    std::fs::remove_file(&h.args_file).unwrap();

    let second = manager.start_run(&conversation.id).await.unwrap();
    assert_ne!(second.id, first.id);
    let args2 = wait_for(
        Duration::from_secs(10),
        || std::fs::read_to_string(&h.args_file).ok(),
        "second args file",
    )
    .await;
    assert!(args2.contains("--session-id"));
    assert!(!args2.contains("--resume"));
    let second_session = args2
        .lines()
        .skip_while(|line| *line != "--session-id")
        .nth(1)
        .unwrap()
        .to_string();
    assert_ne!(first_session, second_session);

    wait_for(
        Duration::from_secs(10),
        || {
            let run = manager.get_run(&second.id).ok()??;
            (!run.state.is_live()).then_some(())
        },
        "second failed run",
    )
    .await;
}

#[tokio::test]
async fn conversation_profile_survives_projection_rebuild() {
    let h = harness("profile-rebuild", &[], |config, _| {
        config.transcript_poll_interval = None;
        config.stop_grace = Duration::from_millis(200);
        let mut profile = config.profiles.get("claude-default").unwrap().clone();
        profile.id = "custom-profile".into();
        profile.env.insert(
            "ANTHROPIC_DEFAULT_SONNET_MODEL".to_string(),
            "custom-model".to_string(),
        );
        config
            .profiles
            .insert("custom-profile".to_string(), profile);
    });
    let manager = &h.manager;
    let conversation = manager
        .create_conversation(ConversationKind::Top, None, None, Some("custom-profile"))
        .unwrap();
    let created = events_all(manager)
        .into_iter()
        .find_map(|event| match event.payload {
            EventPayload::ConversationCreated(payload) => Some(payload),
            _ => None,
        })
        .expect("conversation.created event");
    assert_eq!(created.profile_id.as_deref(), Some("custom-profile"));

    manager.store().rebuild().unwrap();
    let rebuilt = manager.get_conversation(&conversation.id).unwrap().unwrap();
    assert_eq!(rebuilt.id, conversation.id);

    let run = manager.start_run(&conversation.id).await.unwrap();
    let env = read_env_file(&h.env_dir).await;
    assert_eq!(
        env.get("ANTHROPIC_DEFAULT_SONNET_MODEL")
            .map(String::as_str),
        Some("custom-model")
    );
    manager.stop_run(&run.id).await.unwrap();
}

async fn serve_hook_once(listener: tokio::net::TcpListener, manager: RunManager) -> u16 {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (mut socket, _) = listener.accept().await.expect("accept hook connection");
    let mut buf = Vec::new();
    let mut tmp = [0u8; 1024];
    let header_end = loop {
        let n = socket.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            panic!("hook connection closed before headers");
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).into_owned();
    let mut content_length = 0usize;
    let mut token = String::new();
    for line in head.lines() {
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                content_length = value.trim().parse().unwrap_or(0);
            } else if name.eq_ignore_ascii_case("authorization") {
                token = value
                    .trim()
                    .strip_prefix("Bearer ")
                    .unwrap_or("")
                    .to_string();
            }
        }
    }
    while buf.len() < header_end + content_length {
        let n = socket.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    let body_end = (header_end + content_length).min(buf.len());
    let body = String::from_utf8_lossy(&buf[header_end..body_end]).into_owned();
    let (status, payload) = match manager.ingest_hook(&token, &body) {
        Ok(result) => (
            200,
            format!(
                "{{\"ok\":true,\"result\":{{\"run_id\":\"{}\",\"accepted_signals\":{}}}}}",
                result.run_id, result.accepted_signals
            ),
        ),
        Err(HookIngestError::Unauthorized) => (
            401,
            "{\"ok\":false,\"error\":{\"code\":\"UNAUTHORIZED\"}}".to_string(),
        ),
        Err(_) => (500, "{\"ok\":false}".to_string()),
    };
    let response = format!(
        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );
    let _ = socket.write_all(response.as_bytes()).await;
    let _ = socket.flush().await;
    status
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn early_hook_at_spawn_is_accepted_and_binds_session() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let status_path = std::env::temp_dir().join(format!(
        "basaka-early-hook-{}-{}.txt",
        std::process::id(),
        uuid::Uuid::new_v4().simple()
    ));
    let status_str = status_path.to_string_lossy().into_owned();
    let h = harness(
        "early-hook",
        &[
            ("FAKE_AGENT_MODE", "hook-on-start"),
            ("FAKE_AGENT_HOOK_STATUS_FILE", &status_str),
        ],
        |config, _| {
            config.initial_hook_base_url = Some(format!("http://127.0.0.1:{}/hook", addr.port()));
            // Widen the post-spawn / pre-insert window so the child's hook
            // deterministically arrives while run.start is still in progress.
            config.startup_delay = Some(Duration::from_millis(800));
            config.transcript_poll_interval = None;
            config.tick_interval = Duration::from_secs(3600);
            config.stop_grace = Duration::from_millis(200);
        },
    );
    let manager = h.manager.clone();
    let hook_server = tokio::spawn(serve_hook_once(listener, manager));
    let conversation = h
        .manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let run = h.manager.start_run(&conversation.id).await.unwrap();
    assert_eq!(run.state, RunState::Running);

    let status_text = wait_for(
        Duration::from_secs(10),
        || {
            std::fs::read_to_string(&status_path)
                .ok()
                .filter(|text| !text.trim().is_empty())
        },
        "early hook status file",
    )
    .await;
    assert_eq!(status_text.trim(), "200", "early hook was not accepted");
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), hook_server)
            .await
            .expect("hook server timeout")
            .unwrap(),
        200
    );
    let _ = std::fs::remove_file(&status_path);

    let done = wait_for(
        Duration::from_secs(10),
        || {
            let run = h.manager.get_run(&run.id).ok()??;
            (run.state == RunState::WaitingForInput).then_some(run)
        },
        "waiting_for_input after early hook",
    )
    .await;
    assert_eq!(done.state, RunState::WaitingForInput);
    assert_eq!(
        h.manager
            .get_conversation(&conversation.id)
            .unwrap()
            .unwrap()
            .provider_session_id
            .as_deref(),
        Some(FIXTURE_SESSION_ID)
    );
    let sessions = h.manager.list_sessions(Some(&conversation.id)).unwrap();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].provider_session_id, FIXTURE_SESSION_ID);

    // Startup events precede the hook-driven transition.
    let events = events_all(&h.manager);
    let running_idx = events.iter().position(|event| {
        matches!(
            &event.payload,
            EventPayload::RunStateChanged(p)
                if p.run_id == run.id && p.state == RunState::Running
        )
    });
    let waiting_idx = events.iter().position(|event| {
        matches!(
            &event.payload,
            EventPayload::RunStateChanged(p)
                if p.run_id == run.id && p.state == RunState::WaitingForInput
        )
    });
    let running_idx = running_idx.expect("running transition");
    let waiting_idx = waiting_idx.expect("waiting transition");
    assert!(running_idx < waiting_idx);
    assert!(events.iter().any(
        |event| matches!(&event.payload, EventPayload::AgentStarted(p) if p.run_id == run.id)
    ));

    h.manager.stop_run(&run.id).await.unwrap();
}

#[tokio::test]
async fn previous_run_hook_token_is_rejected_and_does_not_bind_next_run() {
    let h = harness("token-stale", &[], |config, _| {
        config.transcript_poll_interval = None;
        config.stop_grace = Duration::from_millis(200);
    });
    let manager = &h.manager;
    let conversation_a = manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let run_a = manager.start_run(&conversation_a.id).await.unwrap();
    let env_a = read_env_file(&h.env_dir).await;
    let token_a = env_a.get("BASAKA_HOOK_TOKEN").unwrap().clone();
    manager.stop_run(&run_a.id).await.unwrap();

    let conversation_b = manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let run_b = manager.start_run(&conversation_b.id).await.unwrap();
    let env_b = wait_for(
        Duration::from_secs(10),
        || {
            let text = std::fs::read_to_string(h.env_dir.join("env.txt")).ok()?;
            if !text.contains("BASAKA_HOOK_TOKEN") {
                return None;
            }
            let mut map = BTreeMap::new();
            for line in text.lines() {
                if let Some((key, value)) = line.split_once('=') {
                    map.insert(key.to_string(), value.to_string());
                }
            }
            (map.get("BASAKA_HOOK_TOKEN").map(String::as_str) != Some(token_a.as_str()))
                .then_some(map)
        },
        "second hook token",
    )
    .await;
    let token_b = env_b.get("BASAKA_HOOK_TOKEN").unwrap().clone();
    assert_ne!(token_a, token_b);

    assert_eq!(
        manager
            .ingest_hook(&token_a, SESSION_START_STARTUP)
            .unwrap_err(),
        HookIngestError::Unauthorized
    );
    assert_eq!(
        manager
            .get_conversation(&conversation_b.id)
            .unwrap()
            .unwrap()
            .provider_session_id,
        None
    );

    let ack = manager
        .ingest_hook(&token_b, SESSION_START_STARTUP)
        .unwrap();
    assert_eq!(ack.run_id, run_b.id);
    assert_eq!(
        manager
            .get_conversation(&conversation_b.id)
            .unwrap()
            .unwrap()
            .provider_session_id
            .as_deref(),
        Some(FIXTURE_SESSION_ID)
    );
    manager.stop_run(&run_b.id).await.unwrap();
}

#[tokio::test]
async fn hooks_unavailable_emits_initial_degraded() {
    let h = harness("hooks-unavailable", &[], |config, _| {
        config.initial_hook_base_url = None;
        config.transcript_poll_interval = None;
        config.tick_interval = Duration::from_secs(3600);
        config.stop_grace = Duration::from_millis(200);
    });
    let manager = &h.manager;
    let conversation = manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let run = manager.start_run(&conversation.id).await.unwrap();
    let degraded = events_all(manager)
        .into_iter()
        .find_map(|event| match event.payload {
            EventPayload::SessionObservationDegraded(payload) if payload.run_id == run.id => {
                Some(payload)
            }
            _ => None,
        })
        .expect("initial degraded event");
    assert_eq!(degraded.from, ObservationLevel::FullHook);
    assert_eq!(degraded.reason, "hooks_unavailable");
    assert_ne!(degraded.to, ObservationLevel::FullHook);
    assert_eq!(run.observation, degraded.to);
    assert_eq!(
        manager.get_run(&run.id).unwrap().unwrap().observation,
        degraded.to
    );
    manager.stop_run(&run.id).await.unwrap();
}

#[tokio::test]
async fn default_silence_threshold_is_two_minutes() {
    assert_eq!(DEFAULT_SILENCE_THRESHOLD, Duration::from_secs(120));
}

fn snapshot_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, out);
            } else {
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

fn shared_dir_for(repo_root: &Path) -> PathBuf {
    repo_root.parent().unwrap().join("user-claude")
}

fn prepare_shared_dir(shared: &Path) {
    std::fs::create_dir_all(shared).unwrap();
    std::fs::write(
        shared.join("settings.json"),
        serde_json::to_vec_pretty(&serde_json::json!({
            "env": {"ANTHROPIC_AUTH_TOKEN": "existing-user-token"},
            "theme": "dark"
        }))
        .unwrap(),
    )
    .unwrap();
}

#[tokio::test]
async fn user_config_dir_drives_provider_env_without_adapter_settings_override() {
    let h = harness(
        "user-config-dir",
        &[("FAKE_AGENT_MODE", "interactive")],
        |config, repo_root| {
            let user_dir = repo_root.parent().unwrap().join("custom-user-claude");
            std::fs::create_dir_all(&user_dir).unwrap();
            std::fs::write(
                user_dir.join("settings.json"),
                serde_json::to_vec_pretty(&serde_json::json!({
                    "env": {"ANTHROPIC_AUTH_TOKEN": "user-config-dir-token"}
                }))
                .unwrap(),
            )
            .unwrap();
            config.adapter = Arc::new(ClaudeAdapter::new().with_program(FIXTURE_AGENT));
            config.user_config_dir = Some(user_dir);
            config.transcript_poll_interval = None;
            config.stop_grace = Duration::from_millis(300);
        },
    );
    let manager = &h.manager;
    let conversation = manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let run = manager.start_run(&conversation.id).await.unwrap();
    let env = read_env_file(&h.env_dir).await;
    assert_eq!(
        env.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str),
        Some("user-config-dir-token")
    );
    let isolated_settings = h
        .home
        .join("conversations")
        .join(&conversation.id)
        .join("claude")
        .join("settings.json");
    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(isolated_settings).unwrap()).unwrap();
    assert_eq!(
        settings["env"]["ANTHROPIC_AUTH_TOKEN"],
        "user-config-dir-token"
    );
    manager.stop_run(&run.id).await.unwrap();
}

#[tokio::test]
async fn shared_isolation_config_flag_never_writes_user_config_dir() {
    let h = harness(
        "shared-config",
        &[("FAKE_AGENT_MODE", "interactive")],
        |config, repo_root| {
            let shared = shared_dir_for(repo_root);
            prepare_shared_dir(&shared);
            config.isolation = IsolationMode::Shared;
            config.user_config_dir = Some(shared);
            config.transcript_poll_interval = None;
            config.stop_grace = Duration::from_millis(300);
        },
    );
    let manager = &h.manager;
    let shared = shared_dir_for(&h.repo_root);
    let before = snapshot_tree(&shared);

    let conversation = manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let run = manager.start_run(&conversation.id).await.unwrap();
    let env = read_env_file(&h.env_dir).await;
    assert_eq!(
        env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
        Some(shared.to_string_lossy().as_ref())
    );
    let scratch = h
        .home
        .join("conversations")
        .join(&conversation.id)
        .join("claude");
    assert!(scratch.join("basaka-hooks.json").is_file());
    assert_eq!(snapshot_tree(&shared), before);
    assert!(!shared.join(".claude.json").exists());
    assert!(!shared.join("basaka-hooks.json").exists());
    assert!(!scratch.join("settings.json").exists());

    // Shared memory lives in the user area: no baseline/diff/apply/import.
    let changes = manager.memory_list_changes(&conversation.id).unwrap();
    assert_eq!(changes.isolation, IsolationMode::Shared);
    assert!(changes.changed.is_empty());
    assert!(manager
        .memory_apply_to_user(&conversation.id, &["MEMORY.md".to_string()], false)
        .is_err());
    assert!(manager
        .import_plan(
            &conversation.id,
            None,
            &basaka_engine::ImportOptions::default()
        )
        .is_err());
    assert!(!h
        .home
        .join("conversations")
        .join(&conversation.id)
        .join("memory-baseline.json")
        .exists());

    manager.stop_run(&run.id).await.unwrap();
    assert_eq!(snapshot_tree(&shared), before);
}

#[tokio::test]
async fn shared_isolation_profile_flag_overrides_isolated_config() {
    let h = harness(
        "shared-profile",
        &[("FAKE_AGENT_MODE", "interactive")],
        |config, repo_root| {
            let shared = shared_dir_for(repo_root);
            prepare_shared_dir(&shared);
            config.user_config_dir = Some(shared);
            config.isolation = IsolationMode::Isolated;
            config.profiles.get_mut("claude-default").unwrap().isolation =
                Some(IsolationMode::Shared);
            config.transcript_poll_interval = None;
            config.stop_grace = Duration::from_millis(300);
        },
    );
    let manager = &h.manager;
    let shared = shared_dir_for(&h.repo_root);
    let before = snapshot_tree(&shared);
    let conversation = manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    assert_eq!(
        manager.conversation_isolation(&conversation.id).unwrap(),
        IsolationMode::Shared
    );
    let run = manager.start_run(&conversation.id).await.unwrap();
    let env = read_env_file(&h.env_dir).await;
    assert_eq!(
        env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
        Some(shared.to_string_lossy().as_ref())
    );
    assert_eq!(snapshot_tree(&shared), before);
    manager.stop_run(&run.id).await.unwrap();
}

#[tokio::test]
async fn memory_baseline_event_list_and_apply_to_user() {
    let h = harness(
        "memory",
        &[("FAKE_AGENT_MODE", "interactive")],
        |config, repo_root| {
            let user_claude = repo_root.parent().unwrap().join("user-claude");
            std::fs::create_dir_all(&user_claude).unwrap();
            config.user_config_dir = Some(user_claude);
            config.transcript_poll_interval = None;
            config.stop_grace = Duration::from_millis(300);
        },
    );
    let manager = &h.manager;
    let user_claude = shared_dir_for(&h.repo_root);
    let conversation = manager
        .create_conversation(ConversationKind::Top, None, None, None)
        .unwrap();
    let slug = basaka_agent::cwd_slug(&h.repo_root.to_string_lossy());
    let config_dir = h
        .home
        .join("conversations")
        .join(&conversation.id)
        .join("claude");
    let memory_dir = config_dir.join("projects").join(&slug).join("memory");
    std::fs::create_dir_all(&memory_dir).unwrap();
    std::fs::write(memory_dir.join("pending.md"), "memory body").unwrap();
    assert!(
        manager
            .memory_list_changes(&conversation.id)
            .unwrap()
            .changed
            .len()
            == 1
    );

    let run = manager.start_run(&conversation.id).await.unwrap();
    let _env = read_env_file(&h.env_dir).await;
    manager.stop_run(&run.id).await.unwrap();

    let events = events_all(manager);
    let memory_event = events
        .iter()
        .find_map(|event| match &event.payload {
            EventPayload::MemoryChanged(payload) if payload.conversation_id == conversation.id => {
                Some(payload)
            }
            _ => None,
        })
        .expect("memory.changed event on run end");
    assert_eq!(memory_event.changes.len(), 1);
    assert_eq!(memory_event.changes[0].path, "pending.md");
    assert_eq!(memory_event.changes[0].kind, MemoryChangeKind::Added);
    let event_json = serde_json::to_string(&events).unwrap();
    assert!(!event_json.contains("memory body"));

    let changes = manager.memory_list_changes(&conversation.id).unwrap();
    assert_eq!(changes.isolation, IsolationMode::Isolated);
    assert_eq!(changes.slug, slug);
    assert_eq!(changes.changed.len(), 1);
    assert_eq!(changes.changed[0].path, "pending.md");

    let paths = vec!["pending.md".to_string()];
    let dry = manager
        .memory_apply_to_user(&conversation.id, &paths, false)
        .unwrap();
    assert!(dry.dry_run);
    assert!(!dry.applied);
    assert_eq!(dry.files.len(), 1);
    assert_eq!(dry.remaining.len(), 1);
    let user_file = user_claude
        .join("projects")
        .join(&slug)
        .join("memory")
        .join("pending.md");
    assert!(!user_file.exists());

    let applied = manager
        .memory_apply_to_user(&conversation.id, &paths, true)
        .unwrap();
    assert!(applied.applied);
    assert!(!applied.dry_run);
    assert!(applied.remaining.is_empty());
    assert_eq!(std::fs::read_to_string(&user_file).unwrap(), "memory body");
    assert!(manager
        .memory_list_changes(&conversation.id)
        .unwrap()
        .changed
        .is_empty());
    assert!(manager
        .memory_apply_to_user(&conversation.id, &paths, false)
        .is_err());
}
