//! Claude Code provider adapter: detection, launch planning, hook config,
//! hook envelope parsing, and transcript parsing.

pub mod detect;
pub mod hash;
pub mod hooks;
pub mod launch;
pub mod transcript;

use std::path::PathBuf;

use basaka_core::agent::AgentProfile;
use basaka_core::error::BasakaError;

use crate::adapter::{AgentAdapter, AgentCapabilities, AgentDetect, LaunchContext, LaunchPlan};

pub use detect::{detect_program, parse_version};
pub use hash::sha256_hex;
pub use hooks::{
    build_hook_settings, hook_event_to_signals, parse_hook_envelope, tool_input_digest,
    validate_hook_command, HookEnvelope, HookEventName, HookPayload, PermissionRequestPayload,
    PostToolUseFailurePayload, PostToolUsePayload, PreToolUsePayload, SessionEndPayload,
    SessionStartPayload, StopPayload, SubagentStartPayload, SubagentStopPayload,
    UserPromptSubmitPayload, RELIABLE_HOOK_EVENTS,
};
pub use launch::{
    claude_config_path_key, default_user_settings_path, ensure_trust_seed, read_provider_env,
    write_provider_settings, ProviderEnv, CLAUDE_BIN_ENV, CLAUDE_CONFIG_DIR_ENV, CLAUDE_JSON_FILE,
    HOOK_SETTINGS_FILE, NESTED_CLAUDE_ENV_REMOVED, SETTINGS_FILE, USER_CLAUDE_SETTINGS_ENV,
};
pub use transcript::{
    cwd_slug, find_session_file, find_session_file_for_cwd, find_subagent_files,
    parse_transcript_jsonl, parse_transcript_line, parse_transcript_value, projects_dir,
    session_project_dir, subagent_dir, subagent_file_path, subagent_meta_path,
    transcript_records_to_signals, TranscriptContent, TranscriptRecord, TranscriptRecordKind,
    TranscriptTail, TRANSCRIPT_RECORD_WHITELIST,
};

pub const CLAUDE_ADAPTER_ID: &str = "claude";
pub const CLAUDE_DISPLAY_NAME: &str = "Claude Code";
pub const DEFAULT_CLAUDE_PROGRAM: &str = "claude";

/// Claude Code adapter.
///
/// Tests can override the executable and the user settings file without
/// touching the real `~/.claude/settings.json`.
#[derive(Debug, Clone, Default)]
pub struct ClaudeAdapter {
    program_override: Option<PathBuf>,
    user_settings_path: Option<PathBuf>,
}

impl ClaudeAdapter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_program(mut self, program: impl Into<PathBuf>) -> Self {
        self.program_override = Some(program.into());
        self
    }

    pub fn with_user_settings_path(mut self, path: impl Into<PathBuf>) -> Self {
        self.user_settings_path = Some(path.into());
        self
    }

    /// Program used when `profile.env["BASAKA_CLAUDE_BIN"]` is absent:
    /// explicit override > `BASAKA_CLAUDE_BIN` process env > `"claude"`.
    fn default_program(&self) -> PathBuf {
        if let Some(program) = &self.program_override {
            return program.clone();
        }
        if let Some(program) = std::env::var_os(CLAUDE_BIN_ENV).filter(|value| !value.is_empty()) {
            return PathBuf::from(program);
        }
        PathBuf::from(DEFAULT_CLAUDE_PROGRAM)
    }
}

