//! Isolation config directory management.
//!
//! Every conversation gets its own Claude Code config directory under the
//! Basaka home (`BASAKA_HOME` override, otherwise the platform app-data dir).
//! Isolation mode A (default) uses that per-conversation directory; mode B
//! (`shared`) reuses the user's real Claude config dir.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use basaka_core::agent::IsolationMode;
use basaka_core::{BasakaError, Result};

/// Environment variable overriding the Basaka application data directory.
pub const BASAKA_HOME_ENV: &str = "BASAKA_HOME";

/// Claude Code config directory override (the user's config dir when set).
pub const CLAUDE_CONFIG_DIR_ENV: &str = "CLAUDE_CONFIG_DIR";

/// Environment variable selecting the default isolation mode
/// (`isolated` | `shared`).
pub const BASAKA_ISOLATION_ENV: &str = "BASAKA_ISOLATION";

fn env_os(key: &str) -> Option<OsString> {
    std::env::var_os(key).filter(|value| !value.is_empty())
}

fn home_from(lookup: &dyn Fn(&str) -> Option<OsString>) -> Result<PathBuf> {
    if let Some(value) = lookup(BASAKA_HOME_ENV) {
        return Ok(PathBuf::from(value));
    }
    #[cfg(windows)]
    {
        if let Some(local) = lookup("LOCALAPPDATA") {
            return Ok(PathBuf::from(local).join("Basaka"));
        }
        if let Some(profile) = lookup("USERPROFILE") {
            return Ok(PathBuf::from(profile)
                .join("AppData")
                .join("Local")
                .join("Basaka"));
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Some(home) = lookup("HOME") {
            return Ok(PathBuf::from(home)
                .join("Library")
                .join("Application Support")
                .join("Basaka"));
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Some(data) = lookup("XDG_DATA_HOME") {
            return Ok(PathBuf::from(data).join("basaka"));
        }
        if let Some(home) = lookup("HOME") {
            return Ok(PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("basaka"));
        }
    }
    Err(BasakaError::Internal(
        "cannot determine Basaka home directory; set BASAKA_HOME".into(),
    ))
}

/// Resolve the Basaka application data directory.
pub fn basaka_home() -> Result<PathBuf> {
    home_from(&env_os)
}

fn user_home_from(lookup: &dyn Fn(&str) -> Option<OsString>) -> Result<PathBuf> {
    #[cfg(windows)]
    let home = lookup("USERPROFILE").or_else(|| lookup("HOME"));
    #[cfg(not(windows))]
    let home = lookup("HOME").or_else(|| lookup("USERPROFILE"));
    home.map(PathBuf::from)
        .ok_or_else(|| BasakaError::Internal("cannot determine user home directory".into()))
}

/// Resolve the user's home directory.
pub fn user_home_dir() -> Result<PathBuf> {
    user_home_from(&env_os)
}

/// Resolve the user's Claude config directory for a lookup function:
/// `CLAUDE_CONFIG_DIR` when set, otherwise `<home>/.claude`.
pub fn user_claude_config_dir_from(lookup: &dyn Fn(&str) -> Option<OsString>) -> Result<PathBuf> {
    if let Some(value) = lookup(CLAUDE_CONFIG_DIR_ENV) {
        return Ok(PathBuf::from(value));
    }
    Ok(user_home_from(lookup)?.join(".claude"))
}

/// Resolve the user's real Claude config dir (`CLAUDE_CONFIG_DIR` or
/// `~/.claude`). Shared isolation mode (B) uses this directory directly.
pub fn user_claude_config_dir() -> Result<PathBuf> {
    user_claude_config_dir_from(&env_os)
}

/// Parse an isolation mode string; anything other than `shared` is isolated.
pub fn parse_isolation_mode(raw: &str) -> IsolationMode {
    if raw.trim().eq_ignore_ascii_case("shared") {
        IsolationMode::Shared
    } else {
        IsolationMode::Isolated
    }
}

/// Default isolation mode from `BASAKA_ISOLATION` (default isolated).
pub fn isolation_from_env() -> IsolationMode {
    env_os(BASAKA_ISOLATION_ENV)
        .and_then(|value| value.into_string().ok())
        .map(|value| parse_isolation_mode(&value))
        .unwrap_or_default()
}

fn validate_conversation_id(conversation_id: &str) -> Result<()> {
    let valid = !conversation_id.is_empty()
        && conversation_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if !valid {
        return Err(BasakaError::Internal(format!(
            "invalid conversation id for config directory: {conversation_id:?}"
        )));
    }
    Ok(())
}

/// Path of the isolated Claude config dir for a conversation inside `home`.
pub fn config_dir_in(home: &Path, conversation_id: &str) -> Result<PathBuf> {
    validate_conversation_id(conversation_id)?;
    Ok(home
        .join("conversations")
        .join(conversation_id)
        .join("claude"))
}

/// Resolve and create the isolated Claude config dir for a conversation
/// under the Basaka home (`BASAKA_HOME` override or platform app-data dir).
pub fn config_dir_for(conversation_id: &str) -> Result<PathBuf> {
    let home = basaka_home()?;
    let dir = config_dir_in(&home, conversation_id)?;
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

/// Path of the persisted memory baseline manifest for a conversation under
/// the Basaka home.
pub fn memory_baseline_in(home: &Path, conversation_id: &str) -> Result<PathBuf> {
    validate_conversation_id(conversation_id)?;
    Ok(home
        .join("conversations")
        .join(conversation_id)
        .join("memory-baseline.json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn basaka_home_env_override_wins() {
        let lookup = |key: &str| match key {
            "BASAKA_HOME" => Some(OsString::from("/tmp/custom-basaka")),
            _ => None,
        };
        assert_eq!(
            home_from(&lookup).unwrap(),
            PathBuf::from("/tmp/custom-basaka")
        );
    }

    #[test]
    fn basaka_home_default_uses_platform_app_data() {
        let mut vars = HashMap::new();
        vars.insert("LOCALAPPDATA", OsString::from("C:/Users/x/AppData/Local"));
        vars.insert("HOME", OsString::from("/home/x"));
        vars.insert("USERPROFILE", OsString::from("C:/Users/x"));
        let lookup = |key: &str| vars.get(key).cloned();
        let home = home_from(&lookup).unwrap();
        #[cfg(windows)]
        assert_eq!(home, PathBuf::from("C:/Users/x/AppData/Local/Basaka"));
        #[cfg(target_os = "macos")]
        assert_eq!(
            home,
            PathBuf::from("/home/x/Library/Application Support/Basaka")
        );
        #[cfg(all(unix, not(target_os = "macos")))]
        assert_eq!(home, PathBuf::from("/home/x/.local/share/basaka"));
    }

    #[test]
    fn config_dir_in_is_per_conversation_and_rejects_traversal() {
        let home = Path::new("/tmp/basaka-home");
        let dir = config_dir_in(home, "conv_abc").unwrap();
        assert_eq!(
            dir,
            home.join("conversations").join("conv_abc").join("claude")
        );
        assert!(config_dir_in(home, "").is_err());
        assert!(config_dir_in(home, "../escape").is_err());
        assert!(config_dir_in(home, "a/b").is_err());
        assert!(config_dir_in(home, "a\\b").is_err());
        assert!(config_dir_in(home, "C:tmp").is_err());
        assert!(config_dir_in(home, "a:b").is_err());
        assert!(config_dir_in(home, ".").is_err());
        assert!(config_dir_in(home, "conv space").is_err());
        assert!(config_dir_in(home, "Conv-123_ok").is_ok());
    }

    #[test]
    fn config_dir_for_respects_basaka_home_env() {
        let _guard = ENV_LOCK.lock().unwrap_or_else(|p| p.into_inner());
        let base = std::env::temp_dir().join(format!(
            "basaka-config-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        std::fs::create_dir_all(&base).unwrap();
        let previous = std::env::var_os(BASAKA_HOME_ENV);
        std::env::set_var(BASAKA_HOME_ENV, &base);
        let result = config_dir_for("conv_env_test");
        match previous {
            Some(value) => std::env::set_var(BASAKA_HOME_ENV, value),
            None => std::env::remove_var(BASAKA_HOME_ENV),
        }
        let dir = result.unwrap();
        assert_eq!(
            dir,
            base.join("conversations")
                .join("conv_env_test")
                .join("claude")
        );
        assert!(dir.is_dir());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn user_claude_config_dir_prefers_env_override() {
        let mut vars = HashMap::new();
        vars.insert("HOME", OsString::from("/home/x"));
        vars.insert("USERPROFILE", OsString::from("C:/Users/x"));
        {
            let lookup = |key: &str| vars.get(key).cloned();
            let dir = user_claude_config_dir_from(&lookup).unwrap();
            #[cfg(windows)]
            assert_eq!(dir, PathBuf::from("C:/Users/x/.claude"));
            #[cfg(not(windows))]
            assert_eq!(dir, PathBuf::from("/home/x/.claude"));
        }

        vars.insert(CLAUDE_CONFIG_DIR_ENV, OsString::from("/tmp/custom-claude"));
        let lookup = |key: &str| vars.get(key).cloned();
        assert_eq!(
            user_claude_config_dir_from(&lookup).unwrap(),
            PathBuf::from("/tmp/custom-claude")
        );
    }

    #[test]
    fn isolation_mode_parsing_defaults_to_isolated() {
        assert_eq!(parse_isolation_mode("shared"), IsolationMode::Shared);
        assert_eq!(parse_isolation_mode(" SHARED "), IsolationMode::Shared);
        assert_eq!(parse_isolation_mode("isolated"), IsolationMode::Isolated);
        assert_eq!(parse_isolation_mode("anything"), IsolationMode::Isolated);
        assert_eq!(IsolationMode::default(), IsolationMode::Isolated);
    }

    #[test]
    fn memory_baseline_path_rejects_traversal() {
        let home = Path::new("/tmp/basaka-home");
        assert_eq!(
            memory_baseline_in(home, "conv_1").unwrap(),
            home.join("conversations")
                .join("conv_1")
                .join("memory-baseline.json")
        );
        assert!(memory_baseline_in(home, "../escape").is_err());
        assert!(memory_baseline_in(home, "").is_err());
    }
}
