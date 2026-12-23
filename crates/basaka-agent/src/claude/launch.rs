//! Claude Code launch plan construction, provider env handling, and isolated
//! config directory seeding.

use std::collections::BTreeMap;
use std::fmt;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use basaka_core::agent::{AgentProfile, IsolationMode};
use basaka_core::error::BasakaError;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::adapter::{LaunchContext, LaunchPlan};
use crate::claude::hooks::{build_hook_settings, validate_hook_command};

/// Profile env key / process env override selecting the claude executable.
pub const CLAUDE_BIN_ENV: &str = "BASAKA_CLAUDE_BIN";

/// Direct override for the user settings file whose `env` block is read.
pub const USER_CLAUDE_SETTINGS_ENV: &str = "BASAKA_USER_CLAUDE_SETTINGS";

/// Claude Code config directory override (isolates settings/transcripts).
pub const CLAUDE_CONFIG_DIR_ENV: &str = "CLAUDE_CONFIG_DIR";

/// Hook-only settings file passed via `--settings` under the config dir.
pub const HOOK_SETTINGS_FILE: &str = "basaka-hooks.json";

/// Provider settings file under the config dir.
pub const SETTINGS_FILE: &str = "settings.json";

/// Onboarding/trust seed file under the config dir.
pub const CLAUDE_JSON_FILE: &str = ".claude.json";

/// Outer Claude Code session variables stripped from the child environment so
/// nested launches do not inherit the host session (probe sec. 0).
pub const NESTED_CLAUDE_ENV_REMOVED: [&str; 12] = [
    "CLAUDECODE",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_CHILD_NOTES_DIR",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
    "CLAUDE_EFFORT",
    "CLAUDE_PID",
];

/// Provider env values read from `~/.claude/settings.json`.
///
/// `Debug` prints key names only; values are never formatted. Not `Serialize`
/// to prevent accidental persistence into logs or events.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct ProviderEnv(BTreeMap<String, String>);

impl ProviderEnv {
    pub fn new(values: BTreeMap<String, String>) -> Self {
        Self(values)
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }

    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.0.keys().map(String::as_str)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }

    pub fn as_map(&self) -> &BTreeMap<String, String> {
        &self.0
    }

    pub fn into_map(self) -> BTreeMap<String, String> {
        self.0
    }
}

impl fmt::Debug for ProviderEnv {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProviderEnv")
            .field("keys", &self.0.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

/// Default path of the user Claude settings file: `<CLAUDE_CONFIG_DIR>/settings.json`
/// when that variable is set, otherwise `~/.claude/settings.json`.
pub fn default_user_settings_path() -> Option<PathBuf> {
    if let Some(override_path) = std::env::var_os(USER_CLAUDE_SETTINGS_ENV) {
        if !override_path.is_empty() {
            return Some(PathBuf::from(override_path));
        }
    }
    if let Some(config_dir) = std::env::var_os(CLAUDE_CONFIG_DIR_ENV) {
        if !config_dir.is_empty() {
            return Some(PathBuf::from(config_dir).join(SETTINGS_FILE));
        }
    }
    #[cfg(windows)]
    let home = std::env::var_os("USERPROFILE")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("HOME").filter(|v| !v.is_empty()))?;
    #[cfg(not(windows))]
    let home = std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()))?;
    Some(PathBuf::from(home).join(".claude").join("settings.json"))
}

/// Reads the `env` map from a Claude settings file.
///
/// Only string values are kept; other top-level settings (including user
/// `hooks`) are ignored. A missing file yields an empty map. Values are never
/// included in error messages or `Debug` output.
pub fn read_provider_env(user_settings_path: &Path) -> Result<ProviderEnv, BasakaError> {
    let raw = match std::fs::read_to_string(user_settings_path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == ErrorKind::NotFound => return Ok(ProviderEnv::default()),
        Err(err) => return Err(err.into()),
    };
    let value: Value = serde_json::from_str(&raw)?;
    let mut values = BTreeMap::new();
    if let Some(env) = value.get("env").and_then(Value::as_object) {
        for (key, entry) in env {
            if let Some(text) = entry.as_str() {
                values.insert(key.clone(), text.to_string());
            }
        }
    }
    Ok(ProviderEnv(values))
}

/// Forward-slash path key used in `.claude.json` `projects` (probe sec. 6.1).
pub fn claude_config_path_key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

fn read_json_object_or_empty(path: &Path) -> Result<Value, BasakaError> {
    match std::fs::read_to_string(path) {
        Ok(raw) => {
            let value: Value = serde_json::from_str(&raw)?;
            if !value.is_object() {
                return Err(BasakaError::Internal(format!(
                    "config file is not a JSON object: {}",
                    path.display()
                )));
            }
            Ok(value)
        }
        Err(err) if err.kind() == ErrorKind::NotFound => Ok(json!({})),
        Err(err) => Err(err.into()),
    }
}

