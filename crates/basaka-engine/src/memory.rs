//! Auto-memory baseline snapshots, change detection, and user-area apply.
//!
//! Claude Code stores auto-memory under
//! `<CLAUDE_CONFIG_DIR>/projects/<cwd-slug>/memory/` (probe sec. 5.3). In
//! isolated mode (A) that directory lives inside the conversation's Basaka
//! config dir; the baseline is captured when a conversation/run starts and
//! diffs list only added or modified files. Confirmed files are copied back to
//! the user's `<user-config-dir>/projects/<cwd-slug>/memory/` on explicit
//! apply. Deletions are not listed or copied.
//!
//! Baseline manifests store relative path -> SHA-256 digest only; memory
//! contents are never embedded in events, RPC results, or logs.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use basaka_agent::{cwd_slug, sha256_hex};
use basaka_core::agent::IsolationMode;
use basaka_core::event::MemoryChangeKind;
use basaka_core::{BasakaError, Result};
use serde::{Deserialize, Serialize};

/// Relative path of a memory file inside the `memory/` directory.
pub fn memory_dir_for_project(config_dir: &Path, slug: &str) -> PathBuf {
    config_dir.join("projects").join(slug).join("memory")
}

/// Memory directory for a worktree path (slug derived from the absolute cwd).
pub fn memory_dir_for_worktree(config_dir: &Path, worktree_path: &Path) -> PathBuf {
    memory_dir_for_project(config_dir, &cwd_slug(&worktree_path.to_string_lossy()))
}

/// User-area memory directory for the same worktree slug.
pub fn user_memory_dir_for_worktree(user_config_dir: &Path, worktree_path: &Path) -> PathBuf {
    memory_dir_for_worktree(user_config_dir, worktree_path)
}

/// Persisted baseline: relative path -> SHA-256 hex digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct MemoryBaseline {
    pub slug: String,
    #[serde(default)]
    pub files: BTreeMap<String, String>,
}

/// One pending memory change (path, added/modified, current size).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryChange {
    pub path: String,
    pub kind: MemoryChangeKind,
    pub bytes: u64,
}

/// Result of `memory.list_changes`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryChanges {
    pub conversation_id: String,
    pub isolation: IsolationMode,
    pub slug: String,
    pub changed: Vec<MemoryChange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryApplyAction {
    Create,
    Overwrite,
}

/// One planned or applied copy back to the user memory dir.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryApplyFile {
    pub path: String,
    pub action: MemoryApplyAction,
    pub bytes: u64,
    pub source: PathBuf,
    pub destination: PathBuf,
}

/// Result of `memory.apply_to_user`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryApplyResult {
    pub conversation_id: String,
    pub isolation: IsolationMode,
    /// True when only a plan was returned (no files written).
    pub dry_run: bool,
    pub applied: bool,
    pub files: Vec<MemoryApplyFile>,
    pub remaining: Vec<MemoryChange>,
}

/// Outcome of the module-level apply operation (before conversation metadata
/// is attached by the caller).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MemoryApplyOutcome {
    pub files: Vec<MemoryApplyFile>,
    pub remaining: Vec<MemoryChange>,
}

fn hash_file(path: &Path) -> Result<String> {
    Ok(sha256_hex(&fs::read(path)?))
}

/// Scans a memory directory recursively (skipping symlinks) and returns
/// forward-slash relative path -> SHA-256 digest. Missing directory is empty.
pub fn scan_memory_dir(dir: &Path) -> Result<BTreeMap<String, String>> {
    fn walk(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) -> Result<()> {
        let entries = match fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(err) if err.kind() == ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(err.into()),
        };
        for entry in entries {
            let entry = entry?;
            let file_type = entry.file_type()?;
            let path = entry.path();
            if file_type.is_symlink() {
                continue;
            }
            if file_type.is_dir() {
                walk(base, &path, out)?;
            } else if file_type.is_file() {
                let rel = path
                    .strip_prefix(base)
                    .map_err(|_| BasakaError::Internal("memory path escaped directory".into()))?;
                let mut parts = Vec::new();
                for component in rel.components() {
                    match component {
                        Component::Normal(part) => {
                            let text = part.to_str().ok_or_else(|| {
                                BasakaError::Internal("memory path is not valid UTF-8".into())
                            })?;
                            parts.push(text.to_string());
                        }
                        _ => {
                            return Err(BasakaError::Internal(
                                "unexpected memory path component".into(),
                            ))
                        }
                    }
                }
                out.insert(parts.join("/"), hash_file(&path)?);
            }
        }
        Ok(())
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out)?;
    Ok(out)
}

