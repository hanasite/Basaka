//! Best-effort file watcher feeding `scan_now(ScanTrigger::Watcher)`.
//!
//! Debounced 300ms by default. Periodic reconciliation remains the safety net
//! for missed notifications, ignored paths and worktrees created after the
//! watcher started; new worktrees are not added to the watch set dynamically
//! [pending verification].

use std::path::{Component, Path, PathBuf};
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

/// Paths under `path` relative to `root`. Component comparison is
/// case-insensitive on Windows to match the filesystem.
fn strip_root(path: &Path, root: &Path) -> Option<PathBuf> {
    let mut path_components = path.components();
    for root_component in root.components() {
        let path_component = path_components.next()?;
        if !component_eq(path_component, root_component) {
            return None;
        }
    }
    Some(path_components.collect())
}

fn component_eq(a: Component<'_>, b: Component<'_>) -> bool {
    #[cfg(windows)]
    {
        a.as_os_str().to_string_lossy().to_lowercase()
            == b.as_os_str().to_string_lossy().to_lowercase()
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

#[derive(Debug, Clone)]
struct WatchFilter {
    state_dir: PathBuf,
    common_dir: PathBuf,
    worktree_roots: Vec<PathBuf>,
    ignores: Vec<String>,
}

impl WatchFilter {
    fn is_ignored(&self, path: &Path) -> bool {
        // Engine state must never retrigger scans.
        if strip_root(path, &self.state_dir).is_some() {
            return true;
        }
        if self.is_git_index(path) {
            return true;
        }
        if let Some(rel) = strip_root(path, &self.common_dir) {
            return rel_ignored(&rel, &self.ignores);
        }
        for root in &self.worktree_roots {
            if let Some(rel) = strip_root(path, root) {
                // Worktree git metadata is watched through the common dir.
                if let Some(Component::Normal(name)) = rel.components().next() {
                    if name == ".git" {
                        return true;
                    }
                }
                return rel_ignored(&rel, &self.ignores);
            }
        }
        false
    }

    /// `git status` may refresh the index stat cache; ignoring only the real
    /// git index files avoids a self-trigger loop without dropping edits to
    /// user files that happen to be named `index`.
    fn is_git_index(&self, path: &Path) -> bool {
        if strip_root(path, &self.common_dir).as_deref() == Some(Path::new("index")) {
            return true;
        }
        let worktrees_dir = self.common_dir.join("worktrees");
        if let Some(rel) = strip_root(path, &worktrees_dir) {
            let mut components = rel.components();
            return match (components.next(), components.next(), components.next()) {
                (
                    Some(Component::Normal(_)),
                    Some(Component::Normal(name)),
                    None,
                ) => name == "index",
                _ => false,
            };
        }
        false
    }
}

fn rel_ignored(rel: &Path, ignores: &[String]) -> bool {
    for component in rel.components() {
        if let Component::Normal(name) = component {
            let text = name.to_string_lossy();
            if ignores.iter().any(|ignored| ignored == text.as_ref()) {
                return true;
            }
        }
    }
    false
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
    let common_dir = service.repo().common_dir().to_path_buf();
    let mut worktree_roots = Vec::new();
    for wt in service.repo().list_worktrees()? {
        if wt.path.is_dir() {
            worktree_roots.push(wt.path);
        }
    }
    let filter = WatchFilter {
        state_dir: service.state_dir().to_path_buf(),
        common_dir: common_dir.clone(),
        worktree_roots: worktree_roots.clone(),
        ignores,
    };

    let (tx, mut rx) = mpsc::unbounded_channel::<()>();
    let callback_filter = filter.clone();
    let mut watcher = notify::recommended_watcher(move |event: std::result::Result<Event, notify::Error>| {
        if let Ok(event) = event {
            if event
                .paths
                .iter()
                .any(|path| !callback_filter.is_ignored(path))
            {
                let _ = tx.send(());
            }
        }
    })
    .map_err(|err| BasakaError::Internal(format!("watcher start failed: {err}")))?;

    watcher
        .watch(&common_dir, RecursiveMode::Recursive)
        .map_err(|err| BasakaError::Internal(format!("watch common dir failed: {err}")))?;
    for root in &worktree_roots {
        watcher
            .watch(root, RecursiveMode::Recursive)
            .map_err(|err| BasakaError::Internal(format!("watch worktree failed: {err}")))?;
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

#[cfg(test)]
mod tests {
    use super::*;

    fn filter() -> WatchFilter {
        WatchFilter {
            state_dir: PathBuf::from("/work/repo/.git/.basaka"),
            common_dir: PathBuf::from("/work/repo/.git"),
            worktree_roots: vec![
                PathBuf::from("/work/repo"),
                PathBuf::from("/work/wt1"),
            ],
            ignores: BUILTIN_IGNORES.iter().map(|s| s.to_string()).collect(),
        }
    }

    #[test]
    fn git_index_files_are_ignored_but_user_index_files_are_not() {
        let filter = filter();
        assert!(filter.is_ignored(Path::new("/work/repo/.git/index")));
        assert!(filter.is_ignored(Path::new("/work/repo/.git/worktrees/wt1/index")));
        assert!(!filter.is_ignored(Path::new("/work/repo/.git/HEAD")));
        assert!(!filter.is_ignored(Path::new("/work/repo/.git/refs/heads/main")));
        assert!(!filter.is_ignored(Path::new("/work/repo/.git/worktrees/wt1/HEAD")));

        assert!(!filter.is_ignored(Path::new("/work/repo/index.js")));
        assert!(!filter.is_ignored(Path::new("/work/repo/index.html")));
        assert!(!filter.is_ignored(Path::new("/work/repo/" )));
        assert!(!filter.is_ignored(Path::new("/work/repo/index")));
        assert!(!filter.is_ignored(Path::new("/work/wt1/index.js")));
        assert!(!filter.is_ignored(Path::new("/work/repo/src/lib.rs")));
    }

    #[test]
    fn ignored_components_match_only_relative_to_watch_roots() {
        let filter = filter();
        assert!(filter.is_ignored(Path::new("/work/repo/node_modules/pkg/a.js")));
        assert!(filter.is_ignored(Path::new("/work/repo/target/debug/a")));
        assert!(filter.is_ignored(Path::new("/work/repo/dist/bundle.js")));
        assert!(filter.is_ignored(Path::new("/work/repo/.git/.basaka/state.db")));
        assert!(filter.is_ignored(Path::new("/work/wt1/node_modules/a.js")));
        assert!(filter.is_ignored(Path::new("/work/wt1/.git")));
        assert!(!filter.is_ignored(Path::new("/work/wt1/src/a.rs")));

        // Ancestor directories named target/dist/.cache do not hide edits.
        let nested = WatchFilter {
            state_dir: PathBuf::from("/home/target/dist/repo/.git/.basaka"),
            common_dir: PathBuf::from("/home/target/dist/repo/.git"),
            worktree_roots: vec![PathBuf::from("/home/target/dist/repo")],
            ignores: BUILTIN_IGNORES.iter().map(|s| s.to_string()).collect(),
        };
        assert!(!nested.is_ignored(Path::new("/home/target/dist/repo/index.js")));
        assert!(!nested.is_ignored(Path::new("/home/target/dist/repo/src/lib.rs")));
        assert!(!nested.is_ignored(Path::new("/home/target/dist/repo/.git/refs/heads/main")));
        assert!(nested.is_ignored(Path::new("/home/target/dist/repo/target/out")));
        assert!(nested.is_ignored(Path::new("/home/target/dist/repo/.git/.basaka/state.db")));
    }
}
