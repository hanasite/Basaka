//! Claude Code hook settings generation and hook stdin envelope parsing.
//!
//! Only the ten probe-verified reliable events are wired:
//! SessionStart, UserPromptSubmit, PreToolUse, PostToolUse, PostToolUseFailure,
//! PermissionRequest, SubagentStart, SubagentStop, Stop, SessionEnd.
//! `Notification` and the compact/elicitation events are intentionally absent.

use std::path::PathBuf;
use std::str::FromStr;

use basaka_core::error::BasakaError;
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{json, Value};

use crate::adapter::HookWiring;
use crate::claude::hash::sha256_hex;
use crate::signal::AgentSignal;

/// Reliable hook event names (probe sec. 4.1/sec. 4.5).
pub const RELIABLE_HOOK_EVENTS: [&str; 10] = [
    "SessionStart",
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
    "SubagentStart",
    "SubagentStop",
    "Stop",
    "SessionEnd",
];

/// Events that receive a `matcher: "*"` entry. Windows PowerShell parses the
/// command; the command string itself must not contain double quotes.
const MATCHED_EVENTS: [&str; 7] = [
    "PreToolUse",
    "PostToolUse",
    "PostToolUseFailure",
    "PermissionRequest",
    "SubagentStart",
    "SubagentStop",
    "SessionEnd",
];

/// Validates a hook command for PowerShell-safe execution.
///
/// Probe sec. 4.2: on Windows hooks run under PowerShell and embedded double
/// quotes break parsing. The error message intentionally does not echo the
/// command.
pub fn validate_hook_command(command: &str) -> Result<(), BasakaError> {
    if command.trim().is_empty() {
        return Err(BasakaError::Internal("hook command is empty".into()));
    }
    if command.contains('"') {
        return Err(BasakaError::Internal(
            "hook command must not contain double quotes (PowerShell safe required)".into(),
        ));
    }
    if command.contains('\n') || command.contains('\r') {
        return Err(BasakaError::Internal(
            "hook command must be a single line".into(),
        ));
    }
    Ok(())
}

/// Builds the hook-only settings file body for `--settings <file>`.
///
/// The returned object contains only `hooks` (no `env`), so it is additive and
/// does not clobber provider env from `<config_dir>/settings.json` (probe sec. 2).
pub fn build_hook_settings(wiring: &HookWiring) -> Value {
    let mut hooks = serde_json::Map::new();
    for event in RELIABLE_HOOK_EVENTS {
        let matcher = MATCHED_EVENTS.contains(&event).then_some("*");
        let mut entry = serde_json::Map::new();
        if let Some(matcher) = matcher {
            entry.insert("matcher".into(), Value::String(matcher.into()));
        }
        entry.insert(
            "hooks".into(),
            json!([{
                "type": "command",
                "command": wiring.command,
            }]),
        );
        hooks.insert(event.to_string(), Value::Array(vec![Value::Object(entry)]));
    }
    json!({ "hooks": Value::Object(hooks) })
}

/// Hook event names parsed by Basaka.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HookEventName {
    SessionStart,
    UserPromptSubmit,
    PreToolUse,
    PostToolUse,
    PostToolUseFailure,
    PermissionRequest,
    SubagentStart,
    SubagentStop,
    Stop,
    SessionEnd,
}

