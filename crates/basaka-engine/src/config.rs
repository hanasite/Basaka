//! Isolation config directory management.
//!
//! Every conversation gets its own Claude Code config directory under the
//! Basaka home (`BASAKA_HOME` override, otherwise the platform app-data dir).
//! Task 3 always uses isolated config dirs; shared-config mode is Task 4.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use basaka_core::{BasakaError, Result};

/// Environment variable overriding the Basaka application data directory.
pub const BASAKA_HOME_ENV: &str = "BASAKA_HOME";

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

fn validate_conversation_id(conversation_id: &str) -> Result<()> {
    if conversation_id.is_empty()
        || conversation_id.contains('/')
        || conversation_id.contains('\\')
        || conversation_id.contains("..")
        || conversation_id.contains('\0')
    {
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
}