/// Captures a baseline from the current memory directory for `worktree_path`.
pub fn capture_baseline(config_dir: &Path, worktree_path: &Path) -> Result<MemoryBaseline> {
    let slug = cwd_slug(&worktree_path.to_string_lossy());
    let files = scan_memory_dir(&memory_dir_for_project(config_dir, &slug))?;
    Ok(MemoryBaseline { slug, files })
}

pub fn write_baseline(path: &Path, baseline: &MemoryBaseline) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let bytes = serde_json::to_vec_pretty(baseline)?;
    fs::write(path, bytes)?;
    Ok(())
}

pub fn read_baseline(path: &Path) -> Result<MemoryBaseline> {
    let raw = fs::read_to_string(path).map_err(|err| {
        if err.kind() == ErrorKind::NotFound {
            BasakaError::Internal("memory baseline is not captured for this conversation".into())
        } else {
            BasakaError::Io(err)
        }
    })?;
    Ok(serde_json::from_str(&raw)?)
}

/// Writes the baseline manifest if missing or for a different worktree slug.
/// An existing baseline for the same slug is preserved so pending changes
/// accumulate across runs until applied.
pub fn ensure_baseline(
    config_dir: &Path,
    worktree_path: &Path,
    baseline_path: &Path,
) -> Result<MemoryBaseline> {
    let slug = cwd_slug(&worktree_path.to_string_lossy());
    if let Ok(existing) = fs::read_to_string(baseline_path) {
        if let Ok(parsed) = serde_json::from_str::<MemoryBaseline>(&existing) {
            if parsed.slug == slug {
                return Ok(parsed);
            }
        }
    }
    let baseline = capture_baseline(config_dir, worktree_path)?;
    write_baseline(baseline_path, &baseline)?;
    Ok(baseline)
}

fn current_changes(
    base: &MemoryBaseline,
    current: &BTreeMap<String, String>,
    memory_dir: &Path,
) -> Vec<MemoryChange> {
    let mut changes = Vec::new();
    for (path, digest) in current {
        let kind = match base.files.get(path) {
            None => MemoryChangeKind::Added,
            Some(old) if old != digest => MemoryChangeKind::Modified,
            Some(_) => continue,
        };
        let bytes = fs::metadata(memory_dir.join(relative_to_path(path)))
            .map(|meta| meta.len())
            .unwrap_or(0);
        changes.push(MemoryChange {
            path: path.clone(),
            kind,
            bytes,
        });
    }
    changes
}

fn relative_to_path(rel: &str) -> PathBuf {
    rel.split('/').collect()
}

/// Lists added/modified memory files for the worktree relative to the
/// persisted baseline.
pub fn list_memory_changes(
    config_dir: &Path,
    worktree_path: &Path,
    baseline_path: &Path,
) -> Result<Vec<MemoryChange>> {
    let baseline = read_baseline(baseline_path)?;
    let slug = cwd_slug(&worktree_path.to_string_lossy());
    if baseline.slug != slug {
        return Err(BasakaError::Internal(format!(
            "memory baseline belongs to a different worktree slug: {}",
            baseline.slug
        )));
    }
    let memory_dir = memory_dir_for_project(config_dir, &slug);
    let current = scan_memory_dir(&memory_dir)?;
    Ok(current_changes(&baseline, &current, &memory_dir))
}

