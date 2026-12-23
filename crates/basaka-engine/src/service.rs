//! Per-repository service: periodic scans, diff-to-events, locked writes.
//!
//! Public methods are async; all git subprocesses, filesystem lock operations
//! and SQLite calls run on the tokio blocking pool via `spawn_blocking`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use basaka_core::event::{
    CommitCreatedPayload, EventEnvelope, EventPayload, GraphLoadedPayload, RefUpdatedPayload,
    RepoOpenedPayload, RepoScanCompletedPayload, WorktreeCreatedPayload,
    WorktreeDirtyChangedPayload, WorktreeHeadChangedPayload, WorktreeRemovedPayload,
};
use basaka_core::git::{CommitInfo, RefEntry, RefKind};
use basaka_core::lane::{derive_lanes, worktree_lane_key, worktree_ref_lane_key, Lane};
use basaka_core::worktree::{
    HeadState, RepositoryInfo, ScanResult, ScanTrigger, WorktreeCreateSpec, WorktreeInfo,
};
use basaka_core::{BasakaError, Result};
use basaka_git::{diff_branch, diff_worktree, DiffScope, FileDiff, GitRepo};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;

use crate::projection::{branch_from_head, RefRow, WorktreeRow};
use crate::runs::{RunManager, RunManagerConfig};
use crate::store::{EventStore, NewEvent};

/// Default periodic reconciliation interval (GIT_ENGINE_SPEC section 3).
pub const DEFAULT_RECONCILE_INTERVAL: Duration = Duration::from_secs(5);
/// Cap on commits emitted per moved ref in one scan.
const COMMIT_SCAN_LIMIT: usize = 500;

/// Outcome of one `scan_now` call.
#[derive(Debug, Clone)]
pub struct ScanReport {
    pub trigger: ScanTrigger,
    /// Number of diff events emitted, excluding `repo.scan_completed`.
    pub changed_count: usize,
    pub events: Vec<EventEnvelope>,
    pub scan: ScanResult,
}

#[derive(Clone)]
pub struct RepoService {
    inner: Arc<Inner>,
}

struct Inner {
    repo: GitRepo,
    repo_id: String,
    store: EventStore,
    state_dir: PathBuf,
    op_lock: Arc<AsyncMutex<()>>,
    run_manager: RunManager,
}

fn shared_op_lock(repo_id: &str) -> Arc<AsyncMutex<()>> {
    static REGISTRY: OnceLock<StdMutex<HashMap<String, Arc<AsyncMutex<()>>>>> = OnceLock::new();
    let map = REGISTRY.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    guard
        .entry(repo_id.to_string())
        .or_insert_with(|| Arc::new(AsyncMutex::new(())))
        .clone()
}

fn join_err(err: tokio::task::JoinError) -> BasakaError {
    BasakaError::Internal(format!("blocking task failed: {err}"))
}

// ---------------------------------------------------------------------------
// Advisory lock file with pid liveness-based stale recovery
// ---------------------------------------------------------------------------

/// Advisory lock file next to the store; removed on drop.
struct FileLockGuard {
    path: PathBuf,
    file: Option<std::fs::File>,
}

impl FileLockGuard {
    fn acquire(state_dir: &Path, repo_id: &str) -> Result<Self> {
        let dir = state_dir.join("locks");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{repo_id}.lock"));
        for attempt in 0..2 {
            match std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(mut file) => {
                    use std::io::Write;
                    let _ = write!(file, "{}", lock_contents(std::process::id()));
                    let _ = file.flush();
                    return Ok(FileLockGuard {
                        path,
                        file: Some(file),
                    });
                }
                Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                    // First conflict: recover only when the recorded owner is
                    // gone. [pending verification] two engines racing on the
                    // same stale lock can still delete each other's fresh
                    // lock; single-instance constraint applies in v0.1.
                    if attempt == 0 && lock_is_stale(&path) {
                        match std::fs::remove_file(&path) {
                            Ok(()) => continue,
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                            Err(_) => {}
                        }
                    }
                    return Err(BasakaError::GitBusy);
                }
                Err(err) => return Err(BasakaError::Io(err)),
            }
        }
        Err(BasakaError::GitBusy)
    }
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        self.file.take();
        let _ = std::fs::remove_file(&self.path);
    }
}

