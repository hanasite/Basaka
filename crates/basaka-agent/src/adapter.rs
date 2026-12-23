//! Provider adapter contract.
//!
//! Adapters describe how Basaka detects an agent CLI, what observation
//! channels it supports, and how to build a spawn plan for a run. Adapters
//! perform no process spawning themselves; the engine consumes `LaunchPlan`.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;

use basaka_core::agent::{AgentProfile, IsolationMode};
use basaka_core::error::BasakaError;
use basaka_core::ids::ConversationId;
use serde::{Deserialize, Serialize};

/// Returns true when an environment variable name likely carries a secret
/// (token, key, password, credentials). Used to redact `Debug` output.
pub fn is_sensitive_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    [
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "API_KEY",
        "APIKEY",
        "AUTH",
        "CREDENTIAL",
        "PRIVATE_KEY",
    ]
    .iter()
    .any(|needle| upper.contains(needle))
}

/// Copy of an env map with sensitive values replaced by `<redacted>`.
pub fn redacted_env(env: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    env.iter()
        .map(|(k, v)| {
            let shown = if is_sensitive_env_key(k) {
                "<redacted>".to_string()
            } else {
                v.clone()
            };
            (k.clone(), shown)
        })
        .collect()
}

/// Observation and lifecycle features an adapter supports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AgentCapabilities {
    pub hooks: bool,
    pub transcript: bool,
    pub pty_status: bool,
    pub resume: bool,
    pub session_id_preassign: bool,
}

/// Result of probing for the agent executable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AgentDetect {
    pub installed: bool,
    pub version: Option<String>,
    pub path: Option<PathBuf>,
}

/// Fully resolved process launch description.
///
/// `env` entries are added to the child environment, `env_removed` entries are
/// removed from it, and `cwd` is the working directory for the child.
///
/// `Debug` redacts sensitive `env` values (see [`redacted_env`]); `Serialize`
/// is not redacted and must only be used for internal transport, never logs.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct LaunchPlan {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub env_removed: Vec<String>,
    pub cwd: PathBuf,
    pub config_dir: Option<PathBuf>,
    /// Effective provider session id (preassigned, resumed, or generated).
    #[serde(default)]
    pub session_id: Option<String>,
}

impl fmt::Debug for LaunchPlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LaunchPlan")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("env", &redacted_env(&self.env))
            .field("env_removed", &self.env_removed)
            .field("cwd", &self.cwd)
            .field("config_dir", &self.config_dir)
            .field("session_id", &self.session_id)
            .finish()
    }
}

/// Hook forwarding command and environment injected into the agent process.
///
/// `Debug` redacts sensitive `env` values; `Serialize` is not redacted.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct HookWiring {
    /// Command line the agent runs for each hooked event. A bare command name
    /// (e.g. `basaka-hook hook-forward`) resolved through the child `PATH`.
    pub command: String,
    /// Environment variables that command expects (e.g. URL and run token).
    pub env: BTreeMap<String, String>,
    /// Directory containing the shim executable. When present the launch plan
    /// prepends it to the child `PATH` so the bare command resolves in any
    /// shell without path quoting.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shim_dir: Option<PathBuf>,
}

impl fmt::Debug for HookWiring {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("HookWiring")
            .field("command", &self.command)
            .field("env", &redacted_env(&self.env))
            .field("shim_dir", &self.shim_dir)
            .finish()
    }
}

/// Inputs available when building a launch plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct LaunchContext {
    pub worktree_path: PathBuf,
    pub config_dir: PathBuf,
    pub conversation_id: ConversationId,
    /// Resume an existing provider session (`--resume <id>`). Takes
    /// precedence over `new_session_id` when both are set.
    pub resume_session_id: Option<String>,
    /// Preassigned uuid for a new conversation (`--session-id <uuid>`).
    /// When neither this nor `resume_session_id` is set, the adapter
    /// generates a uuid and reports it in `LaunchPlan::session_id`.
    #[serde(default)]
    pub new_session_id: Option<String>,
    pub hook: Option<HookWiring>,
    /// Config directory isolation mode. `Isolated` (default) lets the adapter
    /// write provider settings/trust seed into `config_dir`. `Shared` treats
    /// `config_dir` as the user's real `~/.claude`: the adapter must not write
    /// there and only passes dynamic env/hook wiring.
    #[serde(default)]
    pub isolation: IsolationMode,
    /// Directory for generated hook settings files when `config_dir` must not
    /// be written (shared mode). Defaults to `config_dir` in isolated mode.
    #[serde(default)]
    pub hook_settings_dir: Option<PathBuf>,
    /// Explicit override for the user's Claude config dir
    /// (`RunManagerConfig.user_config_dir`). When set, provider `env` is read
    /// from `<user_config_dir>/settings.json`.
    #[serde(default)]
    pub user_config_dir: Option<PathBuf>,
}