/// Validates a memory-relative path supplied by a caller: forward-slash
/// relative path with normal components only.
pub fn validate_memory_rel_path(path: &str) -> Result<PathBuf> {
    if path.is_empty() || path.contains('\0') || path.contains('\\') {
        return Err(BasakaError::Internal(format!(
            "invalid memory path: {path:?}"
        )));
    }
    let mut out = PathBuf::new();
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains(':') {
            return Err(BasakaError::Internal(format!(
                "invalid memory path: {path:?}"
            )));
        }
        out.push(part);
    }
    Ok(out)
}

/// Plans or applies copies of confirmed pending memory files back to
/// `user_config_dir/projects/<slug>/memory`. `apply == false` is a dry run.
///
/// Only paths currently reported as added/modified are accepted. On apply,
/// the baseline entries for copied files are updated to their current digests.
pub fn apply_memory_changes(
    config_dir: &Path,
    worktree_path: &Path,
    baseline_path: &Path,
    user_config_dir: &Path,
    paths: &[String],
    apply: bool,
) -> Result<MemoryApplyOutcome> {
    if paths.is_empty() {
        return Err(BasakaError::Internal(
            "paths must contain at least one memory file".into(),
        ));
    }
    let mut baseline = read_baseline(baseline_path)?;
    let slug = cwd_slug(&worktree_path.to_string_lossy());
    if baseline.slug != slug {
        return Err(BasakaError::Internal(format!(
            "memory baseline belongs to a different worktree slug: {}",
            baseline.slug
        )));
    }
    let memory_dir = memory_dir_for_project(config_dir, &slug);
    let current = scan_memory_dir(&memory_dir)?;
    let pending: BTreeMap<String, MemoryChange> = current_changes(&baseline, &current, &memory_dir)
        .into_iter()
        .map(|change| (change.path.clone(), change))
        .collect();

    let unique: BTreeSet<String> = paths.iter().cloned().collect();
    let user_dir = user_memory_dir_for_worktree(user_config_dir, worktree_path);
    let mut files = Vec::new();
    let mut copied: Vec<String> = Vec::new();
    for path in unique {
        let rel = validate_memory_rel_path(&path)?;
        let change = pending.get(&path).ok_or_else(|| {
            BasakaError::Internal(format!("path is not a pending memory change: {path}"))
        })?;
        let source = memory_dir.join(&rel);
        let metadata = fs::symlink_metadata(&source)?;
        if !metadata.file_type().is_file() {
            return Err(BasakaError::Internal(format!(
                "memory source is not a regular file: {path}"
            )));
        }
        let destination = user_dir.join(&rel);
        let action = if destination.exists() {
            MemoryApplyAction::Overwrite
        } else {
            MemoryApplyAction::Create
        };
        files.push(MemoryApplyFile {
            path: path.clone(),
            action,
            bytes: change.bytes,
            source,
            destination,
        });
        if apply {
            copied.push(path);
        }
    }

    if apply {
        for file in &files {
            if let Some(parent) = file.destination.parent() {
                fs::create_dir_all(parent)?;
            }
            let bytes = fs::read(&file.source)?;
            fs::write(&file.destination, bytes)?;
        }
        for path in &copied {
            if let Some(digest) = current.get(path) {
                baseline.files.insert(path.clone(), digest.clone());
            }
        }
        write_baseline(baseline_path, &baseline)?;
    }

    let remaining = current_changes(&baseline, &current, &memory_dir);
    Ok(MemoryApplyOutcome { files, remaining })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "basaka-memory-{name}-{}-{}",
                std::process::id(),
                COUNTER.fetch_add(1, Ordering::SeqCst)
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn setup(name: &str) -> (TempDir, PathBuf, PathBuf, PathBuf) {
        let temp = TempDir::new(name);
        let config_dir = temp.path().join("config");
        let worktree = temp.path().join("worktree");
        let baseline = temp.path().join("baseline.json");
        fs::create_dir_all(&config_dir).unwrap();
        fs::create_dir_all(&worktree).unwrap();
        ensure_baseline(&config_dir, &worktree, &baseline).unwrap();
        (temp, config_dir, worktree, baseline)
    }

    #[test]
    fn baseline_diff_reports_added_and_modified_only() {
        let (_temp, config_dir, worktree, baseline) = setup("diff");
        assert!(list_memory_changes(&config_dir, &worktree, &baseline)
            .unwrap()
            .is_empty());

        let memory_dir = memory_dir_for_worktree(&config_dir, &worktree);
        fs::create_dir_all(memory_dir.join("nested")).unwrap();
        fs::write(memory_dir.join("MEMORY.md"), "- [A](a.md)\n").unwrap();
        fs::write(memory_dir.join("nested/a.md"), "hello").unwrap();
        let changes = list_memory_changes(&config_dir, &worktree, &baseline).unwrap();
        assert_eq!(changes.len(), 2);
        assert_eq!(changes[0].path, "MEMORY.md");
        assert_eq!(changes[0].kind, MemoryChangeKind::Added);
        assert_eq!(changes[1].path, "nested/a.md");
        assert_eq!(changes[1].kind, MemoryChangeKind::Added);
        assert_eq!(changes[1].bytes, 5);

        // Re-baseline and modify one file; deletions are ignored.
        let baseline_data = capture_baseline(&config_dir, &worktree).unwrap();
        assert_eq!(baseline_data.files.len(), 2);
        write_baseline(&baseline, &baseline_data).unwrap();
        fs::write(memory_dir.join("MEMORY.md"), "- [A](a.md)\n- [B](b.md)\n").unwrap();
        fs::remove_file(memory_dir.join("nested/a.md")).unwrap();
        let changes = list_memory_changes(&config_dir, &worktree, &baseline).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, "MEMORY.md");
        assert_eq!(changes[0].kind, MemoryChangeKind::Modified);
    }

    #[test]
    fn ensure_baseline_preserves_existing_snapshot_for_same_slug() {
        let temp = TempDir::new("ensure");
        let config_dir = temp.path().join("config");
        let worktree = temp.path().join("worktree");
        let baseline = temp.path().join("baseline.json");
        fs::create_dir_all(&config_dir).unwrap();
        fs::create_dir_all(&worktree).unwrap();
        let first = ensure_baseline(&config_dir, &worktree, &baseline).unwrap();
        assert!(first.files.is_empty());
        let memory_dir = memory_dir_for_worktree(&config_dir, &worktree);
        fs::create_dir_all(&memory_dir).unwrap();
        fs::write(memory_dir.join("a.md"), "x").unwrap();
        let second = ensure_baseline(&config_dir, &worktree, &baseline).unwrap();
        assert!(second.files.is_empty());
        assert_eq!(
            list_memory_changes(&config_dir, &worktree, &baseline)
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn apply_dry_run_then_explicit_copies_to_user_area_and_updates_baseline() {
        let (temp, config_dir, worktree, baseline) = setup("apply");
        let user_config = temp.path().join("user-claude");
        let memory_dir = memory_dir_for_worktree(&config_dir, &worktree);
        fs::create_dir_all(&memory_dir).unwrap();
        fs::write(memory_dir.join("MEMORY.md"), "secret body text\n").unwrap();
        fs::write(memory_dir.join("note.md"), "note").unwrap();
        ensure_baseline(&config_dir, &worktree, &baseline).unwrap();
        fs::write(memory_dir.join("MEMORY.md"), "secret body text!\n").unwrap();
        fs::write(memory_dir.join("note.md"), "note2").unwrap();

        let paths = vec!["MEMORY.md".to_string()];
        let dry = apply_memory_changes(
            &config_dir,
            &worktree,
            &baseline,
            &user_config,
            &paths,
            false,
        )
        .unwrap();
        assert_eq!(dry.files.len(), 1);
        assert_eq!(dry.files[0].action, MemoryApplyAction::Create);
        assert_eq!(dry.files[0].bytes, 18);
        assert_eq!(dry.remaining.len(), 2);
        assert!(!user_config.exists());

        let applied = apply_memory_changes(
            &config_dir,
            &worktree,
            &baseline,
            &user_config,
            &paths,
            true,
        )
        .unwrap();
        assert_eq!(applied.files.len(), 1);
        let dest = user_memory_dir_for_worktree(&user_config, &worktree).join("MEMORY.md");
        assert_eq!(fs::read_to_string(&dest).unwrap(), "secret body text!\n");
        assert_eq!(applied.remaining.len(), 1);
        assert_eq!(applied.remaining[0].path, "note.md");

        // Applying the same path again fails: no longer a pending change.
        let err = apply_memory_changes(
            &config_dir,
            &worktree,
            &baseline,
            &user_config,
            &paths,
            false,
        )
        .unwrap_err();
        assert!(err.to_string().contains("not a pending memory change"));

        // List now reports only the remaining file.
        let changes = list_memory_changes(&config_dir, &worktree, &baseline).unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].path, "note.md");
    }

    #[test]
    fn apply_overwrite_and_rejects_path_traversal_or_unknown_paths() {
        let (temp, config_dir, worktree, baseline) = setup("traversal");
        let user_config = temp.path().join("user-claude");
        let memory_dir = memory_dir_for_worktree(&config_dir, &worktree);
        fs::create_dir_all(&memory_dir).unwrap();
        fs::write(memory_dir.join("a.md"), "new").unwrap();
        ensure_baseline(&config_dir, &worktree, &baseline).unwrap();
        fs::write(memory_dir.join("a.md"), "newer").unwrap();
        ensure_baseline(&config_dir, &worktree, &baseline).unwrap();
        fs::write(memory_dir.join("a.md"), "newest").unwrap();

        for bad in [
            "../escape.md",
            "/abs.md",
            "a\\b.md",
            "a//b.md",
            "",
            "C:/x.md",
        ] {
            let err = apply_memory_changes(
                &config_dir,
                &worktree,
                &baseline,
                &user_config,
                &[bad.to_string()],
                false,
            );
            assert!(err.is_err(), "expected path {bad:?} to be rejected");
        }

        let err = apply_memory_changes(
            &config_dir,
            &worktree,
            &baseline,
            &user_config,
            &["missing.md".to_string()],
            false,
        )
        .unwrap_err();
        assert!(err.to_string().contains("not a pending memory change"));

        let dest = user_memory_dir_for_worktree(&user_config, &worktree).join("a.md");
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, "old user content").unwrap();
        let applied = apply_memory_changes(
            &config_dir,
            &worktree,
            &baseline,
            &user_config,
            &["a.md".to_string()],
            true,
        )
        .unwrap();
        assert_eq!(applied.files[0].action, MemoryApplyAction::Overwrite);
        assert_eq!(fs::read_to_string(&dest).unwrap(), "newest");
        assert!(applied.remaining.is_empty());
    }

    #[test]
    fn missing_baseline_is_a_business_error() {
        let temp = TempDir::new("missing");
        let err = list_memory_changes(
            &temp.path().join("config"),
            &temp.path().join("worktree"),
            &temp.path().join("missing-baseline.json"),
        )
        .unwrap_err();
        assert!(err.to_string().contains("baseline is not captured"));
    }

    #[test]
    fn result_json_never_contains_memory_contents() {
        let (temp, config_dir, worktree, baseline) = setup("json");
        let user_config = temp.path().join("user-claude");
        let memory_dir = memory_dir_for_worktree(&config_dir, &worktree);
        fs::create_dir_all(&memory_dir).unwrap();
        fs::write(memory_dir.join("secret.md"), "unique-memory-body").unwrap();
        let changes = list_memory_changes(&config_dir, &worktree, &baseline).unwrap();
        let outcome = apply_memory_changes(
            &config_dir,
            &worktree,
            &baseline,
            &user_config,
            &["secret.md".to_string()],
            false,
        )
        .unwrap();
        let json = serde_json::to_string(&changes).unwrap();
        let json2 = serde_json::to_string(&outcome.files).unwrap();
        assert!(!json.contains("unique-memory-body"));
        assert!(!json2.contains("unique-memory-body"));
    }
}
