//! Lightweight append-only engine logging plus a secret-free log/diagnostics
//! export for bug reports.
//!
//! Call sites must never pass tokens, hook bodies, or env values as log
//! messages; the exporter itself only copies log files and writes a small
//! environment summary (version/os/arch/git version).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use basaka_core::{BasakaError, Result};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};

/// Current log file name inside the logs directory.
pub const LOG_FILE_NAME: &str = "engine.log";
/// Rotate `engine.log` to `engine.log.1` before a write would exceed this size.
pub const LOG_ROTATE_BYTES: u64 = 2 * 1024 * 1024;
/// Env override for the logs directory.
pub const BASAKA_LOG_DIR_ENV: &str = "BASAKA_LOG_DIR";

static LOG_DIR: OnceLock<PathBuf> = OnceLock::new();
static WRITE_LOCK: Mutex<()> = Mutex::new(());

fn home_dir() -> Result<PathBuf> {
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE").filter(|value| !value.is_empty()))
        .map(PathBuf::from)
        .ok_or_else(|| BasakaError::Internal("cannot determine home directory".into()))
}

/// Logs directory: `BASAKA_LOG_DIR` else `<home>/.basaka/logs`.
pub fn logs_dir() -> Result<PathBuf> {
    if let Ok(raw) = std::env::var(BASAKA_LOG_DIR_ENV) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }
    Ok(home_dir()?.join(".basaka").join("logs"))
}

fn current_log_dir() -> Option<PathBuf> {
    if let Some(dir) = LOG_DIR.get() {
        return Some(dir.clone());
    }
    logs_dir().ok()
}

fn sanitize(raw: &str) -> String {
    raw.chars()
        .map(|c| if c == '\r' || c == '\n' { ' ' } else { c })
        .collect()
}

/// Append one line to `engine.log` (rotating at [`LOG_ROTATE_BYTES`]) and
/// echo it to stderr. I/O failures are ignored so logging can never take the
/// engine down.
pub fn log_line(level: &str, category: &str, message: &str) {
    let ts = Utc::now().format("%Y-%m-%dT%H:%M:%SZ");
    let level = sanitize(level);
    let category = sanitize(category);
    let message = sanitize(message);
    let line = format!("{ts} {level} [{category}] {message}\n");
    eprint!("{line}");
    let _ = append_line(&line);
}

fn append_line(line: &str) -> std::io::Result<()> {
    let Some(dir) = current_log_dir() else {
        return Ok(());
    };
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    std::fs::create_dir_all(&dir)?;
    let path = dir.join(LOG_FILE_NAME);
    let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
    if size > 0 && size + line.len() as u64 > LOG_ROTATE_BYTES {
        let rotated = dir.join(format!("{LOG_FILE_NAME}.1"));
        let _ = std::fs::remove_file(&rotated);
        std::fs::rename(&path, &rotated)?;
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)?;
    file.write_all(line.as_bytes())?;
    file.flush()
}

/// Create the logs directory, pin it for this process and write a startup
/// line. Safe to call once at server/CLI startup.
pub fn init_logging() -> Result<()> {
    let dir = logs_dir()?;
    std::fs::create_dir_all(&dir)?;
    let _ = LOG_DIR.set(dir);
    log_line(
        "info",
        "engine",
        &format!("logging initialized version={}", env!("CARGO_PKG_VERSION")),
    );
    Ok(())
}

/// Result of `basaka logs export`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ExportReport {
    pub output_dir: PathBuf,
    pub files: Vec<String>,
    pub diagnostics_path: PathBuf,
}

#[derive(Debug, Serialize)]
struct Diagnostics {
    basaka_version: String,
    os: String,
    arch: String,
    git_version: Option<String>,
    exported_at: String,
    log_files: Vec<String>,
}

fn git_version() -> Option<String> {
    let output = std::process::Command::new("git")
        .arg("--version")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    text.lines().next().map(|line| line.trim().to_string())
}

/// Copy every `*.log*` file from the logs directory into `output_dir/logs/`
/// and write `output_dir/diagnostics.json`.
pub fn export_logs(output_dir: &Path) -> Result<ExportReport> {
    let source_dir = logs_dir()?;
    if !source_dir.is_dir() {
        return Err(BasakaError::Internal(format!(
            "log directory not found: {}",
            source_dir.display()
        )));
    }
    let logs_out = output_dir.join("logs");
    std::fs::create_dir_all(&logs_out)?;

    let mut entries: Vec<PathBuf> = std::fs::read_dir(&source_dir)?
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.is_file())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .map(|name| name.contains(".log"))
                .unwrap_or(false)
        })
        .collect();
    entries.sort();

    let mut files = Vec::new();
    for path in entries {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("unknown.log")
            .to_string();
        std::fs::copy(&path, logs_out.join(&name))?;
        files.push(format!("logs/{name}"));
    }

    let diagnostics = Diagnostics {
        basaka_version: env!("CARGO_PKG_VERSION").to_string(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        git_version: git_version(),
        exported_at: Utc::now().to_rfc3339_opts(SecondsFormat::Secs, true),
        log_files: files.clone(),
    };
    let diagnostics_path = output_dir.join("diagnostics.json");
    std::fs::write(
        &diagnostics_path,
        serde_json::to_vec_pretty(&diagnostics)?,
    )?;

    Ok(ExportReport {
        output_dir: output_dir.to_path_buf(),
        files,
        diagnostics_path,
    })
}
