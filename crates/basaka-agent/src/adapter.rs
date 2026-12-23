//! Provider adapter contract.
//!
//! Adapters describe how Basaka detects an agent CLI, what observation
//! channels it supports, and how to build a spawn plan for a run. Adapters
//! perform no process spawning themselves; the engine consumes `LaunchPlan`.

use std::collections::BTreeMap;
use std::path::PathBuf;

use basaka_core::agent::AgentProfile;
use basaka_core::error::BasakaError;
use basaka_core::ids::ConversationId;
use serde::{Deserialize, Serialize};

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
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct LaunchPlan {
    pub program: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub env_removed: Vec<String>,
    pub cwd: PathBuf,
    pub config_dir: Option<PathBuf>,
}

/// Hook forwarding command and environment injected into the agent process.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct HookWiring {
    /// Command line the agent runs for each hooked event.
    pub command: String,
    /// Environment variables that command expects (e.g. URL and run token).
    pub env: BTreeMap<String, String>,
}

/// Inputs available when building a launch plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct LaunchContext {
    pub worktree_path: PathBuf,
    pub config_dir: PathBuf,
    pub conversation_id: ConversationId,
    pub resume_session_id: Option<String>,
    pub hook: Option<HookWiring>,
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
        }
    }

    fn context(resume: Option<&str>, hook: Option<HookWiring>) -> LaunchContext {
        LaunchContext {
            worktree_path: PathBuf::from("/tmp/worktree"),
            config_dir: PathBuf::from("/tmp/config"),
            conversation_id: "conv-1".into(),
            resume_session_id: resume.map(str::to_string),
            hook,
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
        };
        let back: LaunchPlan =
            serde_json::from_value(serde_json::to_value(&plan).unwrap()).unwrap();
        assert_eq!(back, plan);
    }
}