fn lock_contents(pid: u32) -> String {
    // Timestamp is recorded for diagnostics / future age-based recovery.
    format!("{}\n{}\n", pid, Utc::now().timestamp())
}

fn parse_lock_pid(text: &str) -> Option<u32> {
    text.lines()
        .next()
        .and_then(|line| line.trim().parse().ok())
}

fn lock_is_stale(path: &Path) -> bool {
    match std::fs::read_to_string(path) {
        Ok(text) => match parse_lock_pid(&text) {
            Some(pid) => !pid_is_alive(pid),
            None => true,
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    }
}

#[cfg(windows)]
fn pid_is_alive(pid: u32) -> bool {
    use std::ffi::c_void;
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(desired_access: u32, inherit_handle: i32, process_id: u32) -> *mut c_void;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn GetLastError() -> u32;
    }
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const ERROR_ACCESS_DENIED: u32 = 5;
    if pid == 0 {
        return false;
    }
    // [pending verification] OpenProcess succeeds for live pids; ERROR_ACCESS_DENIED
    // means the process exists but is protected; other errors mean it is gone.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if !handle.is_null() {
            CloseHandle(handle);
            return true;
        }
        GetLastError() == ERROR_ACCESS_DENIED
    }
}

#[cfg(unix)]
fn pid_is_alive(pid: u32) -> bool {
    extern "C" {
        fn kill(pid: i32, sig: i32) -> i32;
    }
    const ESRCH: i32 = 3;
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    // SAFETY: signal 0 only checks existence/permission, sends nothing.
    let rc = unsafe { kill(pid as i32, 0) };
    if rc == 0 {
        return true;
    }
    // [pending verification] EPERM means the process exists (other user);
    // ESRCH means it does not. A zombie still answers 0 and reads as alive.
    std::io::Error::last_os_error().raw_os_error() != Some(ESRCH)
}

#[cfg(not(any(windows, unix)))]
fn pid_is_alive(_pid: u32) -> bool {
    true
}