impl AgentAdapter for ClaudeAdapter {
    fn id(&self) -> &'static str {
        CLAUDE_ADAPTER_ID
    }

    fn display_name(&self) -> &'static str {
        CLAUDE_DISPLAY_NAME
    }

    fn detect(&self) -> AgentDetect {
        detect_program(&self.default_program())
    }

    fn capabilities(&self) -> AgentCapabilities {
        AgentCapabilities {
            hooks: true,
            transcript: true,
            // OSC 0 titles exist but the probe advises against relying on
            // them for state; no PTY title parser is provided.
            pty_status: false,
            resume: true,
            session_id_preassign: true,
        }
    }

    fn build_launch(
        &self,
        profile: &AgentProfile,
        ctx: &LaunchContext,
    ) -> Result<LaunchPlan, BasakaError> {
        launch::build_claude_launch(
            &self.default_program(),
            self.user_settings_path.as_deref(),
            profile,
            ctx,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::HookWiring;
    use serde_json::Value;
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;
    use std::sync::atomic::{AtomicU64, Ordering};
    use uuid::Uuid;

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    const PROVIDER_TOKEN: &str = "placeholder-provider-token";
    const HOOK_TOKEN: &str = "placeholder-hook-token";

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let mut dir = std::env::temp_dir();
            dir.push(format!(
                "basaka-agent-claude-{name}-{}-{}",
                std::process::id(),
                TEMP_COUNTER.fetch_add(1, Ordering::SeqCst)
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn write_fake_user_settings(dir: &Path) -> PathBuf {
        let path = dir.join("user-settings.json");
        let body = serde_json::json!({
            "env": {
                "ANTHROPIC_AUTH_TOKEN": PROVIDER_TOKEN,
                "ANTHROPIC_BASE_URL": "http://127.0.0.1:15721",
                "ANTHROPIC_DEFAULT_SONNET_MODEL": "deepseek-flash",
                "ENABLE_TOOL_SEARCH": "true",
                "NUMERIC_ENTRY_IGNORED": 42,
                "BOOL_ENTRY_IGNORED": true
            },
            "hooks": {
                "Stop": [{"hooks": [{"type": "command", "command": "user-personal-hook"}]}]
            },
            "theme": "dark"
        });
        fs::write(&path, serde_json::to_vec_pretty(&body).unwrap()).unwrap();
        path
    }

    fn profile() -> AgentProfile {
        let mut env = BTreeMap::new();
        env.insert("PROFILE_VAR".into(), "profile-value".into());
        AgentProfile {
            id: "claude-default".into(),
            provider_id: "claude".into(),
            model: None,
            extra_args: vec!["--verbose".into()],
            env,
            isolation: None,
        }
    }

    fn hook_wiring(command: &str) -> HookWiring {
        let mut env = BTreeMap::new();
        env.insert(
            "BASAKA_HOOK_URL".into(),
            "http://127.0.0.1:20000/hook".into(),
        );
        env.insert("BASAKA_HOOK_TOKEN".into(), HOOK_TOKEN.into());
        HookWiring {
            command: command.to_string(),
            env,
            shim_dir: None,
        }
    }

    fn context(
        root: &Path,
        resume_session_id: Option<&str>,
        new_session_id: Option<&str>,
        hook: Option<HookWiring>,
    ) -> LaunchContext {
        LaunchContext {
            worktree_path: root.join("worktree"),
            config_dir: root.join("config"),
            conversation_id: "conv-1".into(),
            resume_session_id: resume_session_id.map(str::to_string),
            new_session_id: new_session_id.map(str::to_string),
            hook,
            isolation: basaka_core::agent::IsolationMode::Isolated,
            hook_settings_dir: None,
            user_config_dir: None,
        }
    }

    fn adapter(user_settings: &Path) -> ClaudeAdapter {
        ClaudeAdapter::new()
            .with_program("fake-claude")
            .with_user_settings_path(user_settings)
    }

    #[test]
    fn adapter_metadata_and_capabilities() {
        let adapter = ClaudeAdapter::new();
        assert_eq!(adapter.id(), "claude");
        assert_eq!(adapter.display_name(), "Claude Code");
        let caps = adapter.capabilities();
        assert!(caps.hooks);
        assert!(caps.transcript);
        assert!(caps.resume);
        assert!(caps.session_id_preassign);
        assert!(!caps.pty_status);

        let missing = TempDir::new("missing");
        let detect = ClaudeAdapter::new()
            .with_program(missing.path().join("no-such-claude"))
            .detect();
        assert!(!detect.installed);
        assert_eq!(detect.version, None);
    }

    #[test]
    fn build_launch_new_conversation_argv_env_and_files() {
        let temp = TempDir::new("new");
        let user_settings = write_fake_user_settings(temp.path());
        let adapter = adapter(&user_settings);
        let session_id = Uuid::new_v4().to_string();
        let ctx = context(
            temp.path(),
            None,
            Some(&session_id),
            Some(hook_wiring("basaka-hook hook-forward")),
        );
        let plan = adapter.build_launch(&profile(), &ctx).unwrap();

        assert_eq!(plan.program, PathBuf::from("fake-claude"));
        assert_eq!(plan.cwd, ctx.worktree_path);
        assert_eq!(plan.config_dir, Some(ctx.config_dir.clone()));
        assert_eq!(plan.session_id.as_deref(), Some(session_id.as_str()));

        let hook_settings_path = ctx
            .config_dir
            .join(HOOK_SETTINGS_FILE)
            .to_string_lossy()
            .into_owned();
        assert_eq!(
            plan.args,
            vec![
                "--session-id".to_string(),
                session_id.clone(),
                "--verbose".to_string(),
                "--settings".to_string(),
                hook_settings_path.clone(),
            ]
        );

        assert_eq!(
            plan.env.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str),
            Some(PROVIDER_TOKEN)
        );
        assert_eq!(
            plan.env.get("ANTHROPIC_BASE_URL").map(String::as_str),
            Some("http://127.0.0.1:15721")
        );
        assert_eq!(
            plan.env
                .get("ANTHROPIC_DEFAULT_SONNET_MODEL")
                .map(String::as_str),
            Some("deepseek-flash")
        );
        assert_eq!(
            plan.env.get("ENABLE_TOOL_SEARCH").map(String::as_str),
            Some("true")
        );
        assert!(!plan.env.contains_key("NUMERIC_ENTRY_IGNORED"));
        assert!(!plan.env.contains_key("BOOL_ENTRY_IGNORED"));
        assert_eq!(
            plan.env.get("PROFILE_VAR").map(String::as_str),
            Some("profile-value")
        );
        assert_eq!(
            plan.env.get("BASAKA_HOOK_URL").map(String::as_str),
            Some("http://127.0.0.1:20000/hook")
        );
        assert_eq!(
            plan.env.get("BASAKA_HOOK_TOKEN").map(String::as_str),
            Some(HOOK_TOKEN)
        );
        assert_eq!(
            plan.env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some(ctx.config_dir.to_string_lossy().as_ref())
        );
        assert_eq!(
            plan.env_removed,
            NESTED_CLAUDE_ENV_REMOVED
                .iter()
                .map(|name| name.to_string())
                .collect::<Vec<_>>()
        );
        assert!(plan.env_removed.contains(&"CLAUDECODE".to_string()));
        assert!(plan
            .env_removed
            .contains(&"CLAUDE_CODE_SESSION_ID".to_string()));

        // Provider env persisted only in the isolated config dir's settings.json.
        let settings: Value =
            serde_json::from_str(&fs::read_to_string(ctx.config_dir.join(SETTINGS_FILE)).unwrap())
                .unwrap();
        assert_eq!(
            settings["env"]["ANTHROPIC_AUTH_TOKEN"],
            Value::String(PROVIDER_TOKEN.into())
        );
        assert_eq!(settings["env"]["ENABLE_TOOL_SEARCH"], "true");
        assert!(settings["env"].get("NUMERIC_ENTRY_IGNORED").is_none());
        assert!(settings.get("hooks").is_none());

        // Hook settings file is hook-only (no env, no user hooks).
        let hook_settings: Value =
            serde_json::from_str(&fs::read_to_string(&hook_settings_path).unwrap()).unwrap();
        assert!(hook_settings.get("env").is_none());
        assert_eq!(hook_settings["hooks"].as_object().unwrap().len(), 10);
        assert_eq!(
            hook_settings["hooks"]["PreToolUse"][0]["matcher"],
            Value::String("*".into())
        );
        assert_eq!(
            hook_settings["hooks"]["Stop"][0]["hooks"][0]["command"],
            "basaka-hook hook-forward"
        );
        let hook_text = hook_settings.to_string();
        assert!(!hook_text.contains("user-personal-hook"));

        // Trust seed uses forward-slash project path keys.
        let claude_json: Value = serde_json::from_str(
            &fs::read_to_string(ctx.config_dir.join(CLAUDE_JSON_FILE)).unwrap(),
        )
        .unwrap();
        assert_eq!(claude_json["hasCompletedOnboarding"], Value::Bool(true));
        let key = claude_config_path_key(&ctx.worktree_path);
        assert!(!key.contains('\\'));
        assert_eq!(
            claude_json["projects"][&key]["hasTrustDialogAccepted"],
            Value::Bool(true)
        );
    }

    #[test]
    fn build_launch_resume_prefers_resume_and_omits_session_id() {
        let temp = TempDir::new("resume");
        let user_settings = write_fake_user_settings(temp.path());
        let adapter = adapter(&user_settings);
        let resume_id = "cb7fc384-58f0-47a3-8b0b-db6c122832a3";
        let other_new = Uuid::new_v4().to_string();
        let ctx = context(
            temp.path(),
            Some(resume_id),
            Some(&other_new),
            Some(hook_wiring("basaka-hook hook-forward")),
        );
        let plan = adapter.build_launch(&profile(), &ctx).unwrap();
        assert_eq!(plan.session_id.as_deref(), Some(resume_id));
        assert_eq!(plan.args[0], "--resume");
        assert_eq!(plan.args[1], resume_id);
        assert_eq!(plan.args[2], "--verbose");
        assert_eq!(plan.args[3], "--settings");
        assert!(plan.args.iter().all(|arg| arg != "--session-id"));
        assert!(!plan.args.iter().any(|arg| arg == &other_new));

        // Resume without hook wiring: no --settings and no hook settings file.
        let ctx_no_hook = LaunchContext {
            config_dir: temp.path().join("config-no-hook"),
            ..context(temp.path(), Some(resume_id), None, None)
        };
        let plan = adapter.build_launch(&profile(), &ctx_no_hook).unwrap();
        assert_eq!(
            plan.args,
            vec![
                "--resume".to_string(),
                resume_id.to_string(),
                "--verbose".to_string()
            ]
        );
        assert!(!ctx_no_hook.config_dir.join(HOOK_SETTINGS_FILE).exists());
        assert!(!plan.env.contains_key("BASAKA_HOOK_TOKEN"));
    }

    #[test]
    fn build_launch_generates_uuid_when_no_session_id_given() {
        let temp = TempDir::new("gen");
        let user_settings = write_fake_user_settings(temp.path());
        let adapter = adapter(&user_settings);
        let ctx = context(temp.path(), None, None, None);
        let plan = adapter.build_launch(&profile(), &ctx).unwrap();
        assert_eq!(plan.args[0], "--session-id");
        let generated = &plan.args[1];
        assert!(Uuid::parse_str(generated).is_ok());
        assert_eq!(plan.session_id.as_deref(), Some(generated.as_str()));
        assert_eq!(plan.args[2], "--verbose");
        assert_eq!(plan.args.len(), 3);
    }

    #[test]
    fn build_launch_profile_bin_override_and_debug_redaction() {
        let temp = TempDir::new("override");
        let user_settings = write_fake_user_settings(temp.path());
        let adapter = adapter(&user_settings);
        let mut profile = profile();
        profile
            .env
            .insert(CLAUDE_BIN_ENV.into(), "profile-claude".into());
        let session_id = Uuid::new_v4().to_string();
        let ctx = context(
            temp.path(),
            None,
            Some(&session_id),
            Some(hook_wiring("basaka-hook hook-forward")),
        );
        let plan = adapter.build_launch(&profile, &ctx).unwrap();
        assert_eq!(plan.program, PathBuf::from("profile-claude"));
        assert!(!plan.env.contains_key(CLAUDE_BIN_ENV));

        // Debug output never contains provider or hook token values.
        let report = format!("plan={plan:?}\nctx={ctx:?}\nprofile={profile:?}");
        assert!(!report.contains(PROVIDER_TOKEN));
        assert!(!report.contains(HOOK_TOKEN));
        assert!(format!("{plan:?}").contains("<redacted>"));
        let provider_env = read_provider_env(&user_settings).unwrap();
        let provider_debug = format!("{provider_env:?}");
        assert!(!provider_debug.contains(PROVIDER_TOKEN));
        assert!(provider_debug.contains("ANTHROPIC_AUTH_TOKEN"));
    }

    #[test]
    fn build_launch_prepends_hook_shim_dir_to_child_path() {
        let temp = TempDir::new("shimpath");
        let user_settings = write_fake_user_settings(temp.path());
        let adapter = adapter(&user_settings);
        let session_id = Uuid::new_v4().to_string();
        let shim_dir = temp.path().join("my tools");
        let mut wiring = hook_wiring("basaka-hook hook-forward");
        wiring.shim_dir = Some(shim_dir.clone());
        let ctx = context(temp.path(), None, Some(&session_id), Some(wiring));
        let plan = adapter.build_launch(&profile(), &ctx).unwrap();

        let path_key = plan
            .env
            .keys()
            .find(|key| key.eq_ignore_ascii_case("PATH"))
            .expect("child PATH is set");
        let child_path = plan.env.get(path_key).unwrap();
        let prefix = format!(
            "{}{}",
            shim_dir.display(),
            if cfg!(windows) { ';' } else { ':' }
        );
        assert!(child_path.starts_with(&prefix), "child PATH: {child_path}");
        let host_path = std::env::var_os("PATH")
            .map(|value| value.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !host_path.is_empty() {
            assert!(child_path.ends_with(&host_path));
        }

        // Without a shim dir the child PATH is left untouched.
        let ctx_no_shim = context(
            temp.path(),
            None,
            Some(&session_id),
            Some(hook_wiring("basaka-hook hook-forward")),
        );
        let plan_no_shim = adapter.build_launch(&profile(), &ctx_no_shim).unwrap();
        assert!(!plan_no_shim
            .env
            .keys()
            .any(|key| key.eq_ignore_ascii_case("PATH")));

        // A shim dir containing the PATH separator is rejected without leaking secrets.
        let bad_dir = if cfg!(windows) {
            PathBuf::from("bad;dir")
        } else {
            PathBuf::from("bad:dir")
        };
        let mut bad = hook_wiring("basaka-hook hook-forward");
        bad.shim_dir = Some(bad_dir);
        let ctx_bad = context(temp.path(), None, Some(&session_id), Some(bad));
        let err = adapter.build_launch(&profile(), &ctx_bad).unwrap_err();
        let message = err.to_string();
        assert!(!message.contains(HOOK_TOKEN));
        assert!(!message.contains(PROVIDER_TOKEN));
    }

    #[test]
    fn build_launch_rejects_unsafe_hook_command_without_leaking_token() {
        let temp = TempDir::new("unsafe");
        let user_settings = write_fake_user_settings(temp.path());
        let adapter = adapter(&user_settings);
        let session_id = Uuid::new_v4().to_string();
        let ctx = context(
            temp.path(),
            None,
            Some(&session_id),
            Some(hook_wiring("\"basaka-hook\" hook-forward")),
        );
        let err = adapter.build_launch(&profile(), &ctx).unwrap_err();
        let message = err.to_string();
        assert!(!message.contains(PROVIDER_TOKEN));
        assert!(!message.contains(HOOK_TOKEN));
        assert!(!ctx.config_dir.join(HOOK_SETTINGS_FILE).exists());
        assert!(!message.contains("basaka-hook"));
    }

    #[test]
    fn build_launch_validates_session_ids() {
        let temp = TempDir::new("validate");
        let user_settings = write_fake_user_settings(temp.path());
        let adapter = adapter(&user_settings);

        let ctx = context(temp.path(), None, Some("not-a-uuid"), None);
        assert_eq!(
            adapter.build_launch(&profile(), &ctx).unwrap_err().code(),
            "INTERNAL"
        );

        let ctx = context(temp.path(), Some("  "), None, None);
        assert!(adapter.build_launch(&profile(), &ctx).is_err());
    }

    #[test]
    fn provider_settings_merge_preserves_existing_fields_and_is_idempotent() {
        let temp = TempDir::new("merge");
        let user_settings = write_fake_user_settings(temp.path());
        let adapter = adapter(&user_settings);
        let session_id = Uuid::new_v4().to_string();
        let ctx = context(temp.path(), None, Some(&session_id), None);
        fs::create_dir_all(&ctx.config_dir).unwrap();
        fs::write(
            ctx.config_dir.join(SETTINGS_FILE),
            serde_json::to_vec_pretty(&serde_json::json!({
                "theme": "dark",
                "env": {
                    "EXISTING_VAR": "keep",
                    "ANTHROPIC_AUTH_TOKEN": "placeholder-old-token"
                }
            }))
            .unwrap(),
        )
        .unwrap();

        adapter.build_launch(&profile(), &ctx).unwrap();
        let first = fs::read_to_string(ctx.config_dir.join(SETTINGS_FILE)).unwrap();
        adapter.build_launch(&profile(), &ctx).unwrap();
        let second = fs::read_to_string(ctx.config_dir.join(SETTINGS_FILE)).unwrap();
        assert_eq!(first, second);

        let settings: Value = serde_json::from_str(&second).unwrap();
        assert_eq!(settings["theme"], "dark");
        assert_eq!(settings["env"]["EXISTING_VAR"], "keep");
        assert_eq!(settings["env"]["ANTHROPIC_AUTH_TOKEN"], PROVIDER_TOKEN);
    }

    #[test]
    fn trust_seed_merges_existing_claude_json() {
        let temp = TempDir::new("trust");
        let config_dir = temp.path().join("config");
        fs::create_dir_all(&config_dir).unwrap();
        fs::write(
            config_dir.join(CLAUDE_JSON_FILE),
            serde_json::to_vec(&serde_json::json!({
                "otherKey": "keep",
                "projects": {
                    "C:/existing/project": {"hasTrustDialogAccepted": false, "custom": 1}
                }
            }))
            .unwrap(),
        )
        .unwrap();
        let worktree = PathBuf::from("C:\\work\\repo with space");
        ensure_trust_seed(&config_dir, &worktree).unwrap();
        let value: Value =
            serde_json::from_str(&fs::read_to_string(config_dir.join(CLAUDE_JSON_FILE)).unwrap())
                .unwrap();
        assert_eq!(value["otherKey"], "keep");
        assert_eq!(value["hasCompletedOnboarding"], Value::Bool(true));
        assert_eq!(value["projects"]["C:/existing/project"]["custom"], 1);
        assert_eq!(
            value["projects"]["C:/work/repo with space"]["hasTrustDialogAccepted"],
            Value::Bool(true)
        );
    }

    #[test]
    fn read_provider_env_filters_non_strings_and_reports_errors_safely() {
        let temp = TempDir::new("provider-env");
        let missing = temp.path().join("nope.json");
        assert!(read_provider_env(&missing).unwrap().is_empty());

        let settings = write_fake_user_settings(temp.path());
        let env = read_provider_env(&settings).unwrap();
        assert_eq!(env.len(), 4);
        assert_eq!(env.get("ANTHROPIC_AUTH_TOKEN"), Some(PROVIDER_TOKEN));
        assert!(env.keys().any(|key| key == "ENABLE_TOOL_SEARCH"));

        let broken = temp.path().join("broken.json");
        fs::write(
            &broken,
            format!("{{\"env\": {{\"ANTHROPIC_AUTH_TOKEN\": \"{PROVIDER_TOKEN}\""),
        )
        .unwrap();
        let err = read_provider_env(&broken).unwrap_err();
        assert!(!err.to_string().contains(PROVIDER_TOKEN));
    }

    #[test]
    fn build_launch_ignores_user_hooks_and_preserves_explicit_env_override() {
        let temp = TempDir::new("env-precedence");
        let user_settings = write_fake_user_settings(temp.path());
        let adapter = adapter(&user_settings);
        let mut profile = profile();
        profile
            .env
            .insert("ANTHROPIC_BASE_URL".into(), "http://127.0.0.1:9999".into());
        let session_id = Uuid::new_v4().to_string();
        let ctx = context(temp.path(), None, Some(&session_id), None);
        let plan = adapter.build_launch(&profile, &ctx).unwrap();
        assert_eq!(
            plan.env.get("ANTHROPIC_BASE_URL").map(String::as_str),
            Some("http://127.0.0.1:9999")
        );
        // settings.json keeps the provider file's value (not the profile override).
        let settings: Value =
            serde_json::from_str(&fs::read_to_string(ctx.config_dir.join(SETTINGS_FILE)).unwrap())
                .unwrap();
        assert_eq!(
            settings["env"]["ANTHROPIC_BASE_URL"],
            "http://127.0.0.1:15721"
        );
    }

    #[test]
    fn build_launch_reads_provider_env_from_context_user_config_dir() {
        let temp = TempDir::new("ctx-user-config");
        let user_dir = temp.path().join("user-claude");
        fs::create_dir_all(&user_dir).unwrap();
        fs::write(
            user_dir.join(SETTINGS_FILE),
            serde_json::to_vec_pretty(&serde_json::json!({
                "env": {"ANTHROPIC_AUTH_TOKEN": "context-dir-token"}
            }))
            .unwrap(),
        )
        .unwrap();
        let adapter = ClaudeAdapter::new();
        let mut ctx = context(temp.path(), None, None, None);
        ctx.user_config_dir = Some(user_dir);
        let plan = adapter.build_launch(&profile(), &ctx).unwrap();
        assert_eq!(
            plan.env.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str),
            Some("context-dir-token")
        );
        let settings: Value =
            serde_json::from_str(&fs::read_to_string(ctx.config_dir.join(SETTINGS_FILE)).unwrap())
                .unwrap();
        assert_eq!(settings["env"]["ANTHROPIC_AUTH_TOKEN"], "context-dir-token");
    }

    fn snapshot_tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
            let Ok(entries) = fs::read_dir(dir) else {
                return;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                if path.is_dir() {
                    walk(base, &path, out);
                } else {
                    out.insert(rel, fs::read(&path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(root, root, &mut out);
        out
    }

    #[test]
    fn shared_isolation_never_writes_user_config_dir() {
        let temp = TempDir::new("shared");
        let user_settings = write_fake_user_settings(temp.path());
        let adapter = adapter(&user_settings);
        let shared = temp.path().join("user-claude");
        fs::create_dir_all(&shared).unwrap();
        // Existing user settings must stay byte-identical (no provider/trust/
        // hook files written into the real config dir).
        let existing = serde_json::to_vec_pretty(&serde_json::json!({
            "env": {"ANTHROPIC_AUTH_TOKEN": "existing-sentinel"},
            "theme": "dark"
        }))
        .unwrap();
        fs::write(shared.join(SETTINGS_FILE), &existing).unwrap();
        let before = snapshot_tree(&shared);
        assert_eq!(before.len(), 1);

        let scratch = temp.path().join("basaka-scratch");
        let session_id = Uuid::new_v4().to_string();
        let mut ctx = context(
            temp.path(),
            None,
            Some(&session_id),
            Some(hook_wiring("basaka-hook hook-forward")),
        );
        ctx.config_dir = shared.clone();
        ctx.isolation = basaka_core::agent::IsolationMode::Shared;
        ctx.hook_settings_dir = Some(scratch.clone());
        let plan = adapter.build_launch(&profile(), &ctx).unwrap();

        let after = snapshot_tree(&shared);
        assert_eq!(before, after);
        assert!(!shared.join(CLAUDE_JSON_FILE).exists());
        assert!(!shared.join(HOOK_SETTINGS_FILE).exists());
        assert!(!shared.join(SETTINGS_FILE).exists() || after.contains_key(SETTINGS_FILE));

        let expected_hook_settings = scratch.join(HOOK_SETTINGS_FILE);
        assert!(expected_hook_settings.is_file());
        assert!(plan.args.iter().any(|arg| arg == "--settings"));
        assert!(plan
            .args
            .iter()
            .any(|arg| arg == &expected_hook_settings.to_string_lossy()));
        assert!(!plan
            .args
            .iter()
            .any(|arg| arg == &shared.join(HOOK_SETTINGS_FILE).to_string_lossy()));
        assert_eq!(plan.config_dir, Some(shared.clone()));
        assert_eq!(
            plan.env.get("CLAUDE_CONFIG_DIR").map(String::as_str),
            Some(shared.to_string_lossy().as_ref())
        );
        // Provider env is still injected dynamically into the child env.
        assert_eq!(
            plan.env.get("ANTHROPIC_AUTH_TOKEN").map(String::as_str),
            Some(PROVIDER_TOKEN)
        );
        assert_eq!(
            plan.env.get("BASAKA_HOOK_TOKEN").map(String::as_str),
            Some(HOOK_TOKEN)
        );
    }

    #[test]
    fn shared_isolation_without_scratch_dir_errors_and_writes_nothing() {
        let temp = TempDir::new("shared-noscratch");
        let user_settings = write_fake_user_settings(temp.path());
        let adapter = adapter(&user_settings);
        let shared = temp.path().join("user-claude");
        fs::create_dir_all(&shared).unwrap();
        let session_id = Uuid::new_v4().to_string();
        let mut ctx = context(
            temp.path(),
            None,
            Some(&session_id),
            Some(hook_wiring("basaka-hook hook-forward")),
        );
        ctx.config_dir = shared.clone();
        ctx.isolation = basaka_core::agent::IsolationMode::Shared;
        ctx.hook_settings_dir = None;
        let err = adapter.build_launch(&profile(), &ctx).unwrap_err();
        assert!(err.to_string().contains("hook_settings_dir"));
        assert!(snapshot_tree(&shared).is_empty());
        assert!(!shared.join(SETTINGS_FILE).exists());
        assert!(!shared.join(CLAUDE_JSON_FILE).exists());
        assert!(!shared.join(HOOK_SETTINGS_FILE).exists());
    }
}