fn write_file_private(path: &Path, bytes: &[u8]) -> Result<(), BasakaError> {
    std::fs::write(path, bytes)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(path)?.permissions();
        perms.set_mode(0o600);
        std::fs::set_permissions(path, perms)?;
    }
    Ok(())
}

/// Writes `<config_dir>/settings.json` with the provider `env` block,
/// preserving unrelated existing settings and `--settings`-compatible shape.
///
/// The token is persisted only inside the isolated config dir (never logs or
/// repository files); created mode is 0600 on Unix.
pub fn write_provider_settings(
    config_dir: &Path,
    provider: &ProviderEnv,
) -> Result<(), BasakaError> {
    if provider.is_empty() {
        return Ok(());
    }
    let path = config_dir.join(SETTINGS_FILE);
    let mut root = read_json_object_or_empty(&path)?;
    let obj = root
        .as_object_mut()
        .ok_or_else(|| BasakaError::Internal("settings.json is not a JSON object".into()))?;
    let mut env_map: Map<String, Value> = match obj.get("env") {
        Some(Value::Object(existing)) => existing.clone(),
        Some(_) => {
            return Err(BasakaError::Internal(
                "existing settings.json env is not an object".into(),
            ))
        }
        None => Map::new(),
    };
    for (key, value) in provider.iter() {
        env_map.insert(key.to_string(), Value::String(value.to_string()));
    }
    obj.insert("env".into(), Value::Object(env_map));
    let bytes = serde_json::to_vec_pretty(&root)?;
    write_file_private(&path, &bytes)
}

/// Seeds `<config_dir>/.claude.json` with onboarding completion and workspace
/// trust for `worktree_path` using forward-slash project keys.
///
/// Probe sec. 6.1 verified this is required for interactive PTY launches; its
/// effect on `-p` launches is [pending verification].
pub fn ensure_trust_seed(config_dir: &Path, worktree_path: &Path) -> Result<(), BasakaError> {
    let path = config_dir.join(CLAUDE_JSON_FILE);
    let mut root = read_json_object_or_empty(&path)?;
    let obj = root
        .as_object_mut()
        .ok_or_else(|| BasakaError::Internal(".claude.json is not a JSON object".into()))?;
    obj.insert("hasCompletedOnboarding".into(), Value::Bool(true));
    let key = claude_config_path_key(worktree_path);
    let projects = obj
        .entry("projects".to_string())
        .or_insert_with(|| Value::Object(Map::new()));
    let projects = projects
        .as_object_mut()
        .ok_or_else(|| BasakaError::Internal(".claude.json projects is not an object".into()))?;
    let project = projects
        .entry(key)
        .or_insert_with(|| Value::Object(Map::new()));
    let project = project.as_object_mut().ok_or_else(|| {
        BasakaError::Internal(".claude.json project entry is not an object".into())
    })?;
    project.insert("hasTrustDialogAccepted".into(), Value::Bool(true));
    let bytes = serde_json::to_vec_pretty(&root)?;
    std::fs::write(&path, bytes)?;
    Ok(())
}

/// PATH separator for the current platform.
const PATH_SEPARATOR: char = if cfg!(windows) { ';' } else { ':' };

/// Host PATH variable name, preserving the platform's casing (Windows uses
/// `Path` in environments; Rust env lookups are case-insensitive but
/// `Command::env` keys are passed through).
fn host_path_key() -> String {
    std::env::vars_os()
        .map(|(key, _)| key)
        .find(|key| key.to_string_lossy().eq_ignore_ascii_case("PATH"))
        .map(|key| key.to_string_lossy().into_owned())
        .unwrap_or_else(|| "PATH".to_string())
}

/// Prepends `dir` to the child `PATH` in `env`, keeping any existing entry
/// (from `env` or the host environment) after it.
fn prepend_child_path(env: &mut BTreeMap<String, String>, dir: &Path) -> Result<(), BasakaError> {
    let dir_text = dir.to_string_lossy();
    if dir_text.is_empty() || dir_text.contains(PATH_SEPARATOR) {
        return Err(BasakaError::Internal(format!(
            "hook shim directory cannot be added to PATH: {}",
            dir.display()
        )));
    }
    let key = env
        .keys()
        .find(|key| key.eq_ignore_ascii_case("PATH"))
        .cloned()
        .unwrap_or_else(host_path_key);
    let existing = env
        .get(&key)
        .cloned()
        .or_else(|| std::env::var_os(&key).map(|value| value.to_string_lossy().into_owned()))
        .unwrap_or_default();
    let value = if existing.is_empty() {
        dir_text.into_owned()
    } else {
        format!("{dir_text}{PATH_SEPARATOR}{existing}")
    };
    env.insert(key, value);
    Ok(())
}

