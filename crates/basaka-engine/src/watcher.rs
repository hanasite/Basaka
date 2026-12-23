//! Best-effort file watcher feeding `scan_now(ScanTrigger::Watcher)`.
//!
//! Debounced 300ms by default. Periodic reconciliation remains the safety net
//! for missed notifications, ignored paths and worktrees created after the
//! watcher started; new worktrees are not added to the watch set dynamically
//! [pending verification].

use std::path::{Component, Path};
use std::time::Duration;

use basaka_core::{BasakaError, Result};
use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::service::RepoService;

pub const DEFAULT_DEBOUNCE: Duration = Duration::from_millis(300);
const BUILTIN_IGNORES: &[&str] = &["node_modules", "target", "dist", ".cache", ".basaka"];

pub struct RepoWatcher {
    // Held only to keep the OS watch registered until the handle drops.
    _watcher: RecommendedWatcher,
    task: JoinHandle<()>,
}

impl Drop for RepoWatcher {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Start watching `.git` common dir and every current worktree root.
pub fn start_watcher(service: &RepoService) -> Result<RepoWatcher> {
    start_watcher_with_debounce(service, DEFAULT_DEBOUNCE)
}

pub fn start_watcher_with_debounce(
    service: &RepoService,
    debounce: Duration,
) -> Result<RepoWatcher> {
    let ignores = load_ignores(service.state_dir());
    let (tx, mut rx) = mpsc::unbounded_channel::<()>();
    let filter = ignores.clone();
    let mut watcher = notify::recommended_watcher(move |event: std::result::Result<Event, notify::Error>| {
        if let Ok(event) = event {
            if event.paths.iter().any(|path| !is_ignored(path, &filter)) {
                let _ = tx.send(());
            }
        }
    })
    .map_err(|err| BasakaError::Internal(format!("watcher start failed: {err}")))?;

    let common_dir = service.repo().common_dir().to_path_buf();
    watcher
        .watch(&common_dir, RecursiveMode::Recursive)
        .map_err(|err| BasakaError::Internal(format!("watch common dir failed: {err}")))?;
    for wt in service.repo().list_worktrees()? {
        if wt.path.is_dir() {
            watcher
                .watch(&wt.path, RecursiveMode::Recursive)
                .map_err(|err| BasakaError::Internal(format!("watch worktree failed: {err}")))?;
        }
    }

    let svc = service.clone();
    let task = tokio::spawn(async move {
        loop {
            if rx.recv().await.is_none() {
                break;
            }
            tokio::time::sleep(debounce).await;
            // Coalesce everything that arrived during the window and scan.
            while rx.try_recv().is_ok() {}
            let _ = svc.scan_now(basaka_core::worktree::ScanTrigger::Watcher).await;
        }
    });

    Ok(RepoWatcher {
        _watcher: watcher,
        task,
    })
}

fn load_ignores(state_dir: &Path) -> Vec<String> {
    let mut ignores: Vec<String> = BUILTIN_IGNORES.iter().map(|s| s.to_string()).collect();
    let path = state_dir.join("ignore");
    if let Ok(text) = std::fs::read_to_string(path) {
        for line in text.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            ignores.push(trimmed.trim_end_matches('/').to_string());
        }
    }
    ignores
}

fn is_ignored(path: &Path, ignores: &[String]) -> bool {
    // `.basaka` holds engine state and must never retrigger scans.
    if path
        .components()
        .any(|c| matches!(c, Component::Normal(name) if name == ".basaka"))
    {
        return true;
    }
    // [pending verification] `git status` may refresh the index stat cache;
    // ignoring index writes avoids a self-trigger loop.
    if path.file_name().and_then(|n| n.to_str()) == Some("index") {
        return true;
    }
    for component in path.components() {
        if let Component::Normal(name) = component {
            let text = name.to_string_lossy();
            if ignores.iter().any(|ignored| ignored == text.as_ref()) {
                return true;
            }
        }
    }
    // Linked-worktree internals live under the common dir; only `index` is
    // filtered above, HEAD/ref changes stay visible.
    false
}