impl HookEventName {
    pub fn as_str(self) -> &'static str {
        match self {
            HookEventName::SessionStart => "SessionStart",
            HookEventName::UserPromptSubmit => "UserPromptSubmit",
            HookEventName::PreToolUse => "PreToolUse",
            HookEventName::PostToolUse => "PostToolUse",
            HookEventName::PostToolUseFailure => "PostToolUseFailure",
            HookEventName::PermissionRequest => "PermissionRequest",
            HookEventName::SubagentStart => "SubagentStart",
            HookEventName::SubagentStop => "SubagentStop",
            HookEventName::Stop => "Stop",
            HookEventName::SessionEnd => "SessionEnd",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, BasakaError> {
        raw.parse()
    }
}

impl FromStr for HookEventName {
    type Err = BasakaError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw {
            "SessionStart" => Ok(HookEventName::SessionStart),
            "UserPromptSubmit" => Ok(HookEventName::UserPromptSubmit),
            "PreToolUse" => Ok(HookEventName::PreToolUse),
            "PostToolUse" => Ok(HookEventName::PostToolUse),
            "PostToolUseFailure" => Ok(HookEventName::PostToolUseFailure),
            "PermissionRequest" => Ok(HookEventName::PermissionRequest),
            "SubagentStart" => Ok(HookEventName::SubagentStart),
            "SubagentStop" => Ok(HookEventName::SubagentStop),
            "Stop" => Ok(HookEventName::Stop),
            "SessionEnd" => Ok(HookEventName::SessionEnd),
            other => Err(BasakaError::Internal(format!(
                "unsupported hook event: {other}"
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStartPayload {
    pub source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserPromptSubmitPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreToolUsePayload {
    pub tool_name: String,
    #[serde(default)]
    pub tool_input: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostToolUsePayload {
    pub tool_name: String,
    #[serde(default)]
    pub tool_input: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_response: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostToolUseFailurePayload {
    pub tool_name: String,
    #[serde(default)]
    pub tool_input: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_use_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_interrupt: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRequestPayload {
    pub tool_name: String,
    #[serde(default)]
    pub tool_input: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub permission_suggestions: Option<Vec<Value>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentStartPayload {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubagentStopPayload {
    pub agent_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_transcript_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_hook_active: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_assistant_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StopPayload {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop_hook_active: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_assistant_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionEndPayload {
    pub reason: String,
}

/// Typed per-event payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HookPayload {
    SessionStart(SessionStartPayload),
    UserPromptSubmit(UserPromptSubmitPayload),
    PreToolUse(PreToolUsePayload),
    PostToolUse(PostToolUsePayload),
    PostToolUseFailure(PostToolUseFailurePayload),
    PermissionRequest(PermissionRequestPayload),
    SubagentStart(SubagentStartPayload),
    SubagentStop(SubagentStopPayload),
    Stop(StopPayload),
    SessionEnd(SessionEndPayload),
}

impl HookPayload {
    fn event_name(&self) -> HookEventName {
        match self {
            HookPayload::SessionStart(_) => HookEventName::SessionStart,
            HookPayload::UserPromptSubmit(_) => HookEventName::UserPromptSubmit,
            HookPayload::PreToolUse(_) => HookEventName::PreToolUse,
            HookPayload::PostToolUse(_) => HookEventName::PostToolUse,
            HookPayload::PostToolUseFailure(_) => HookEventName::PostToolUseFailure,
            HookPayload::PermissionRequest(_) => HookEventName::PermissionRequest,
            HookPayload::SubagentStart(_) => HookEventName::SubagentStart,
            HookPayload::SubagentStop(_) => HookEventName::SubagentStop,
            HookPayload::Stop(_) => HookEventName::Stop,
            HookPayload::SessionEnd(_) => HookEventName::SessionEnd,
        }
    }

    fn to_value(&self) -> Result<Value, serde_json::Error> {
        match self {
            HookPayload::SessionStart(p) => serde_json::to_value(p),
            HookPayload::UserPromptSubmit(p) => serde_json::to_value(p),
            HookPayload::PreToolUse(p) => serde_json::to_value(p),
            HookPayload::PostToolUse(p) => serde_json::to_value(p),
            HookPayload::PostToolUseFailure(p) => serde_json::to_value(p),
            HookPayload::PermissionRequest(p) => serde_json::to_value(p),
            HookPayload::SubagentStart(p) => serde_json::to_value(p),
            HookPayload::SubagentStop(p) => serde_json::to_value(p),
            HookPayload::Stop(p) => serde_json::to_value(p),
            HookPayload::SessionEnd(p) => serde_json::to_value(p),
        }
    }
}

/// Parsed hook stdin JSON with common envelope fields and a typed payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookEnvelope {
    pub session_id: String,
    pub transcript_path: Option<PathBuf>,
    pub cwd: Option<PathBuf>,
    pub hook_event_name: HookEventName,
    pub permission_mode: Option<String>,
    pub prompt_id: Option<String>,
    pub payload: HookPayload,
}

impl HookEnvelope {
    pub fn event_name(&self) -> HookEventName {
        self.payload.event_name()
    }
}

impl Serialize for HookEnvelope {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let payload = self.payload.to_value().map_err(serde::ser::Error::custom)?;
        let payload_map = payload
            .as_object()
            .ok_or_else(|| serde::ser::Error::custom("hook payload is not a JSON object"))?;
        let mut map = serializer.serialize_map(Some(5 + payload_map.len()))?;
        map.serialize_entry("session_id", &self.session_id)?;
        if let Some(path) = &self.transcript_path {
            map.serialize_entry("transcript_path", path)?;
        }
        if let Some(cwd) = &self.cwd {
            map.serialize_entry("cwd", cwd)?;
        }
        map.serialize_entry("hook_event_name", &self.hook_event_name)?;
        if let Some(mode) = &self.permission_mode {
            map.serialize_entry("permission_mode", mode)?;
        }
        if let Some(prompt_id) = &self.prompt_id {
            map.serialize_entry("prompt_id", prompt_id)?;
        }
        for (key, value) in payload_map {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

#[derive(Deserialize)]
struct CommonFields {
    session_id: String,
    #[serde(default)]
    transcript_path: Option<PathBuf>,
    #[serde(default)]
    cwd: Option<PathBuf>,
    hook_event_name: String,
    #[serde(default)]
    permission_mode: Option<String>,
    #[serde(default)]
    prompt_id: Option<String>,
}

fn payload_from_value(event: HookEventName, value: &Value) -> Result<HookPayload, BasakaError> {
    Ok(match event {
        HookEventName::SessionStart => {
            HookPayload::SessionStart(serde_json::from_value(value.clone())?)
        }
        HookEventName::UserPromptSubmit => {
            HookPayload::UserPromptSubmit(serde_json::from_value(value.clone())?)
        }
        HookEventName::PreToolUse => {
            HookPayload::PreToolUse(serde_json::from_value(value.clone())?)
        }
        HookEventName::PostToolUse => {
            HookPayload::PostToolUse(serde_json::from_value(value.clone())?)
        }
        HookEventName::PostToolUseFailure => {
            HookPayload::PostToolUseFailure(serde_json::from_value(value.clone())?)
        }
        HookEventName::PermissionRequest => {
            HookPayload::PermissionRequest(serde_json::from_value(value.clone())?)
        }
        HookEventName::SubagentStart => {
            HookPayload::SubagentStart(serde_json::from_value(value.clone())?)
        }
        HookEventName::SubagentStop => {
            HookPayload::SubagentStop(serde_json::from_value(value.clone())?)
        }
        HookEventName::Stop => HookPayload::Stop(serde_json::from_value(value.clone())?),
        HookEventName::SessionEnd => {
            HookPayload::SessionEnd(serde_json::from_value(value.clone())?)
        }
    })
}

/// Parses raw hook stdin JSON. Rejects unknown/unsupported events and
/// malformed payloads. Error messages never include the raw payload.
pub fn parse_hook_envelope(raw: &str) -> Result<HookEnvelope, BasakaError> {
    let value: Value = serde_json::from_str(raw)?;
    if !value.is_object() {
        return Err(BasakaError::Internal(
            "hook envelope must be a JSON object".into(),
        ));
    }
    let common: CommonFields = serde_json::from_value(value.clone())?;
    let event = HookEventName::parse(&common.hook_event_name)?;
    let payload = payload_from_value(event, &value)?;
    Ok(HookEnvelope {
        session_id: common.session_id,
        transcript_path: common.transcript_path,
        cwd: common.cwd,
        hook_event_name: event,
        permission_mode: common.permission_mode,
        prompt_id: common.prompt_id,
        payload,
    })
}

/// Stable digest of a tool input (`sha256:<hex>` over compact JSON).
///
/// The raw input is never stored in a signal.
pub fn tool_input_digest(tool_input: &Value) -> String {
    let canonical = serde_json::to_string(tool_input).unwrap_or_default();
    format!("sha256:{}", sha256_hex(canonical.as_bytes()))
}

/// Translates a parsed hook envelope into provider-independent signals.
pub fn hook_event_to_signals(env: &HookEnvelope) -> Vec<AgentSignal> {
    match &env.payload {
        HookPayload::SessionStart(p) => vec![AgentSignal::SessionStarted {
            source: p.source.clone(),
        }],
        HookPayload::UserPromptSubmit(_) => vec![AgentSignal::TurnStarted],
        HookPayload::PreToolUse(p) => vec![AgentSignal::ToolRequested {
            name: p.tool_name.clone(),
            input_digest: tool_input_digest(&p.tool_input),
        }],
        HookPayload::PostToolUse(p) => vec![AgentSignal::ToolFinished {
            name: p.tool_name.clone(),
        }],
        HookPayload::PostToolUseFailure(p) => vec![AgentSignal::ToolFinished {
            name: p.tool_name.clone(),
        }],
        HookPayload::PermissionRequest(p) => vec![AgentSignal::PermissionRequested {
            tool: p.tool_name.clone(),
        }],
        HookPayload::SubagentStart(p) => vec![AgentSignal::SubagentStarted {
            agent_id: p.agent_id.clone(),
            parent: None,
        }],
        HookPayload::SubagentStop(_) => vec![AgentSignal::SubagentStopped],
        HookPayload::Stop(_) => vec![AgentSignal::TurnCompleted],
        HookPayload::SessionEnd(p) => vec![AgentSignal::SessionEnded {
            reason: p.reason.clone(),
        }],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const SESSION_START_STARTUP: &str =
        include_str!("../../tests/fixtures/hooks/SessionStart-startup.json");
    const SESSION_START_RESUME: &str =
        include_str!("../../tests/fixtures/hooks/SessionStart-resume.json");
    const USER_PROMPT_SUBMIT: &str =
        include_str!("../../tests/fixtures/hooks/UserPromptSubmit.json");
    const PRE_TOOL_USE_WRITE: &str =
        include_str!("../../tests/fixtures/hooks/PreToolUse-Write.json");
    const PRE_TOOL_USE_POWERSHELL: &str =
        include_str!("../../tests/fixtures/hooks/PreToolUse-PowerShell.json");
    const PRE_TOOL_USE_AGENT: &str =
        include_str!("../../tests/fixtures/hooks/PreToolUse-Agent.json");
    const POST_TOOL_USE_WRITE: &str =
        include_str!("../../tests/fixtures/hooks/PostToolUse-Write.json");
    const POST_TOOL_USE_AGENT: &str =
        include_str!("../../tests/fixtures/hooks/PostToolUse-Agent.json");
    const POST_TOOL_USE_FAILURE: &str =
        include_str!("../../tests/fixtures/hooks/PostToolUseFailure-PowerShell.json");
    const PERMISSION_REQUEST: &str =
        include_str!("../../tests/fixtures/hooks/PermissionRequest.json");
    const SUBAGENT_START: &str = include_str!("../../tests/fixtures/hooks/SubagentStart.json");
    const SUBAGENT_STOP: &str = include_str!("../../tests/fixtures/hooks/SubagentStop.json");
    const STOP: &str = include_str!("../../tests/fixtures/hooks/Stop.json");
    const SESSION_END_OTHER: &str =
        include_str!("../../tests/fixtures/hooks/SessionEnd-other.json");
    const SESSION_END_EXIT: &str =
        include_str!("../../tests/fixtures/hooks/SessionEnd-prompt_input_exit.json");

    fn wiring() -> HookWiring {
        let mut env = std::collections::BTreeMap::new();
        env.insert(
            "BASAKA_HOOK_URL".into(),
            "http://127.0.0.1:20000/hook".into(),
        );
        env.insert("BASAKA_HOOK_TOKEN".into(), "placeholder-hook-token".into());
        HookWiring {
            command: "basaka-hook hook-forward".into(),
            env,
            shim_dir: None,
        }
    }

    #[test]
    fn hook_settings_shape_is_hook_only_and_powershell_safe() {
        let settings = build_hook_settings(&wiring());
        let obj = settings.as_object().unwrap();
        assert_eq!(obj.len(), 1);
        assert!(obj.get("hooks").is_some());
        assert!(obj.get("env").is_none());
        let hooks = obj["hooks"].as_object().unwrap();
        assert_eq!(hooks.len(), 10);
        let mut names: Vec<&str> = hooks.keys().map(String::as_str).collect();
        names.sort_unstable();
        let mut expected = RELIABLE_HOOK_EVENTS.to_vec();
        expected.sort_unstable();
        assert_eq!(names, expected);
        assert!(!hooks.contains_key("Notification"));

        for (event, entries) in hooks {
            let arr = entries.as_array().unwrap();
            assert_eq!(arr.len(), 1, "{event}");
            let entry = arr[0].as_object().unwrap();
            let hook_arr = entry["hooks"].as_array().unwrap();
            assert_eq!(hook_arr.len(), 1, "{event}");
            let hook = hook_arr[0].as_object().unwrap();
            assert_eq!(hook["type"], "command");
            let command = hook["command"].as_str().unwrap();
            assert_eq!(command, "basaka-hook hook-forward");
            assert!(!command.contains('"'));
        }
        let pre = &hooks["PreToolUse"][0];
        assert_eq!(pre["matcher"], "*");
        let post = &hooks["PostToolUse"][0];
        assert_eq!(post["matcher"], "*");
        assert!(hooks["Stop"][0].get("matcher").is_none());
        assert!(hooks["UserPromptSubmit"][0].get("matcher").is_none());
        assert!(hooks["SessionStart"][0].get("matcher").is_none());
        let serialized = serde_json::to_string(&settings).unwrap();
        assert!(!serialized.contains("env"));
    }

    #[test]
    fn validate_hook_command_rejects_double_quotes_and_empty() {
        assert!(validate_hook_command("basaka-hook hook-forward").is_ok());
        assert!(validate_hook_command(&format!("\"{}\" hook", "basaka-hook")).is_err());
        assert!(validate_hook_command("   ").is_err());
        assert!(validate_hook_command("basaka-hook\nhook").is_err());
        let err = validate_hook_command("bad \"cmd\" placeholder-token").unwrap_err();
        assert!(!err.to_string().contains("placeholder-token"));
    }

    fn round_trip(raw: &str) -> HookEnvelope {
        let env = parse_hook_envelope(raw).unwrap();
        let value = serde_json::to_value(&env).unwrap();
        let back: HookEnvelope = parse_hook_envelope(&value.to_string()).unwrap();
        assert_eq!(back, env);
        assert_eq!(env.event_name(), env.hook_event_name);
        assert!(!env.session_id.is_empty());
        assert!(env.transcript_path.is_some());
        assert!(env.cwd.is_some());
        env
    }

    #[test]
    fn fixtures_round_trip_and_convert_to_signals() {
        let env = round_trip(SESSION_START_STARTUP);
        assert_eq!(env.hook_event_name, HookEventName::SessionStart);
        assert_eq!(
            hook_event_to_signals(&env),
            vec![AgentSignal::SessionStarted {
                source: "startup".into()
            }]
        );

        let env = round_trip(SESSION_START_RESUME);
        assert_eq!(
            hook_event_to_signals(&env),
            vec![AgentSignal::SessionStarted {
                source: "resume".into()
            }]
        );

        let env = round_trip(USER_PROMPT_SUBMIT);
        assert_eq!(env.permission_mode.as_deref(), Some("acceptEdits"));
        assert_eq!(hook_event_to_signals(&env), vec![AgentSignal::TurnStarted]);
        match &env.payload {
            HookPayload::UserPromptSubmit(p) => {
                assert!(p
                    .prompt
                    .as_deref()
                    .unwrap()
                    .starts_with("Use the Write tool"));
            }
            other => panic!("unexpected payload: {other:?}"),
        }

        for (raw, expected_tool) in [
            (PRE_TOOL_USE_WRITE, "Write"),
            (PRE_TOOL_USE_POWERSHELL, "PowerShell"),
            (PRE_TOOL_USE_AGENT, "Agent"),
        ] {
            let env = round_trip(raw);
            assert_eq!(env.hook_event_name, HookEventName::PreToolUse);
            let signals = hook_event_to_signals(&env);
            assert_eq!(signals.len(), 1);
            match &signals[0] {
                AgentSignal::ToolRequested { name, input_digest } => {
                    assert_eq!(name, expected_tool);
                    assert!(input_digest.starts_with("sha256:"));
                    assert_eq!(input_digest.len(), "sha256:".len() + 64);
                    let HookPayload::PreToolUse(p) = &env.payload else {
                        panic!("wrong payload");
                    };
                    assert_eq!(*input_digest, tool_input_digest(&p.tool_input));
                    assert!(p.tool_use_id.is_some());
                }
                other => panic!("unexpected signal: {other:?}"),
            }
        }

        for (raw, expected_tool) in [
            (POST_TOOL_USE_WRITE, "Write"),
            (POST_TOOL_USE_AGENT, "Agent"),
        ] {
            let env = round_trip(raw);
            assert_eq!(
                hook_event_to_signals(&env),
                vec![AgentSignal::ToolFinished {
                    name: expected_tool.into()
                }]
            );
            let HookPayload::PostToolUse(p) = &env.payload else {
                panic!("wrong payload");
            };
            assert!(p.tool_response.is_some());
            assert!(p.duration_ms.is_some());
        }

        let env = round_trip(POST_TOOL_USE_FAILURE);
        assert_eq!(
            hook_event_to_signals(&env),
            vec![AgentSignal::ToolFinished {
                name: "PowerShell".into()
            }]
        );
        let HookPayload::PostToolUseFailure(p) = &env.payload else {
            panic!("wrong payload");
        };
        assert_eq!(p.is_interrupt, Some(false));
        assert!(p.error.as_deref().unwrap().contains("probe-fail"));

        let env = round_trip(PERMISSION_REQUEST);
        assert_eq!(
            hook_event_to_signals(&env),
            vec![AgentSignal::PermissionRequested {
                tool: "Write".into()
            }]
        );
        let HookPayload::PermissionRequest(p) = &env.payload else {
            panic!("wrong payload");
        };
        assert!(p.permission_suggestions.as_ref().unwrap().len() == 1);

        let env = round_trip(SUBAGENT_START);
        assert_eq!(
            hook_event_to_signals(&env),
            vec![AgentSignal::SubagentStarted {
                agent_id: "adb464d7e80dd5736".into(),
                parent: None
            }]
        );

        let env = round_trip(SUBAGENT_STOP);
        assert_eq!(
            hook_event_to_signals(&env),
            vec![AgentSignal::SubagentStopped]
        );
        let HookPayload::SubagentStop(p) = &env.payload else {
            panic!("wrong payload");
        };
        assert_eq!(p.agent_id, "adb464d7e80dd5736");
        assert!(
            p.agent_transcript_path
                .as_ref()
                .unwrap()
                .ends_with("subagents\\agent-adb464d7e80dd5736.jsonl")
                || p.agent_transcript_path
                    .as_ref()
                    .unwrap()
                    .ends_with("subagents/agent-adb464d7e80dd5736.jsonl")
        );

        let env = round_trip(STOP);
        assert_eq!(
            hook_event_to_signals(&env),
            vec![AgentSignal::TurnCompleted]
        );
        let HookPayload::Stop(p) = &env.payload else {
            panic!("wrong payload");
        };
        assert_eq!(p.stop_hook_active, Some(false));

        for (raw, reason) in [
            (SESSION_END_OTHER, "other"),
            (SESSION_END_EXIT, "prompt_input_exit"),
        ] {
            let env = round_trip(raw);
            assert_eq!(
                hook_event_to_signals(&env),
                vec![AgentSignal::SessionEnded {
                    reason: reason.into()
                }]
            );
        }
    }

    #[test]
    fn parse_rejects_bad_input_and_unknown_events() {
        assert!(parse_hook_envelope("not json").is_err());
        assert!(parse_hook_envelope("[]").is_err());
        assert!(parse_hook_envelope(r#"{"hook_event_name":"Notification"}"#).is_err());

        let missing = r#"{"hook_event_name":"SessionStart","source":"startup"}"#;
        assert!(parse_hook_envelope(missing).is_err());

        let unknown = json!({
            "session_id": "s",
            "hook_event_name": "Notification",
            "message": "x"
        });
        let err = parse_hook_envelope(&unknown.to_string()).unwrap_err();
        assert!(err.to_string().contains("unsupported hook event"));

        let bad_payload = json!({
            "session_id": "s",
            "hook_event_name": "PreToolUse",
            "tool_name": 123
        });
        assert!(parse_hook_envelope(&bad_payload.to_string()).is_err());

        let minimal = json!({
            "session_id": "s",
            "hook_event_name": "SessionStart",
            "source": "startup"
        });
        let env = parse_hook_envelope(&minimal.to_string()).unwrap();
        assert_eq!(env.transcript_path, None);
        assert_eq!(env.cwd, None);
        assert_eq!(env.permission_mode, None);
    }

    #[test]
    fn digest_is_order_independent_for_object_keys() {
        let a = json!({"b": 1, "a": {"y": 2, "x": 1}});
        let b = json!({"a": {"x": 1, "y": 2}, "b": 1});
        assert_eq!(tool_input_digest(&a), tool_input_digest(&b));
        assert_ne!(
            tool_input_digest(&a),
            tool_input_digest(&json!({"b": 2, "a": 1}))
        );
    }

    #[test]
    fn built_hook_settings_can_drive_round_trip_for_mock_command() {
        let settings = build_hook_settings(&wiring());
        let commands: Vec<&str> = settings["hooks"]
            .as_object()
            .unwrap()
            .values()
            .flat_map(|entries| entries.as_array().unwrap())
            .flat_map(|entry| entry["hooks"].as_array().unwrap())
            .map(|hook| hook["command"].as_str().unwrap())
            .collect();
        assert_eq!(commands.len(), 10);
        assert!(commands.iter().all(|c| !c.contains('"')));
    }
}
