//! Claude Code executable detection (`claude --version`).

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::adapter::AgentDetect;

/// Extracts the first semver-like token from `claude --version` output,
/// e.g. `"2.1.357 (Claude Code)"` -> `Some("2.1.357")`.
pub fn parse_version(output: &str) -> Option<String> {
    for raw in output.split_whitespace() {
        let token: String = raw
            .chars()
            .skip_while(|c| !c.is_ascii_digit())
            .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
            .collect();
        if token.is_empty() {
            continue;
        }
        let core = token.split(['-', '+']).next().unwrap_or(&token);
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() == 3
            && parts
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
        {
            return Some(token);
        }
    }
    None
}

fn candidate_names(program: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    #[cfg(windows)]
    {
        if program.extension().is_none() {
            for ext in ["exe", "cmd", "bat"] {
                candidates.push(PathBuf::from(format!("{}.{ext}", program.display())));
            }
        }
    }
    candidates.push(program.to_path_buf());
    candidates
}

fn resolve_program(program: &Path) -> Option<PathBuf> {
    let explicit_path = program.is_absolute()
        || program.components().count() > 1
        || program
            .parent()
            .is_some_and(|parent| !parent.as_os_str().is_empty());
    if explicit_path {
        return candidate_names(program)
            .into_iter()
            .find(|candidate| candidate.is_file());
    }
    let path_env = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_env) {
        if dir.as_os_str().is_empty() {
            continue;
        }
        for name in candidate_names(program) {
            let candidate = dir.join(&name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

fn version_command(program: &Path) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let ext = program
            .extension()
            .and_then(|ext| ext.to_str())
            .map(|ext| ext.to_ascii_lowercase());
        let mut command = if matches!(ext.as_deref(), Some("cmd") | Some("bat")) {
            let mut command = Command::new("cmd");
            command.arg("/C").arg(program).arg("--version");
            command
        } else {
            let mut command = Command::new(program);
            command.arg("--version");
            command
        };
        command.creation_flags(CREATE_NO_WINDOW);
        command
    }
    #[cfg(not(windows))]
    {
        let mut command = Command::new(program);
        command.arg("--version");
        command
    }
}

/// Runs `program --version` and parses the version.
///
/// Missing executables return `installed: false`. If the executable is found
/// but produces no parseable version, `installed` is still true with
/// `version: None`.
pub fn detect_program(program: &Path) -> AgentDetect {
    let Some(resolved) = resolve_program(program) else {
        return AgentDetect {
            installed: false,
            version: None,
            path: None,
        };
    };
    let version = match version_command(&resolved).output() {
        Ok(output) => {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            parse_version(&stdout).or_else(|| parse_version(&stderr))
        }
        Err(_) => None,
    };
    AgentDetect {
        installed: true,
        version,
        path: Some(resolved),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let mut dir = std::env::temp_dir();
            dir.push(format!(
                "basaka-agent-detect-{name}-{}-{}",
                std::process::id(),
                TEMP_COUNTER.fetch_add(1, Ordering::SeqCst)
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn parse_version_handles_probe_output() {
        assert_eq!(
            parse_version("2.1.357 (Claude Code)\n").as_deref(),
            Some("2.1.357")
        );
        assert_eq!(parse_version("2.1.357").as_deref(), Some("2.1.357"));
        assert_eq!(
            parse_version("Claude Code 2.1.357").as_deref(),
            Some("2.1.357")
        );
        assert_eq!(
            parse_version("2.1.357-beta.1 (Claude Code)").as_deref(),
            Some("2.1.357-beta.1")
        );
        assert_eq!(parse_version("claude version unknown"), None);
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn detect_missing_program_reports_not_installed() {
        let temp = TempDir::new("missing");
        let missing = temp.0.join("definitely-not-claude");
        let detect = detect_program(&missing);
        assert!(!detect.installed);
        assert_eq!(detect.version, None);
        assert_eq!(detect.path, None);
    }

    #[test]
    fn detect_fake_claude_reports_installed_version() {
        let temp = TempDir::new("fake");
        #[cfg(windows)]
        let program = {
            let path = temp.0.join("fake-claude.cmd");
            fs::write(&path, "@echo off\r\necho 2.1.357 (Claude Code)\r\n").unwrap();
            path
        };
        #[cfg(not(windows))]
        let program = {
            use std::os::unix::fs::PermissionsExt;
            let path = temp.0.join("fake-claude");
            fs::write(&path, "#!/bin/sh\necho '2.1.357 (Claude Code)'\n").unwrap();
            let mut perms = fs::metadata(&path).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&path, perms).unwrap();
            path
        };
        let detect = detect_program(&program);
        assert!(detect.installed);
        assert_eq!(detect.version.as_deref(), Some("2.1.357"));
        assert_eq!(detect.path, Some(program));
    }
}