/// Contract implemented by each agent provider (v0.1: Claude Code).
pub trait AgentAdapter: Send + Sync {
    fn id(&self) -> &'static str;
    fn display_name(&self) -> &'static str;
    fn detect(&self) -> AgentDetect;
    fn capabilities(&self) -> AgentCapabilities;
    fn build_launch(
        &self,
        profile: &AgentProfile,
        ctx: &LaunchContext,
    ) -> Result<LaunchPlan, BasakaError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockAdapter;

    impl AgentAdapter for MockAdapter {
        fn id(&self) -> &'static str {
            "mock"
        }

        fn display_name(&self) -> &'static str {
            "Mock Agent"
        }

        fn detect(&self) -> AgentDetect {
            AgentDetect {
                installed: true,
                version: Some("1.2.3".into()),
                path: Some(PathBuf::from("mock-agent")),
            }
        }

        fn capabilities(&self) -> AgentCapabilities {
            AgentCapabilities {
                hooks: true,
                transcript: true,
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
            if ctx.conversation_id.is_empty() {
                return Err(BasakaError::Internal("missing conversation id".into()));
            }
            let mut env = profile.env.clone();
            if let Some(hook) = &ctx.hook {
                env.extend(hook.env.clone());
            }
            let mut args = profile.extra_args.clone();
            if let Some(session) = &ctx.resume_session_id {
                args.push("--resume".into());
                args.push(session.clone());
            }
            Ok(LaunchPlan {
                program: PathBuf::from("mock-agent"),
                args,
                env,
                env_removed: vec!["MOCK_LEGACY_VAR".into()],
                cwd: ctx.worktree_path.clone(),
                config_dir: Some(ctx.config_dir.clone()),
                session_id: ctx
                    .resume_session_id
                    .clone()
                    .or_else(|| ctx.new_session_id.clone()),
            })
        }
    }

    fn profile() -> AgentProfile {
        let mut env = BTreeMap::new();
        env.insert("PROFILE_VAR".into(), "profile".into());
        AgentProfile {
            id: "mock-default".into(),
            provider_id: "mock".into(),
            model: Some("mock-1".into()),
            extra_args: vec!["--verbose".into()],
            env,
            isolation: None,
        }
    }

    fn context(resume: Option<&str>, hook: Option<HookWiring>) -> LaunchContext {
        LaunchContext {
            worktree_path: PathBuf::from("/tmp/worktree"),
            config_dir: PathBuf::from("/tmp/config"),
            conversation_id: "conv-1".into(),
            resume_session_id: resume.map(str::to_string),
            new_session_id: None,
            hook,
            isolation: IsolationMode::Isolated,
            hook_settings_dir: None,
            user_config_dir: None,
        }
    }

    #[test]
    fn trait_object_is_send_sync_and_exposes_metadata() {
        fn assert_send_sync<T: Send + Sync + ?Sized>() {}
        assert_send_sync::<dyn AgentAdapter>();

        let adapter: Box<dyn AgentAdapter> = Box::new(MockAdapter);
        assert_eq!(adapter.id(), "mock");
        assert_eq!(adapter.display_name(), "Mock Agent");
        let detect = adapter.detect();
        assert!(detect.installed);
        assert_eq!(detect.version.as_deref(), Some("1.2.3"));
        assert_eq!(detect.path, Some(PathBuf::from("mock-agent")));
        let caps = adapter.capabilities();
        assert!(caps.hooks && caps.transcript && !caps.pty_status);
        assert!(caps.resume && caps.session_id_preassign);
    }

    #[test]
    fn build_launch_merges_profile_hook_and_resume() {
        let adapter = MockAdapter;
        let mut hook_env = BTreeMap::new();
        hook_env.insert("BASAKA_HOOK_TOKEN".into(), "tok".into());
        let hook = HookWiring {
            command: "basaka-hook hook-forward".into(),
            env: hook_env,
            shim_dir: None,
        };
        let plan = adapter
            .build_launch(&profile(), &context(Some("sess-42"), Some(hook)))
            .unwrap();
        assert_eq!(plan.program, PathBuf::from("mock-agent"));
        assert_eq!(
            plan.args,
            vec!["--verbose".to_string(), "--resume".into(), "sess-42".into()]
        );
        assert_eq!(
            plan.env.get("PROFILE_VAR").map(String::as_str),
            Some("profile")
        );
        assert_eq!(
            plan.env.get("BASAKA_HOOK_TOKEN").map(String::as_str),
            Some("tok")
        );
        assert_eq!(plan.env_removed, vec!["MOCK_LEGACY_VAR".to_string()]);
        assert_eq!(plan.cwd, PathBuf::from("/tmp/worktree"));
        assert_eq!(plan.config_dir, Some(PathBuf::from("/tmp/config")));
    }

    #[test]
    fn build_launch_propagates_errors() {
        let adapter = MockAdapter;
        let mut ctx = context(None, None);
        ctx.conversation_id.clear();
        let err = adapter.build_launch(&profile(), &ctx).unwrap_err();
        assert_eq!(err.code(), "INTERNAL");
    }

    #[test]
    fn launch_types_round_trip_json() {
        let mut hook_env = BTreeMap::new();
        hook_env.insert("BASAKA_HOOK_URL".into(), "http://127.0.0.1:1/hook".into());
        let ctx = context(
            Some("sess-1"),
            Some(HookWiring {
                command: "basaka-hook".into(),
                env: hook_env,
                shim_dir: None,
            }),
        );
        let value = serde_json::to_value(&ctx).unwrap();
        assert_eq!(value["conversation_id"], "conv-1");
        assert_eq!(value["resume_session_id"], "sess-1");
        assert!(value["hook"]["command"].is_string());
        let back: LaunchContext = serde_json::from_value(value).unwrap();
        assert_eq!(back, ctx);

        let caps = MockAdapter.capabilities();
        let value = serde_json::to_value(caps).unwrap();
        assert_eq!(value["pty_status"], false);
        assert_eq!(value["session_id_preassign"], true);
        let back: AgentCapabilities = serde_json::from_value(value).unwrap();
        assert_eq!(back, caps);

        let detect = MockAdapter.detect();
        let back: AgentDetect =
            serde_json::from_value(serde_json::to_value(&detect).unwrap()).unwrap();
        assert_eq!(back, detect);

        let plan = LaunchPlan {
            program: PathBuf::from("claude"),
            args: vec!["--session-id".into(), "s".into()],
            env: BTreeMap::new(),
            env_removed: vec!["CLAUDE_CONFIG_DIR".into()],
            cwd: PathBuf::from("/tmp/wt"),
            config_dir: None,
            session_id: Some("s".into()),
        };
        let back: LaunchPlan =
            serde_json::from_value(serde_json::to_value(&plan).unwrap()).unwrap();
        assert_eq!(back, plan);
    }

    #[test]
    fn debug_output_redacts_sensitive_env_values() {
        let mut env = BTreeMap::new();
        env.insert("ANTHROPIC_AUTH_TOKEN".into(), "super-secret-token".into());
        env.insert("ANTHROPIC_BASE_URL".into(), "http://127.0.0.1:1".into());
        env.insert("BASAKA_HOOK_TOKEN".into(), "hook-secret".into());
        let plan = LaunchPlan {
            program: PathBuf::from("claude"),
            args: vec![],
            env,
            env_removed: vec![],
            cwd: PathBuf::from("/tmp/wt"),
            config_dir: None,
            session_id: None,
        };
        let debug = format!("{plan:?}");
        assert!(!debug.contains("super-secret-token"));
        assert!(!debug.contains("hook-secret"));
        assert!(debug.contains("http://127.0.0.1:1"));
        assert!(debug.contains("<redacted>"));

        let mut hook_env = BTreeMap::new();
        hook_env.insert("BASAKA_HOOK_TOKEN".into(), "hook-secret".into());
        let wiring = HookWiring {
            command: "basaka-hook hook-forward".into(),
            env: hook_env,
            shim_dir: None,
        };
        let debug = format!("{wiring:?}");
        assert!(!debug.contains("hook-secret"));
        assert!(debug.contains("basaka-hook hook-forward"));

        let ctx = LaunchContext {
            worktree_path: PathBuf::from("/tmp/wt"),
            config_dir: PathBuf::from("/tmp/cfg"),
            conversation_id: "conv-1".into(),
            resume_session_id: None,
            new_session_id: Some("uuid-1".into()),
            hook: Some(wiring),
            isolation: IsolationMode::Isolated,
            hook_settings_dir: None,
            user_config_dir: None,
        };
        assert!(!format!("{ctx:?}").contains("hook-secret"));
    }

    #[test]
    fn launch_context_json_defaults_new_session_id() {
        let value = serde_json::json!({
            "worktree_path": "/tmp/wt",
            "config_dir": "/tmp/cfg",
            "conversation_id": "conv-1",
            "resume_session_id": null,
            "hook": null
        });
        let ctx: LaunchContext = serde_json::from_value(value).unwrap();
        assert_eq!(ctx.new_session_id, None);
        assert_eq!(ctx.isolation, IsolationMode::Isolated);
        assert_eq!(ctx.hook_settings_dir, None);
        assert_eq!(ctx.user_config_dir, None);
    }

    #[test]
    fn sensitive_key_classification() {
        assert!(is_sensitive_env_key("ANTHROPIC_AUTH_TOKEN"));
        assert!(is_sensitive_env_key("ANTHROPIC_API_KEY"));
        assert!(is_sensitive_env_key("BASAKA_HOOK_TOKEN"));
        assert!(is_sensitive_env_key("db_password"));
        assert!(!is_sensitive_env_key("ANTHROPIC_BASE_URL"));
        assert!(!is_sensitive_env_key("ENABLE_TOOL_SEARCH"));
        let mut env = BTreeMap::new();
        env.insert("X_TOKEN".into(), "t".into());
        env.insert("PLAIN".into(), "p".into());
        let redacted = redacted_env(&env);
        assert_eq!(
            redacted.get("X_TOKEN").map(String::as_str),
            Some("<redacted>")
        );
        assert_eq!(redacted.get("PLAIN").map(String::as_str), Some("p"));
    }
}