fn effective_session_args(ctx: &LaunchContext) -> Result<(Vec<String>, String), BasakaError> {
    if let Some(resume) = &ctx.resume_session_id {
        if resume.trim().is_empty() {
            return Err(BasakaError::Internal(
                "resume_session_id must not be empty".into(),
            ));
        }
        return Ok((vec!["--resume".to_string(), resume.clone()], resume.clone()));
    }
    let id = match &ctx.new_session_id {
        Some(id) => {
            if Uuid::parse_str(id).is_err() {
                return Err(BasakaError::Internal(
                    "new_session_id must be a valid UUID".into(),
                ));
            }
            id.clone()
        }
        None => Uuid::new_v4().to_string(),
    };
    Ok((vec!["--session-id".to_string(), id.clone()], id))
}

/// Builds the Claude Code launch plan.
///
/// Program selection: `profile.env["BASAKA_CLAUDE_BIN"]` (removed from child
/// env) > `default_program`. Session selection: `resume_session_id` takes
/// precedence over `new_session_id`; if neither is set a uuid v4 is generated.
///
/// Isolation: in `Isolated` mode the adapter writes `<config_dir>/settings.json`
/// (provider env) and `<config_dir>/.claude.json` (trust seed) and the hook
/// settings file into `config_dir`. In `Shared` mode `config_dir` is the
/// user's real Claude config dir and is never written; hook settings go to
/// `hook_settings_dir` (required when hook wiring is present) and provider env
/// is injected dynamically into the child environment only.
pub(crate) fn build_claude_launch(
    default_program: &Path,
    user_settings_path_override: Option<&Path>,
    profile: &AgentProfile,
    ctx: &LaunchContext,
) -> Result<LaunchPlan, BasakaError> {
    let (mut args, effective_session_id) = effective_session_args(ctx)?;
    let program = profile
        .env
        .get(CLAUDE_BIN_ENV)
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| default_program.to_path_buf());

    let isolated = ctx.isolation == IsolationMode::Isolated;
    if isolated {
        std::fs::create_dir_all(&ctx.config_dir)?;
    }
    let settings_path = user_settings_path_override
        .map(Path::to_path_buf)
        .or_else(|| {
            ctx.user_config_dir
                .as_ref()
                .map(|dir| dir.join(SETTINGS_FILE))
        })
        .or_else(default_user_settings_path);
    let provider_env = match &settings_path {
        Some(path) => read_provider_env(path)?,
        None => ProviderEnv::default(),
    };
    if isolated {
        write_provider_settings(&ctx.config_dir, &provider_env)?;
        ensure_trust_seed(&ctx.config_dir, &ctx.worktree_path)?;
    }

    args.extend(profile.extra_args.iter().cloned());
    if let Some(hook) = &ctx.hook {
        validate_hook_command(&hook.command)?;
        let settings_dir = if isolated {
            ctx.config_dir.clone()
        } else {
            match &ctx.hook_settings_dir {
                Some(dir) => dir.clone(),
                None => {
                    return Err(BasakaError::Internal(
                        "shared config mode requires hook_settings_dir for hook settings".into(),
                    ))
                }
            }
        };
        std::fs::create_dir_all(&settings_dir)?;
        let hook_settings_path = settings_dir.join(HOOK_SETTINGS_FILE);
        let body = build_hook_settings(hook);
        std::fs::write(&hook_settings_path, serde_json::to_vec_pretty(&body)?)?;
        args.push("--settings".to_string());
        args.push(hook_settings_path.to_string_lossy().into_owned());
    }

    let mut env = BTreeMap::new();
    for (key, value) in provider_env.iter() {
        env.insert(key.to_string(), value.to_string());
    }
    for (key, value) in &profile.env {
        if key == CLAUDE_BIN_ENV {
            continue;
        }
        env.insert(key.clone(), value.clone());
    }
    if let Some(hook) = &ctx.hook {
        for (key, value) in &hook.env {
            env.insert(key.clone(), value.clone());
        }
    }
    env.insert(
        "CLAUDE_CONFIG_DIR".to_string(),
        ctx.config_dir.to_string_lossy().into_owned(),
    );
    if let Some(shim_dir) = ctx.hook.as_ref().and_then(|hook| hook.shim_dir.as_deref()) {
        prepend_child_path(&mut env, shim_dir)?;
    }

    Ok(LaunchPlan {
        program,
        args,
        env,
        env_removed: NESTED_CLAUDE_ENV_REMOVED
            .iter()
            .map(|name| name.to_string())
            .collect(),
        cwd: ctx.worktree_path.clone(),
        config_dir: Some(ctx.config_dir.clone()),
        session_id: Some(effective_session_id),
    })
}