impl RepoService {
    /// Open the git repo at `path` with its store at
    /// `<common_dir>/.basaka/state.db`, emit `repo.opened` if needed and run
    /// an initial baseline scan.
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let (repo, store, state_dir) =
            tokio::task::spawn_blocking(move || -> Result<(GitRepo, EventStore, PathBuf)> {
                let repo = basaka_git::open(&path)?;
                let state_dir = repo.common_dir().join(".basaka");
                let store = EventStore::open(state_dir.join("state.db"))?;
                Ok((repo, store, state_dir))
            })
            .await
            .map_err(join_err)??;
        Self::from_parts(repo, store, state_dir).await
    }

    /// Same as `open`, but sharing a caller-provided store.
    pub async fn open_with_store(path: impl AsRef<Path>, store: EventStore) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let repo = tokio::task::spawn_blocking(move || basaka_git::open(&path))
            .await
            .map_err(join_err)??;
        let state_dir = repo.common_dir().join(".basaka");
        Self::from_parts(repo, store, state_dir).await
    }

    async fn from_parts(repo: GitRepo, store: EventStore, state_dir: PathBuf) -> Result<Self> {
        let repo_id = repo.id().to_string();
        let repo_root = repo.info().root_path.clone();
        let run_config = RunManagerConfig::new(repo_id.clone(), repo_root);
        let run_manager = RunManager::new(store.clone(), run_config)?;
        let service = RepoService {
            inner: Arc::new(Inner {
                op_lock: shared_op_lock(&repo_id),
                repo,
                repo_id,
                store,
                state_dir,
                run_manager,
            }),
        };
        let info = service.inner.repo.info().clone();
        let worker = service.clone();
        tokio::task::spawn_blocking(move || worker.emit_repo_opened_if_needed(&info))
            .await
            .map_err(join_err)??;
        service.scan_now(ScanTrigger::Manual).await?;
        service.recover_merge_gates().await?;
        Ok(service)
    }

    pub fn store(&self) -> &EventStore {
        &self.inner.store
    }

    pub fn run_manager(&self) -> &RunManager {
        &self.inner.run_manager
    }

    /// Set the hook endpoint URL announced to future agent launches.
    pub fn set_hook_base_url(&self, url: String) {
        self.inner.run_manager.set_hook_base_url(Some(url));
    }

    pub fn repo_id(&self) -> &str {
        &self.inner.repo_id
    }

    pub fn repo(&self) -> &GitRepo {
        &self.inner.repo
    }

    pub fn repo_info(&self) -> &RepositoryInfo {
        self.inner.repo.info()
    }

    pub fn state_dir(&self) -> &Path {
        &self.inner.state_dir
    }

    pub fn lock_file_path(&self) -> PathBuf {
        self.inner
            .state_dir
            .join("locks")
            .join(format!("{}.lock", self.inner.repo_id))
    }

    /// Remove the lock file if its recorded owner process is gone.
    /// Returns `true` when a stale lock was removed.
    pub fn recover_stale_lock(&self) -> Result<bool> {
        let path = self.lock_file_path();
        if !path.exists() {
            return Ok(false);
        }
        if !lock_is_stale(&path) {
            return Ok(false);
        }
        match std::fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(err) => Err(BasakaError::Io(err)),
        }
    }

    fn emit_repo_opened_if_needed(&self, info: &RepositoryInfo) -> Result<()> {
        let existing = self.inner.store.repo(&self.inner.repo_id)?;
        let needed = match &existing {
            None => true,
            Some(row) => {
                row.root_path != info.root_path
                    || row.git_dir != info.git_dir
                    || row.common_dir != info.common_dir
                    || row.is_bare != info.is_bare
                    || row.is_unborn != info.is_unborn
                    || row.git_version != info.git_version
            }
        };
        if needed {
            self.inner.store.append(
                NewEvent::engine(EventPayload::RepoOpened(RepoOpenedPayload {
                    root_path: info.root_path.clone(),
                    git_dir: info.git_dir.clone(),
                    common_dir: info.common_dir.clone(),
                    is_bare: info.is_bare,
                    is_unborn: info.is_unborn,
                    git_version: info.git_version.clone(),
                    problem: None,
                }))
                .with_repo(self.inner.repo_id.clone()),
            )?;
        }
        Ok(())
    }

    /// Rescan the repository, diff against the projection and append events.
    pub async fn scan_now(&self, trigger: ScanTrigger) -> Result<ScanReport> {
        let service = self.clone();
        let lock = self.inner.op_lock.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let _lock = lock;
            let _file_lock =
                FileLockGuard::acquire(&service.inner.state_dir, &service.inner.repo_id)?;
            service.scan_locked(trigger)
        })
        .await
        .map_err(join_err)?
    }

    pub(crate) fn scan_locked(&self, trigger: ScanTrigger) -> Result<ScanReport> {
        let scan = self.inner.repo.scan()?;
        let pending = self.diff_scan(&scan)?;
        let mut emitted = Vec::with_capacity(pending.len() + 1);
        for new_event in pending {
            emitted.push(self.inner.store.append(new_event)?);
        }
        let changed_count = emitted.len();
        let completed = self.inner.store.append(
            NewEvent::engine(EventPayload::RepoScanCompleted(RepoScanCompletedPayload {
                trigger,
                changed_count: changed_count as u32,
            }))
            .with_repo(self.inner.repo_id.clone()),
        )?;
        emitted.push(completed);
        Ok(ScanReport {
            trigger,
            changed_count,
            events: emitted,
            scan,
        })
    }

    fn diff_scan(&self, scan: &ScanResult) -> Result<Vec<NewEvent>> {
        let repo_id = self.inner.repo_id.clone();
        let mut events = Vec::new();

        // Repository metadata.
        let existing_repo = self.inner.store.repo(&repo_id)?;
        let repo_changed = match &existing_repo {
            None => true,
            Some(row) => {
                row.root_path != scan.repository.root_path
                    || row.git_dir != scan.repository.git_dir
                    || row.common_dir != scan.repository.common_dir
                    || row.is_bare != scan.repository.is_bare
                    || row.is_unborn != scan.repository.is_unborn
                    || row.git_version != scan.repository.git_version
            }
        };
        if repo_changed {
            events.push(
                NewEvent::engine(EventPayload::RepoOpened(RepoOpenedPayload {
                    root_path: scan.repository.root_path.clone(),
                    git_dir: scan.repository.git_dir.clone(),
                    common_dir: scan.repository.common_dir.clone(),
                    is_bare: scan.repository.is_bare,
                    is_unborn: scan.repository.is_unborn,
                    git_version: scan.repository.git_version.clone(),
                    problem: None,
                }))
                .with_repo(repo_id.clone()),
            );
        }

        // Refs.
        let existing_refs: HashMap<String, RefRow> = self
            .inner
            .store
            .refs(&repo_id)?
            .into_iter()
            .map(|row| (row.name.clone(), row))
            .collect();
        let mut scanned_refs: Vec<&RefEntry> = scan.refs.iter().collect();
        scanned_refs.sort_by(|a, b| a.name.cmp(&b.name));
        let mut seen_refs: HashSet<String> = HashSet::new();
        let mut commit_ranges: Vec<(String, String)> = Vec::new();
        let mut first_commit_tips: Vec<String> = Vec::new();
        for entry in scanned_refs {
            seen_refs.insert(entry.name.clone());
            match existing_refs.get(&entry.name) {
                Some(prev) if prev.kind == entry.kind && prev.target_oid == entry.target_oid => {}
                prev => {
                    let old_oid = prev.map(|row| row.target_oid.clone());
                    if let Some(old) = old_oid.as_ref() {
                        if old != &entry.target_oid {
                            commit_ranges.push((old.clone(), entry.target_oid.clone()));
                        }
                    }
                    events.push(
                        NewEvent::engine(EventPayload::RefUpdated(RefUpdatedPayload {
                            ref_name: entry.name.clone(),
                            old_oid,
                            new_oid: Some(entry.target_oid.clone()),
                            kind: entry.kind,
                        }))
                        .with_repo(repo_id.clone()),
                    );
                }
            }
        }
        let mut removed_refs: Vec<&RefRow> = existing_refs
            .values()
            .filter(|row| !seen_refs.contains(&row.name))
            .collect();
        removed_refs.sort_by(|a, b| a.name.cmp(&b.name));
        for row in removed_refs {
            events.push(
                NewEvent::engine(EventPayload::RefUpdated(RefUpdatedPayload {
                    ref_name: row.name.clone(),
                    old_oid: Some(row.target_oid.clone()),
                    new_oid: None,
                    kind: row.kind,
                }))
                .with_repo(repo_id.clone()),
            );
        }

        // Worktrees: created/removed/head/dirty, tracked against a local copy
        // that is updated as events are queued.
        let existing_wts: HashMap<String, WorktreeRow> = self
            .inner
            .store
            .worktrees(&repo_id)?
            .into_iter()
            .map(|row| (row.id.clone(), row))
            .collect();
        let mut local_wts = existing_wts;
        let mut scanned_wts: Vec<&WorktreeInfo> = scan.worktrees.iter().collect();
        scanned_wts.sort_by(|a, b| a.id.cmp(&b.id));
        let mut seen_wts: HashSet<String> = HashSet::new();
        for wt in scanned_wts {
            seen_wts.insert(wt.id.clone());
            let lane_key = worktree_lane_for(wt);
            match local_wts.get(&wt.id).cloned() {
                None => {
                    events.push(
                        NewEvent::engine(EventPayload::WorktreeCreated(WorktreeCreatedPayload {
                            worktree_id: wt.id.clone(),
                            path: wt.path.clone(),
                            branch: wt.branch_checked_out.clone(),
                            head: wt.head.clone(),
                        }))
                        .with_repo(repo_id.clone())
                        .with_worktree(wt.id.clone())
                        .with_lane(lane_key.clone()),
                    );
                    local_wts.insert(
                        wt.id.clone(),
                        WorktreeRow {
                            id: wt.id.clone(),
                            repo_id: repo_id.clone(),
                            path: wt.path.clone(),
                            branch_checked_out: wt.branch_checked_out.clone(),
                            head: wt.head.clone(),
                            staged: 0,
                            conflicted: 0,
                            unstaged: 0,
                            untracked: 0,
                            dirty: false,
                        },
                    );
                }
                Some(prev) => {
                    if prev.head != wt.head {
                        match (prev.head.oid(), wt.head.oid()) {
                            (Some(old), Some(new)) if old != new => {
                                commit_ranges.push((old.to_string(), new.to_string()));
                            }
                            (None, Some(new)) => first_commit_tips.push(new.to_string()),
                            _ => {}
                        }
                        events.push(
                            NewEvent::engine(EventPayload::WorktreeHeadChanged(
                                WorktreeHeadChangedPayload {
                                    worktree_id: wt.id.clone(),
                                    head: wt.head.clone(),
                                    previous_head: prev.head.clone(),
                                },
                            ))
                            .with_repo(repo_id.clone())
                            .with_worktree(wt.id.clone())
                            .with_lane(lane_key.clone()),
                        );
                        let mut row = prev;
                        row.head = wt.head.clone();
                        row.branch_checked_out = branch_from_head(&wt.head);
                        local_wts.insert(wt.id.clone(), row);
                    }
                }
            }

            let prev = local_wts
                .get(&wt.id)
                .cloned()
                .ok_or_else(|| BasakaError::Internal("worktree row missing during diff".into()))?;
            let staged = wt.index_state.staged_count;
            let conflicted = wt.index_state.conflicted_count;
            let unstaged = wt.working_state.unstaged_count;
            let untracked = wt.working_state.untracked_count;
            let dirty = wt.working_state.dirty;
            if prev.staged != staged
                || prev.conflicted != conflicted
                || prev.unstaged != unstaged
                || prev.untracked != untracked
                || prev.dirty != dirty
            {
                events.push(
                    NewEvent::engine(EventPayload::WorktreeDirtyChanged(
                        WorktreeDirtyChangedPayload {
                            worktree_id: wt.id.clone(),
                            dirty,
                            staged,
                            unstaged,
                            untracked,
                            conflicted,
                        },
                    ))
                    .with_repo(repo_id.clone())
                    .with_worktree(wt.id.clone())
                    .with_lane(lane_key),
                );
                let mut row = prev;
                row.staged = staged;
                row.conflicted = conflicted;
                row.unstaged = unstaged;
                row.untracked = untracked;
                row.dirty = dirty;
                local_wts.insert(wt.id.clone(), row);
            }
        }
        let mut removed_wts: Vec<WorktreeRow> = local_wts
            .values()
            .filter(|row| !seen_wts.contains(&row.id))
            .cloned()
            .collect();
        removed_wts.sort_by(|a, b| a.id.cmp(&b.id));
        for row in removed_wts {
            events.push(
                NewEvent::engine(EventPayload::WorktreeRemoved(WorktreeRemovedPayload {
                    worktree_id: row.id.clone(),
                    path: row.path.clone(),
                }))
                .with_repo(repo_id.clone())
                .with_worktree(row.id),
            );
        }

        // New commits reachable from moved tips, filtered against commits
        // already recorded in the `commits` projection so a checkout back and
        // forth does not re-emit known commits. Brand-new refs (old_oid ==
        // None) only record the tip commit via graph loading rather than a
        // commit.created burst; [pending verification] revisit if first-clone
        // history should be event-sourced. A worktree moving off an unborn
        // HEAD records its first commit.
        let mut known_commits: HashSet<String> = self
            .inner
            .store
            .commits(&repo_id)?
            .into_iter()
            .map(|row| row.oid)
            .collect();
        let mut commit_batches: Vec<(String, HashSet<String>, usize)> = commit_ranges
            .into_iter()
            .map(|(old_oid, new_oid)| {
                let known: HashSet<String> = std::iter::once(old_oid).collect();
                (new_oid, known, COMMIT_SCAN_LIMIT)
            })
            .collect();
        for tip in first_commit_tips {
            commit_batches.push((tip, HashSet::new(), 1));
        }
        for (new_oid, known, limit) in commit_batches {
            let mut commits = self
                .inner
                .repo
                .graph_incremental(&[new_oid], &known, limit)?;
            commits.reverse();
            for commit in commits {
                if !known_commits.insert(commit.oid.clone()) {
                    continue;
                }
                events.push(
                    NewEvent::engine(EventPayload::CommitCreated(CommitCreatedPayload {
                        oid: commit.oid,
                        parents: commit.parents,
                        author_ts: commit.author_ts,
                        committer_ts: commit.committer_ts,
                        subject: commit.subject,
                        refs: commit.refs,
                    }))
                    .with_repo(repo_id.clone()),
                );
            }
        }

        Ok(events)
    }

    /// Verify that the projected snapshot still matches git before a write.
    /// Any mismatch returns `ConflictStateChanged`; call `scan_now` to
    /// reconcile first.
    fn verify_snapshot_locked(&self) -> Result<()> {
        let scan = self.inner.repo.scan()?;
        let repo_id = &self.inner.repo_id;
        if self.inner.store.repo(repo_id)?.is_none() {
            return Err(BasakaError::ConflictStateChanged);
        }

        let projected_refs: HashMap<String, (RefKind, String)> = self
            .inner
            .store
            .refs(repo_id)?
            .into_iter()
            .map(|row| (row.name, (row.kind, row.target_oid)))
            .collect();
        let scanned_refs: HashMap<String, (RefKind, String)> = scan
            .refs
            .iter()
            .map(|entry| (entry.name.clone(), (entry.kind, entry.target_oid.clone())))
            .collect();
        if projected_refs != scanned_refs {
            return Err(BasakaError::ConflictStateChanged);
        }

        let projected_wts: HashMap<String, WorktreeSnapshot> = self
            .inner
            .store
            .worktrees(repo_id)?
            .into_iter()
            .map(|row| {
                (
                    row.id,
                    (
                        row.path,
                        row.head,
                        row.staged,
                        row.conflicted,
                        row.unstaged,
                        row.untracked,
                        row.dirty,
                    ),
                )
            })
            .collect();
        let scanned_wts: HashMap<String, WorktreeSnapshot> = scan
            .worktrees
            .iter()
            .map(|wt| {
                (
                    wt.id.clone(),
                    (
                        wt.path.clone(),
                        wt.head.clone(),
                        wt.index_state.staged_count,
                        wt.index_state.conflicted_count,
                        wt.working_state.unstaged_count,
                        wt.working_state.untracked_count,
                        wt.working_state.dirty,
                    ),
                )
            })
            .collect();
        if projected_wts != scanned_wts {
            return Err(BasakaError::ConflictStateChanged);
        }
        Ok(())
    }

    /// Create a worktree under the operation lock, then rescan and emit.
    pub async fn worktree_create(
        &self,
        path: &Path,
        spec: WorktreeCreateSpec,
    ) -> Result<WorktreeInfo> {
        let service = self.clone();
        let path = path.to_path_buf();
        let lock = self.inner.op_lock.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let _lock = lock;
            let _file_lock =
                FileLockGuard::acquire(&service.inner.state_dir, &service.inner.repo_id)?;
            service.verify_snapshot_locked()?;
            let created = service.inner.repo.worktree_create(&path, spec)?;
            // Post-scan runs while the lock is held so no other engine write
            // can interleave between the git command and its event.
            service.scan_locked(ScanTrigger::AfterWrite)?;
            Ok(created)
        })
        .await
        .map_err(join_err)?
    }

    /// Remove a worktree under the operation lock, then rescan and emit.
    pub async fn worktree_remove(&self, path: &Path, force: bool) -> Result<()> {
        let service = self.clone();
        let path = path.to_path_buf();
        let lock = self.inner.op_lock.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let _lock = lock;
            let _file_lock =
                FileLockGuard::acquire(&service.inner.state_dir, &service.inner.repo_id)?;
            service.verify_snapshot_locked()?;
            service.inner.repo.worktree_remove(&path, force)?;
            service.scan_locked(ScanTrigger::AfterWrite)?;
            Ok(())
        })
        .await
        .map_err(join_err)?
    }

    /// Cursor-paginated graph page per GIT_ENGINE_SPEC section 9:
    /// `tip?`, `before_oid?`, `limit`. Emits `graph.loaded`.
    pub async fn graph_page_cursor(
        &self,
        tip: Option<&str>,
        before_oid: Option<&str>,
        limit: usize,
    ) -> Result<GraphPage> {
        let service = self.clone();
        let tip = tip.map(str::to_string);
        let before_oid = before_oid.map(str::to_string);
        tokio::task::spawn_blocking(move || {
            service.graph_page_cursor_blocking(tip.as_deref(), before_oid.as_deref(), limit)
        })
        .await
        .map_err(join_err)?
    }

    fn graph_page_cursor_blocking(
        &self,
        tip: Option<&str>,
        before_oid: Option<&str>,
        limit: usize,
    ) -> Result<GraphPage> {
        let resolved: Vec<String> = match tip {
            Some(tip) => {
                if tip.is_empty() || tip.starts_with('-') {
                    return Err(BasakaError::Internal(format!("invalid graph tip: {tip:?}")));
                }
                vec![tip.to_string()]
            }
            None => self.inner.repo.all_tips()?,
        };
        let skip = match before_oid {
            Some(oid) => self
                .inner
                .repo
                .graph_skip_count(&resolved, oid)?
                .ok_or_else(|| {
                    BasakaError::Internal(format!(
                        "before_oid {oid} is not reachable from the requested tips"
                    ))
                })?,
            None => 0,
        };
        let commits = self.inner.repo.graph_page(&resolved, limit, skip)?;
        let next_cursor = if limit > 0 && commits.len() == limit {
            commits.last().map(|commit| commit.oid.clone())
        } else {
            None
        };
        let refs = self.inner.repo.list_refs()?;
        self.inner.store.append(
            NewEvent::engine(EventPayload::GraphLoaded(GraphLoadedPayload {
                tip_count: resolved.len() as u32,
                new_commit_count: commits.len() as u32,
                cursor: commits.last().map(|commit| commit.oid.clone()),
            }))
            .with_repo(self.inner.repo_id.clone()),
        )?;
        Ok(GraphPage {
            commits,
            refs,
            next_cursor,
        })
    }

    /// Page of commits for the graph view, defaulting to all tips. Emits
    /// `graph.loaded`; `new_commit_count` is the page size
    /// [pending verification] until the graph cache tracks known commits.
    pub async fn graph_page(
        &self,
        tips: Option<&[String]>,
        limit: usize,
        skip: usize,
    ) -> Result<Vec<CommitInfo>> {
        let service = self.clone();
        let tips = tips.map(|list| list.to_vec());
        tokio::task::spawn_blocking(move || {
            service.graph_page_blocking(tips.as_deref(), limit, skip)
        })
        .await
        .map_err(join_err)?
    }

    fn graph_page_blocking(
        &self,
        tips: Option<&[String]>,
        limit: usize,
        skip: usize,
    ) -> Result<Vec<CommitInfo>> {
        let resolved: Vec<String> = match tips {
            Some(list) => list.to_vec(),
            None => self.inner.repo.all_tips()?,
        };
        let page = self.inner.repo.graph_page(&resolved, limit, skip)?;
        let cursor = page.last().map(|commit| commit.oid.clone());
        self.inner.store.append(
            NewEvent::engine(EventPayload::GraphLoaded(GraphLoadedPayload {
                tip_count: resolved.len() as u32,
                new_commit_count: page.len() as u32,
                cursor,
            }))
            .with_repo(self.inner.repo_id.clone()),
        )?;
        Ok(page)
    }

    /// Spawn a periodic reconciliation loop; returns the task handle.
    /// Dropping the handle does not cancel the task.
    pub fn spawn_reconciliation(&self, interval: Duration) -> JoinHandle<()> {
        let service = self.clone();
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let _ = service.scan_now(ScanTrigger::Periodic).await;
            }
        })
    }

    pub fn spawn_default_reconciliation(&self) -> JoinHandle<()> {
        self.spawn_reconciliation(DEFAULT_RECONCILE_INTERVAL)
    }

    /// Run a blocking repository operation while holding the per-repo async
    /// lock and advisory file lock. Used by MergeGate transitions.
    pub(crate) async fn run_locked<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&RepoService) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let service = self.clone();
        let lock = self.inner.op_lock.clone().lock_owned().await;
        tokio::task::spawn_blocking(move || {
            let _lock = lock;
            let _file_lock =
                FileLockGuard::acquire(&service.inner.state_dir, &service.inner.repo_id)?;
            f(&service)
        })
        .await
        .map_err(join_err)?
    }

    /// Run a blocking read/build operation on the blocking pool without
    /// taking the repository write lock.
    pub(crate) async fn run_blocking<F, T>(&self, f: F) -> Result<T>
    where
        F: FnOnce(&RepoService) -> Result<T> + Send + 'static,
        T: Send + 'static,
    {
        let service = self.clone();
        tokio::task::spawn_blocking(move || f(&service))
            .await
            .map_err(join_err)?
    }

    /// Fresh list of refs from git.
    pub async fn refs_list(&self) -> Result<Vec<RefEntry>> {
        self.run_blocking(|service| service.inner.repo.list_refs())
            .await
    }

    /// Fresh list of worktrees from git.
    pub async fn worktree_list(&self) -> Result<Vec<WorktreeInfo>> {
        self.run_blocking(|service| service.inner.repo.list_worktrees())
            .await
    }

    /// Derived lanes for the open repository: worktrees and local branches
    /// combined with persisted display overrides.
    pub async fn lanes_list(&self) -> Result<Vec<Lane>> {
        let refs = self.refs_list().await?;
        let worktrees = self.worktree_list().await?;
        let service = self.clone();
        let configs = tokio::task::spawn_blocking(move || {
            service
                .inner
                .store
                .lane_display_configs(&service.inner.repo_id)
        })
        .await
        .map_err(join_err)??;
        Ok(derive_lanes(self.repo_id(), &worktrees, &refs, &configs))
    }

    /// Combined status snapshot for the `status.get` RPC.
    pub async fn status_get(&self) -> Result<StatusResult> {
        self.run_blocking(|service| {
            let scan = service.inner.repo.scan()?;
            let merge_gates = service.inner.store.merge_gates(&service.inner.repo_id)?;
            let latest_seq = service.inner.store.latest_seq()?;
            Ok(StatusResult {
                repository: scan.repository,
                refs: scan.refs,
                worktrees: scan.worktrees,
                merge_gates,
                latest_seq,
            })
        })
        .await
    }

    /// Fresh status for one worktree by id (`status.get` per section 9).
    pub async fn status_get_worktree(&self, worktree_id: &str) -> Result<Option<WorktreeInfo>> {
        let worktree_id = worktree_id.to_string();
        self.run_blocking(move |service| {
            let worktrees = service.inner.repo.list_worktrees()?;
            Ok(worktrees.into_iter().find(|wt| wt.id == worktree_id))
        })
        .await
    }

    pub async fn diff_commit(&self, oid: &str) -> Result<Vec<FileDiff>> {
        let oid = oid.to_string();
        self.run_blocking(move |service| service.inner.repo.diff_commit(&oid))
            .await
    }

    pub async fn diff_worktree(
        &self,
        worktree: Option<&str>,
        scope: DiffScope,
    ) -> Result<Vec<FileDiff>> {
        let worktree = worktree.map(str::to_string);
        self.run_blocking(move |service| {
            let path = resolve_worktree_path(service, worktree.as_deref())?;
            diff_worktree(&path, scope)
        })
        .await
    }

    pub async fn diff_branch(
        &self,
        base: &str,
        branch: &str,
        worktree: Option<&str>,
    ) -> Result<Vec<FileDiff>> {
        let base = base.to_string();
        let branch = branch.to_string();
        let worktree = worktree.map(str::to_string);
        self.run_blocking(move |service| {
            let path = resolve_worktree_path(service, worktree.as_deref())?;
            diff_branch(&path, &base, &branch)
        })
        .await
    }
}

