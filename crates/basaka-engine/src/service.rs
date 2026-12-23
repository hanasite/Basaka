//! Per-repository service: periodic scans, diff-to-events, locked writes.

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
use basaka_core::lane::{worktree_lane_key, worktree_ref_lane_key};
use basaka_core::worktree::{
    HeadState, RepositoryInfo, ScanResult, ScanTrigger, WorktreeCreateSpec, WorktreeInfo,
};
use basaka_core::{BasakaError, Result};
use basaka_git::GitRepo;
use tokio::sync::Mutex as AsyncMutex;
use tokio::task::JoinHandle;

use crate::projection::{RefRow, WorktreeRow};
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
        // [pending verification] stale lock files left by a crashed process
        // are reported as GitBusy rather than probed for pid liveness.
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                return Err(BasakaError::GitBusy)
            }
            Err(err) => return Err(BasakaError::Io(err)),
        };
        use std::io::Write;
        let _ = write!(file, "{}", std::process::id());
        let _ = file.flush();
        Ok(FileLockGuard {
            path,
            file: Some(file),
        })
    }
}

impl Drop for FileLockGuard {
    fn drop(&mut self) {
        self.file.take();
        let _ = std::fs::remove_file(&self.path);
    }
}

impl RepoService {
    /// Open the git repo at `path` with its store at
    /// `<common_dir>/.basaka/state.db`, emit `repo.opened` if needed and run
    /// an initial baseline scan.
    pub async fn open(path: impl AsRef<Path>) -> Result<Self> {
        let repo = basaka_git::open(path)?;
        let state_dir = repo.common_dir().join(".basaka");
        let store = EventStore::open(state_dir.join("state.db"))?;
        Self::from_parts(repo, store, state_dir).await
    }

    /// Same as `open`, but sharing a caller-provided store.
    pub async fn open_with_store(path: impl AsRef<Path>, store: EventStore) -> Result<Self> {
        let repo = basaka_git::open(path)?;
        let state_dir = repo.common_dir().join(".basaka");
        Self::from_parts(repo, store, state_dir).await
    }

    async fn from_parts(repo: GitRepo, store: EventStore, state_dir: PathBuf) -> Result<Self> {
        let repo_id = repo.id().to_string();
        let service = RepoService {
            inner: Arc::new(Inner {
                repo,
                op_lock: shared_op_lock(&repo_id),
                repo_id,
                store,
                state_dir,
            }),
        };
        let info = service.inner.repo.info().clone();
        service.emit_repo_opened_if_needed(&info)?;
        service.scan_now(ScanTrigger::Manual).await?;
        Ok(service)
    }

    pub fn store(&self) -> &EventStore {
        &self.inner.store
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
        let _lock = self.inner.op_lock.lock().await;
        let _file_lock = FileLockGuard::acquire(&self.inner.state_dir, &self.inner.repo_id)?;
        self.scan_locked(trigger)
    }

    fn scan_locked(&self, trigger: ScanTrigger) -> Result<ScanReport> {
        let scan = self.inner.repo.scan()?;
        let pending = self.diff_scan(&scan)?;
        let mut emitted = Vec::with_capacity(pending.len() + 1);
        for new_event in pending {
            emitted.push(self.inner.store.append(new_event)?);
        }
        let changed_count = emitted.len();
        let completed = self.inner.store.append(
            NewEvent::engine(EventPayload::RepoScanCompleted(
                RepoScanCompletedPayload {
                    trigger,
                    changed_count: changed_count as u32,
                },
            ))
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

        // New commits reachable from moved tips. Brand-new refs (old_oid ==
        // None) only record the tip commit via graph loading rather than a
        // commit.created burst; [pending verification] revisit if first-clone
        // history should be event-sourced. A worktree moving off an unborn
        // HEAD records its first commit.
        let mut seen_commits: HashSet<String> = HashSet::new();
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
            let commits = self
                .inner
                .repo
                .graph_incremental(&[new_oid], &known, limit)?;
            let mut commits = commits;
            commits.reverse();
            for commit in commits {
                if !seen_commits.insert(commit.oid.clone()) {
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

        let projected_wts: HashMap<String, (PathBuf, HeadState, u32, u32, u32, u32, bool)> = self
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
        let scanned_wts: HashMap<String, (PathBuf, HeadState, u32, u32, u32, u32, bool)> = scan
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
        let _lock = self.inner.op_lock.lock().await;
        let _file_lock = FileLockGuard::acquire(&self.inner.state_dir, &self.inner.repo_id)?;
        self.verify_snapshot_locked()?;
        let created = self.inner.repo.worktree_create(path, spec)?;
        // Post-scan runs while the lock is held so no other engine write can
        // interleave between the git command and its event.
        self.scan_locked(ScanTrigger::AfterWrite)?;
        Ok(created)
    }

    /// Remove a worktree under the operation lock, then rescan and emit.
    pub async fn worktree_remove(&self, path: &Path, force: bool) -> Result<()> {
        let _lock = self.inner.op_lock.lock().await;
        let _file_lock = FileLockGuard::acquire(&self.inner.state_dir, &self.inner.repo_id)?;
        self.verify_snapshot_locked()?;
        self.inner.repo.worktree_remove(path, force)?;
        self.scan_locked(ScanTrigger::AfterWrite)?;
        Ok(())
    }

    /// Page of commits for the graph view, defaulting to all tips. Emits
    /// `graph.loaded`; `new_commit_count` is the page size
    /// [pending verification] until the graph cache tracks known commits.
    pub fn graph_page(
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
