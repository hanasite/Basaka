//! Thin wrapper around the `git` executable.
//!
//! Every invocation uses an argv array (never a shell) and a fixed environment
//! so output stays parseable and git never prompts interactively.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use basaka_core::{BasakaError, Result};

/// Result of one git invocation. `stdout` stays raw bytes for `-z`/NUL parsers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CmdOutput {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl CmdOutput {
    /// Lossy UTF-8 view of `stdout`, for line-oriented plumbing output.
    pub fn stdout_lossy(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

/// Git command runner bound to one working directory.
#[derive(Debug, Clone)]
pub struct GitCmd {
    cwd: PathBuf,
    timeout: Option<Duration>,
    envs: Vec<(String, String)>,
}

impl GitCmd {
    pub fn new(cwd: impl Into<PathBuf>) -> Self {
        Self {
            cwd: cwd.into(),
            timeout: None,
            envs: Vec::new(),
        }
    }

    /// Add an environment override for every invocation of this runner.
    /// Applied on top of the hardened defaults.
    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.envs.push((key.into(), value.into()));
        self
    }

    /// Run with a wall-clock limit; expiry kills the process and returns
    /// [`BasakaError::Timeout`].
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    pub fn cwd(&self) -> &Path {
        &self.cwd
    }

    /// Run `git <args>` and return the exit code and captured output.
    pub fn run(&self, args: &[&str]) -> Result<CmdOutput> {
        self.run_with_stdin(args, None)
    }

    /// Run `git <args>`, writing `input` to stdin (closed on completion).
    ///
    /// The input is written from a detached thread so large payloads cannot
    /// deadlock against git's stdout/stderr pipes; a git that exits early
    /// yields a broken pipe, which is ignored.
    pub fn run_with_input(&self, args: &[&str], input: &[u8]) -> Result<CmdOutput> {
        self.run_with_stdin(args, Some(input))
    }

    /// Like [`GitCmd::run`], but maps a non-zero exit to
    /// [`BasakaError::CommandFailed`].
    pub fn run_checked(&self, args: &[&str]) -> Result<CmdOutput> {
        let out = self.run(args)?;
        if out.code != 0 {
            return Err(BasakaError::CommandFailed {
                code: out.code,
                stderr: out.stderr.trim().to_string(),
            });
        }
        Ok(out)
    }

    /// Build the configured `git` command. Inherited `GIT_*` repository
    /// overrides are cleared so every call operates on `cwd` only, and
    /// `GIT_OPTIONAL_LOCKS=0` keeps read-only commands (notably `status`)
    /// from taking the index lock or refreshing the index stat cache.
    fn build_command(&self, args: &[&str], stdin_piped: bool) -> Command {
        let mut command = Command::new("git");
        command
            .args(args)
            .current_dir(&self.cwd)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env("GIT_OPTIONAL_LOCKS", "0")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("LC_ALL", "C")
            .env("LANG", "C");
        for (key, value) in &self.envs {
            command.env(key, value);
        }
        command
            .stdin(if stdin_piped {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    }

    fn run_with_stdin(&self, args: &[&str], input: Option<&[u8]>) -> Result<CmdOutput> {
        if !self.cwd.is_dir() {
            return Err(BasakaError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("git cwd does not exist: {}", self.cwd.display()),
            )));
        }

        let mut command = self.build_command(args, input.is_some());
        let mut child = command.spawn().map_err(map_spawn_error)?;

        if let Some(bytes) = input {
            if let Some(mut stdin) = child.stdin.take() {
                let data = bytes.to_vec();
                std::thread::spawn(move || {
                    let _ = stdin.write_all(&data);
                });
            }
        }

        match self.timeout {
            None => {
                let output = child.wait_with_output().map_err(BasakaError::Io)?;
                Ok(CmdOutput {
                    code: output.status.code().unwrap_or(-1),
                    stdout: output.stdout,
                    stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                })
            }
            Some(timeout) => self.run_with_timeout(&mut child, timeout),
        }
    }

    fn run_with_timeout(
        &self,
        child: &mut std::process::Child,
        timeout: Duration,
    ) -> Result<CmdOutput> {
        let stdout_pipe = child.stdout.take();
        let stderr_pipe = child.stderr.take();
        let stdout_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stdout_pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });
        let stderr_reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut pipe) = stderr_pipe {
                let _ = pipe.read_to_end(&mut buf);
            }
            buf
        });

        let deadline = Instant::now() + timeout;
        let status = loop {
            match child.try_wait().map_err(BasakaError::Io)? {
                Some(status) => break status,
                None => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        // Reader threads are detached: a killed git may leave a
                        // grandchild holding the pipe open; they finish on close.
                        return Err(BasakaError::Timeout);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        };

        let stdout = stdout_reader.join().unwrap_or_default();
        let stderr = stderr_reader.join().unwrap_or_default();
        Ok(CmdOutput {
            code: status.code().unwrap_or(-1),
            stdout,
            stderr: String::from_utf8_lossy(&stderr).into_owned(),
        })
    }
}

fn map_spawn_error(err: std::io::Error) -> BasakaError {
    if err.kind() == std::io::ErrorKind::NotFound {
        BasakaError::GitNotFound
    } else {
        BasakaError::Io(err)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::ffi::OsString;

    #[test]
    fn command_sets_optional_locks_and_clears_inherited_git_env() {
        let cmd = GitCmd::new(".");
        let command = cmd.build_command(&["status"], false);
        let envs: HashMap<OsString, Option<OsString>> = command
            .get_envs()
            .map(|(key, value)| (key.to_os_string(), value.map(|v| v.to_os_string())))
            .collect();

        assert_eq!(
            envs.get(&OsString::from("GIT_OPTIONAL_LOCKS")),
            Some(&Some(OsString::from("0")))
        );
        assert_eq!(
            envs.get(&OsString::from("GIT_TERMINAL_PROMPT")),
            Some(&Some(OsString::from("0")))
        );
        for key in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
        ] {
            assert_eq!(
                envs.get(&OsString::from(key)),
                Some(&None),
                "{key} must be removed from the spawned git environment"
            );
        }
    }
}