/// Fields compared when verifying that a projected worktree snapshot still
/// matches git before a write.
type WorktreeSnapshot = (PathBuf, HeadState, u32, u32, u32, u32, bool);

/// Result of `status.get` (legacy full snapshot helper).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusResult {
    pub repository: RepositoryInfo,
    pub refs: Vec<RefEntry>,
    pub worktrees: Vec<WorktreeInfo>,
    pub merge_gates: Vec<crate::projection::MergeGateRow>,
    pub latest_seq: i64,
}

/// Cursor-paginated commit graph page (`graph.page` per section 9).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GraphPage {
    pub commits: Vec<CommitInfo>,
    pub refs: Vec<RefEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

fn resolve_worktree_path(service: &RepoService, selector: Option<&str>) -> Result<PathBuf> {
    match selector {
        None => Ok(service.inner.repo.cmd().cwd().to_path_buf()),
        Some(sel) => {
            let worktrees = service.inner.repo.list_worktrees()?;
            if let Some(wt) = worktrees.iter().find(|wt| wt.id == sel) {
                return Ok(wt.path.clone());
            }
            let requested = PathBuf::from(sel);
            if let Some(wt) = worktrees.iter().find(|wt| wt.path == requested) {
                return Ok(wt.path.clone());
            }
            Err(BasakaError::Internal(format!(
                "unknown worktree selector: {sel}"
            )))
        }
    }
}

fn worktree_lane_for(wt: &WorktreeInfo) -> String {
    match wt
        .branch_checked_out
        .as_deref()
        .or_else(|| wt.head.branch_name())
    {
        Some(branch) => worktree_ref_lane_key(&wt.id, branch),
        None => worktree_lane_key(&wt.id),
    }
}
