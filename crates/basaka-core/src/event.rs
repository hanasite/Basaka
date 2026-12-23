//! Event envelope and typed payloads (EVENT_SPEC v0.1).
//!
//! `EventEnvelope` flattens `payload` so the serialized JSON places `type`
//! and `payload` at the top level, matching EVENT_SPEC section 2.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::agent::{ConversationKind, ConversationState, ObservationLevel, RunState};
use crate::git::RefKind;
use crate::ids::{ConversationId, MergeGateId, RefName, RepoId, RunId, Sha, Timestamp, WorktreeId};
use crate::lane::LaneKey;
use crate::merge::{ConflictFile, MergeGateState, MergeStrategy};
use crate::worktree::{HeadState, ScanTrigger};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventSource {
    Hook,
    Transcript,
    Pty,
    Engine,
    Git,
    User,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DedupKind {
    Exact,
    Heuristic,
    None,
}

// ---------------------------------------------------------------------------
// 3.1 Repository / graph payloads
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RepoOpenedPayload {
    pub root_path: PathBuf,
    pub git_dir: PathBuf,
    pub common_dir: PathBuf,
    pub is_bare: bool,
    pub is_unborn: bool,
    pub git_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RepoScanCompletedPayload {
    pub trigger: ScanTrigger,
    pub changed_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RefUpdatedPayload {
    #[serde(rename = "ref")]
    pub ref_name: RefName,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_oid: Option<Sha>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_oid: Option<Sha>,
    pub kind: RefKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct GraphLoadedPayload {
    pub tip_count: u32,
    pub new_commit_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
}

// ---------------------------------------------------------------------------
// 3.2 Worktree payloads
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct WorktreeCreatedPayload {
    pub worktree_id: WorktreeId,
    pub path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<RefName>,
    pub head: HeadState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct WorktreeRemovedPayload {
    pub worktree_id: WorktreeId,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct WorktreeHeadChangedPayload {
    pub worktree_id: WorktreeId,
    pub head: HeadState,
    pub previous_head: HeadState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct WorktreeDirtyChangedPayload {
    pub worktree_id: WorktreeId,
    pub dirty: bool,
    pub staged: u32,
    pub unstaged: u32,
    pub untracked: u32,
    pub conflicted: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeBusyReason {
    IndexLock,
    Detached,
    Prunable,
    Locked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct WorktreeBusyPayload {
    pub worktree_id: WorktreeId,
    pub reason: WorktreeBusyReason,
}

// ---------------------------------------------------------------------------
// 3.3 Git change payloads
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct CommitCreatedPayload {
    pub oid: Sha,
    pub parents: Vec<Sha>,
    pub author_ts: i64,
    pub committer_ts: i64,
    pub subject: String,
    pub refs: Vec<RefName>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FileChangeKind {
    #[serde(rename = "A")]
    Added,
    #[serde(rename = "M")]
    Modified,
    #[serde(rename = "D")]
    Deleted,
    #[serde(rename = "R")]
    Renamed,
    #[serde(rename = "C")]
    Copied,
    #[serde(rename = "U")]
    Unmerged,
    #[serde(rename = "?")]
    Untracked,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FileChange {
    pub worktree_id: WorktreeId,
    pub path: String,
    pub change: FileChangeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
}

/// Batch file change event; v0.1 caps `changes` at 200 entries [pending].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct FilesChangedPayload {
    pub changes: Vec<FileChange>,
}

// ---------------------------------------------------------------------------
// 3.4 Conversation / Session / Run payloads
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ConversationCreatedPayload {
    pub conversation_id: ConversationId,
    pub kind: ConversationKind,
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<WorktreeId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct ConversationStateChangedPayload {
    pub conversation_id: ConversationId,
    pub state: ConversationState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RunCreatedPayload {
    pub run_id: RunId,
    pub conversation_id: ConversationId,
    pub worktree_id: WorktreeId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RunStartedPayload {
    pub run_id: RunId,
    pub pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RunStateChangedPayload {
    pub run_id: RunId,
    pub state: RunState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct RunExitedPayload {
    pub run_id: RunId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signal: Option<String>,
    pub duration_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AgentStartedPayload {
    pub run_id: RunId,
    pub provider_id: String,
    pub pid: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct AgentExitedPayload {
    pub run_id: RunId,
    pub provider_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SessionBoundPayload {
    pub conversation_id: ConversationId,
    pub provider_session_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SessionResumedPayload {
    pub conversation_id: ConversationId,
    pub provider_session_id: String,
    pub run_id: RunId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SessionObservationDegradedPayload {
    pub run_id: RunId,
    pub from: ObservationLevel,
    pub to: ObservationLevel,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SessionObservationRecoveredPayload {
    pub run_id: RunId,
    pub from: ObservationLevel,
    pub to: ObservationLevel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct SessionOutputPayload {
    pub run_id: RunId,
    pub text_excerpt: String,
    pub truncated: bool,
}

/// File change kind reported by `memory.changed` (added/modified only;
/// deletions are not reviewable copies back to the user area).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryChangeKind {
    Added,
    Modified,
}

/// One memory file changed relative to the conversation's baseline snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MemoryChangedFile {
    pub path: String,
    pub kind: MemoryChangeKind,
}

/// Emitted when a run ends with pending auto-memory changes under the
/// conversation's isolated config dir.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MemoryChangedPayload {
    pub conversation_id: ConversationId,
    pub changes: Vec<MemoryChangedFile>,
}

// ---------------------------------------------------------------------------
// 3.5 MergeGate payloads
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeGateCreatedPayload {
    pub gate_id: MergeGateId,
    pub source_ref: RefName,
    pub target_ref: RefName,
    pub strategy: MergeStrategy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeGatePreflightedPayload {
    pub gate_id: MergeGateId,
    pub clean: bool,
    pub conflicts: Vec<ConflictFile>,
    pub snapshot_digest: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeGateConflictPayload {
    pub gate_id: MergeGateId,
    pub files: Vec<ConflictFile>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeGateStalePayload {
    pub gate_id: MergeGateId,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeGateReadyPayload {
    pub gate_id: MergeGateId,
    /// Set when the gate returned to Ready because a merge attempt was
    /// rejected for an environmental reason (for example `WORKTREE_DIRTY`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure_code: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeGateApprovedPayload {
    pub gate_id: MergeGateId,
    pub approved_by: String,
}

/// Expected outcome of a merge execution, persisted with `merge_gate.merging`.
///
/// Rather than predicting a new commit oid, the intent records the target's
/// old tip, the source tip, the merged tree and expected parents so recovery
/// can validate the actual target tip structurally. `expected_parents` is
/// empty for fast-forward merges (the tip must equal `source_oid`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeIntent {
    pub target_ref: RefName,
    pub old_oid: Sha,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_oid: Option<Sha>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_oid: Option<Sha>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub expected_parents: Vec<Sha>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree_id: Option<WorktreeId>,
    pub strategy: MergeStrategy,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeGateMergingPayload {
    pub gate_id: MergeGateId,
    pub intent: MergeIntent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MergeMode {
    WorktreeMerge,
    CasRefUpdate,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeGateMergedPayload {
    pub gate_id: MergeGateId,
    pub result_oid: Sha,
    pub mode: MergeMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeGateFailedPayload {
    pub gate_id: MergeGateId,
    pub error_code: String,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeGateCancelledPayload {
    pub gate_id: MergeGateId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeGateRejectedPayload {
    pub gate_id: MergeGateId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct MergeGateRecoveredPayload {
    pub gate_id: MergeGateId,
    pub found_state: MergeGateState,
    pub resolved_to: MergeGateState,
}

// ---------------------------------------------------------------------------
// Tagged payload enum
// ---------------------------------------------------------------------------

/// All v0.1 event types. Serializes as `{"type": "...", "payload": {...}}`
/// and is flattened into `EventEnvelope`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "payload")]
pub enum EventPayload {
    #[serde(rename = "repo.opened")]
    RepoOpened(RepoOpenedPayload),
    #[serde(rename = "repo.scan_completed")]
    RepoScanCompleted(RepoScanCompletedPayload),
    #[serde(rename = "ref.updated")]
    RefUpdated(RefUpdatedPayload),
    #[serde(rename = "graph.loaded")]
    GraphLoaded(GraphLoadedPayload),
    #[serde(rename = "worktree.created")]
    WorktreeCreated(WorktreeCreatedPayload),
    #[serde(rename = "worktree.removed")]
    WorktreeRemoved(WorktreeRemovedPayload),
    #[serde(rename = "worktree.head_changed")]
    WorktreeHeadChanged(WorktreeHeadChangedPayload),
    #[serde(rename = "worktree.dirty_changed")]
    WorktreeDirtyChanged(WorktreeDirtyChangedPayload),
    #[serde(rename = "worktree.busy")]
    WorktreeBusy(WorktreeBusyPayload),
    #[serde(rename = "commit.created")]
    CommitCreated(CommitCreatedPayload),
    #[serde(rename = "files.changed")]
    FilesChanged(FilesChangedPayload),
    #[serde(rename = "conversation.created")]
    ConversationCreated(ConversationCreatedPayload),
    #[serde(rename = "conversation.state_changed")]
    ConversationStateChanged(ConversationStateChangedPayload),
    #[serde(rename = "run.created")]
    RunCreated(RunCreatedPayload),
    #[serde(rename = "run.started")]
    RunStarted(RunStartedPayload),
    #[serde(rename = "run.state_changed")]
    RunStateChanged(RunStateChangedPayload),
    #[serde(rename = "run.exited")]
    RunExited(RunExitedPayload),
    #[serde(rename = "agent.started")]
    AgentStarted(AgentStartedPayload),
    #[serde(rename = "agent.exited")]
    AgentExited(AgentExitedPayload),
    #[serde(rename = "session.bound")]
    SessionBound(SessionBoundPayload),
    #[serde(rename = "session.resumed")]
    SessionResumed(SessionResumedPayload),
    #[serde(rename = "session.observation_degraded")]
    SessionObservationDegraded(SessionObservationDegradedPayload),
    #[serde(rename = "session.observation_recovered")]
    SessionObservationRecovered(SessionObservationRecoveredPayload),
    #[serde(rename = "session.output")]
    SessionOutput(SessionOutputPayload),
    #[serde(rename = "memory.changed")]
    MemoryChanged(MemoryChangedPayload),
    #[serde(rename = "merge_gate.created")]
    MergeGateCreated(MergeGateCreatedPayload),
    #[serde(rename = "merge_gate.preflighted")]
    MergeGatePreflighted(MergeGatePreflightedPayload),
    #[serde(rename = "merge_gate.conflict")]
    MergeGateConflict(MergeGateConflictPayload),
    #[serde(rename = "merge_gate.stale")]
    MergeGateStale(MergeGateStalePayload),
    #[serde(rename = "merge_gate.ready")]
    MergeGateReady(MergeGateReadyPayload),
    #[serde(rename = "merge_gate.approved")]
    MergeGateApproved(MergeGateApprovedPayload),
    #[serde(rename = "merge_gate.merging")]
    MergeGateMerging(MergeGateMergingPayload),
    #[serde(rename = "merge_gate.merged")]
    MergeGateMerged(MergeGateMergedPayload),
    #[serde(rename = "merge_gate.failed")]
    MergeGateFailed(MergeGateFailedPayload),
    #[serde(rename = "merge_gate.cancelled")]
    MergeGateCancelled(MergeGateCancelledPayload),
    #[serde(rename = "merge_gate.rejected")]
    MergeGateRejected(MergeGateRejectedPayload),
    #[serde(rename = "merge_gate.recovered")]
    MergeGateRecovered(MergeGateRecoveredPayload),
}

impl EventPayload {
    /// Serialized `type` string, e.g. `"run.state_changed"`.
    pub fn event_type(&self) -> &'static str {
        match self {
            EventPayload::RepoOpened(_) => "repo.opened",
            EventPayload::RepoScanCompleted(_) => "repo.scan_completed",
            EventPayload::RefUpdated(_) => "ref.updated",
            EventPayload::GraphLoaded(_) => "graph.loaded",
            EventPayload::WorktreeCreated(_) => "worktree.created",
            EventPayload::WorktreeRemoved(_) => "worktree.removed",
            EventPayload::WorktreeHeadChanged(_) => "worktree.head_changed",
            EventPayload::WorktreeDirtyChanged(_) => "worktree.dirty_changed",
            EventPayload::WorktreeBusy(_) => "worktree.busy",
            EventPayload::CommitCreated(_) => "commit.created",
            EventPayload::FilesChanged(_) => "files.changed",
            EventPayload::ConversationCreated(_) => "conversation.created",
            EventPayload::ConversationStateChanged(_) => "conversation.state_changed",
            EventPayload::RunCreated(_) => "run.created",
            EventPayload::RunStarted(_) => "run.started",
            EventPayload::RunStateChanged(_) => "run.state_changed",
            EventPayload::RunExited(_) => "run.exited",
            EventPayload::AgentStarted(_) => "agent.started",
            EventPayload::AgentExited(_) => "agent.exited",
            EventPayload::SessionBound(_) => "session.bound",
            EventPayload::SessionResumed(_) => "session.resumed",
            EventPayload::SessionObservationDegraded(_) => "session.observation_degraded",
            EventPayload::SessionObservationRecovered(_) => "session.observation_recovered",
            EventPayload::SessionOutput(_) => "session.output",
            EventPayload::MemoryChanged(_) => "memory.changed",
            EventPayload::MergeGateCreated(_) => "merge_gate.created",
            EventPayload::MergeGatePreflighted(_) => "merge_gate.preflighted",
            EventPayload::MergeGateConflict(_) => "merge_gate.conflict",
            EventPayload::MergeGateStale(_) => "merge_gate.stale",
            EventPayload::MergeGateReady(_) => "merge_gate.ready",
            EventPayload::MergeGateApproved(_) => "merge_gate.approved",
            EventPayload::MergeGateMerging(_) => "merge_gate.merging",
            EventPayload::MergeGateMerged(_) => "merge_gate.merged",
            EventPayload::MergeGateFailed(_) => "merge_gate.failed",
            EventPayload::MergeGateCancelled(_) => "merge_gate.cancelled",
            EventPayload::MergeGateRejected(_) => "merge_gate.rejected",
            EventPayload::MergeGateRecovered(_) => "merge_gate.recovered",
        }
    }

    /// Schema version of this event type. Bump only on breaking changes.
    pub fn schema_version(&self) -> u32 {
        1
    }
}

/// Event envelope per EVENT_SPEC section 2.
///
/// `payload` is flattened, so serialized JSON has top-level `type` and
/// `payload` keys alongside the envelope fields.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub struct EventEnvelope {
    pub id: String,
    pub seq: i64,
    pub version: u32,
    pub ts: Timestamp,
    pub source: EventSource,
    pub source_event_id: Option<String>,
    pub repo_id: Option<RepoId>,
    pub worktree_id: Option<WorktreeId>,
    pub lane_key: Option<LaneKey>,
    pub conversation_id: Option<ConversationId>,
    pub run_id: Option<RunId>,
    pub session_id: Option<String>,
    pub correlation_id: Option<String>,
    pub causation_id: Option<String>,
    pub dedup: DedupKind,
    #[serde(flatten)]
    pub payload: EventPayload,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::ScanTrigger;
    use chrono::TimeZone;

    fn ts() -> Timestamp {
        chrono::Utc.with_ymd_and_hms(2026, 12, 23, 0, 0, 0).unwrap()
            + chrono::Duration::milliseconds(123)
    }

    fn envelope(payload: EventPayload) -> EventEnvelope {
        EventEnvelope {
            id: "01JD0000000000000000000000".into(),
            seq: 7,
            version: payload.schema_version(),
            ts: ts(),
            source: EventSource::Engine,
            source_event_id: None,
            repo_id: Some("r_repo".into()),
            worktree_id: Some("w1".into()),
            lane_key: Some("wt:w1+ref:refs/heads/main".into()),
            conversation_id: None,
            run_id: None,
            session_id: None,
            correlation_id: None,
            causation_id: None,
            dedup: DedupKind::None,
            payload,
        }
    }

    fn sample_payloads() -> Vec<EventPayload> {
        let file = |path: &str| ConflictFile {
            path: path.into(),
            kind: None,
        };
        vec![
            EventPayload::RepoOpened(RepoOpenedPayload {
                root_path: "/tmp/repo".into(),
                git_dir: "/tmp/repo/.git".into(),
                common_dir: "/tmp/repo/.git".into(),
                is_bare: false,
                is_unborn: false,
                git_version: "2.55.0".into(),
                problem: None,
            }),
            EventPayload::RepoScanCompleted(RepoScanCompletedPayload {
                trigger: ScanTrigger::Watcher,
                changed_count: 3,
            }),
            EventPayload::RefUpdated(RefUpdatedPayload {
                ref_name: "refs/heads/main".into(),
                old_oid: Some("1111111".into()),
                new_oid: Some("2222222".into()),
                kind: RefKind::Branch,
            }),
            EventPayload::GraphLoaded(GraphLoadedPayload {
                tip_count: 4,
                new_commit_count: 2,
                cursor: Some("2222222".into()),
            }),
            EventPayload::WorktreeCreated(WorktreeCreatedPayload {
                worktree_id: "w2".into(),
                path: "/tmp/repo-wt".into(),
                branch: Some("refs/heads/feat".into()),
                head: HeadState::Branch {
                    ref_name: "refs/heads/feat".into(),
                    oid: "3333333".into(),
                },
            }),
            EventPayload::WorktreeRemoved(WorktreeRemovedPayload {
                worktree_id: "w2".into(),
                path: "/tmp/repo-wt".into(),
            }),
            EventPayload::WorktreeHeadChanged(WorktreeHeadChangedPayload {
                worktree_id: "w1".into(),
                head: HeadState::Detached {
                    oid: "4444444".into(),
                },
                previous_head: HeadState::Branch {
                    ref_name: "refs/heads/main".into(),
                    oid: "2222222".into(),
                },
            }),
            EventPayload::WorktreeDirtyChanged(WorktreeDirtyChangedPayload {
                worktree_id: "w1".into(),
                dirty: true,
                staged: 1,
                unstaged: 2,
                untracked: 3,
                conflicted: 0,
            }),
            EventPayload::WorktreeBusy(WorktreeBusyPayload {
                worktree_id: "w1".into(),
                reason: WorktreeBusyReason::IndexLock,
            }),
            EventPayload::CommitCreated(CommitCreatedPayload {
                oid: "2222222".into(),
                parents: vec!["1111111".into()],
                author_ts: 1_700_000_000,
                committer_ts: 1_700_000_001,
                subject: "feat: add".into(),
                refs: vec!["refs/heads/main".into()],
            }),
            EventPayload::FilesChanged(FilesChangedPayload {
                changes: vec![FileChange {
                    worktree_id: "w1".into(),
                    path: "src/lib.rs".into(),
                    change: FileChangeKind::Modified,
                    old_path: None,
                }],
            }),
            EventPayload::ConversationCreated(ConversationCreatedPayload {
                conversation_id: "c1".into(),
                kind: ConversationKind::Lane,
                provider_id: "claude".into(),
                worktree_id: Some("w1".into()),
                profile_id: None,
            }),
            EventPayload::ConversationStateChanged(ConversationStateChangedPayload {
                conversation_id: "c1".into(),
                state: ConversationState::Idle,
            }),
            EventPayload::RunCreated(RunCreatedPayload {
                run_id: "run1".into(),
                conversation_id: "c1".into(),
                worktree_id: "w1".into(),
            }),
            EventPayload::RunStarted(RunStartedPayload {
                run_id: "run1".into(),
                pid: 4242,
            }),
            EventPayload::RunStateChanged(RunStateChangedPayload {
                run_id: "run1".into(),
                state: RunState::WaitingForInput,
                reason: Some("hook".into()),
            }),
            EventPayload::RunExited(RunExitedPayload {
                run_id: "run1".into(),
                exit_code: Some(0),
                signal: None,
                duration_ms: 1234,
            }),
            EventPayload::AgentStarted(AgentStartedPayload {
                run_id: "run1".into(),
                provider_id: "claude".into(),
                pid: 4242,
            }),
            EventPayload::AgentExited(AgentExitedPayload {
                run_id: "run1".into(),
                provider_id: "claude".into(),
                exit_code: Some(0),
            }),
            EventPayload::SessionBound(SessionBoundPayload {
                conversation_id: "c1".into(),
                provider_session_id: "sess_abc".into(),
            }),
            EventPayload::SessionResumed(SessionResumedPayload {
                conversation_id: "c1".into(),
                provider_session_id: "sess_abc".into(),
                run_id: "run2".into(),
            }),
            EventPayload::SessionObservationDegraded(SessionObservationDegradedPayload {
                run_id: "run1".into(),
                from: ObservationLevel::FullHook,
                to: ObservationLevel::Transcript,
                reason: "hook_silent".into(),
            }),
            EventPayload::SessionObservationRecovered(SessionObservationRecoveredPayload {
                run_id: "run1".into(),
                from: ObservationLevel::Transcript,
                to: ObservationLevel::FullHook,
            }),
            EventPayload::SessionOutput(SessionOutputPayload {
                run_id: "run1".into(),
                text_excerpt: "hello".into(),
                truncated: false,
            }),
            EventPayload::MemoryChanged(MemoryChangedPayload {
                conversation_id: "c1".into(),
                changes: vec![MemoryChangedFile {
                    path: "MEMORY.md".into(),
                    kind: MemoryChangeKind::Added,
                }],
            }),
            EventPayload::MergeGateCreated(MergeGateCreatedPayload {
                gate_id: "g1".into(),
                source_ref: "refs/heads/feat".into(),
                target_ref: "refs/heads/main".into(),
                strategy: MergeStrategy::MergeCommit,
            }),
            EventPayload::MergeGatePreflighted(MergeGatePreflightedPayload {
                gate_id: "g1".into(),
                clean: false,
                conflicts: vec![file("a.txt")],
                snapshot_digest: "deadbeef".into(),
            }),
            EventPayload::MergeGateConflict(MergeGateConflictPayload {
                gate_id: "g1".into(),
                files: vec![file("a.txt")],
            }),
            EventPayload::MergeGateStale(MergeGateStalePayload {
                gate_id: "g1".into(),
                reasons: vec!["target_moved".into()],
            }),
            EventPayload::MergeGateReady(MergeGateReadyPayload {
                gate_id: "g1".into(),
                failure_code: None,
            }),
            EventPayload::MergeGateApproved(MergeGateApprovedPayload {
                gate_id: "g1".into(),
                approved_by: "human".into(),
            }),
            EventPayload::MergeGateMerging(MergeGateMergingPayload {
                gate_id: "g1".into(),
                intent: MergeIntent {
                    target_ref: "refs/heads/main".into(),
                    old_oid: "2222222".into(),
                    source_oid: Some("3333333".into()),
                    tree_oid: Some("4444444".into()),
                    expected_parents: vec!["2222222".into(), "3333333".into()],
                    worktree_id: Some("w_main".into()),
                    strategy: MergeStrategy::MergeCommit,
                },
            }),
            EventPayload::MergeGateMerged(MergeGateMergedPayload {
                gate_id: "g1".into(),
                result_oid: "5555555".into(),
                mode: MergeMode::WorktreeMerge,
            }),
            EventPayload::MergeGateFailed(MergeGateFailedPayload {
                gate_id: "g1".into(),
                error_code: "WORKTREE_DIRTY".into(),
                message: "target worktree is dirty".into(),
            }),
            EventPayload::MergeGateCancelled(MergeGateCancelledPayload {
                gate_id: "g1".into(),
            }),
            EventPayload::MergeGateRejected(MergeGateRejectedPayload {
                gate_id: "g1".into(),
                reason: Some("not wanted".into()),
            }),
            EventPayload::MergeGateRecovered(MergeGateRecoveredPayload {
                gate_id: "g1".into(),
                found_state: MergeGateState::Merging,
                resolved_to: MergeGateState::Merged,
            }),
        ]
    }

    #[test]
    fn all_v01_event_types_are_covered() {
        let payloads = sample_payloads();
        let mut names: Vec<&str> = payloads.iter().map(|p| p.event_type()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), 37, "expected 37 distinct v0.1 event types");
        for name in &names {
            assert!(
                !name.is_empty()
                    && name
                        .chars()
                        .all(|c| c.is_ascii_lowercase() || c == '.' || c == '_'),
                "unexpected event type name: {name}"
            );
        }
        assert!(names.contains(&"repo.opened"));
        assert!(names.contains(&"session.observation_recovered"));
        assert!(names.contains(&"memory.changed"));
        assert!(names.contains(&"merge_gate.recovered"));
    }

    #[test]
    fn envelope_round_trip_for_every_payload() {
        for payload in sample_payloads() {
            let event_type = payload.event_type().to_string();
            let env = envelope(payload);
            let value = serde_json::to_value(&env).unwrap();

            // type and payload are top-level (flattened), not nested.
            assert_eq!(value["type"], serde_json::json!(event_type));
            assert!(
                value.get("payload").is_some(),
                "missing payload for {event_type}"
            );
            assert!(
                value["payload"].is_object(),
                "payload not object for {event_type}"
            );
            assert!(
                value["payload"].get("type").is_none(),
                "payload must not nest type for {event_type}"
            );
            assert!(value.get("payload").is_some());
            assert_eq!(value["id"], "01JD0000000000000000000000");
            assert_eq!(value["seq"], 7);
            assert_eq!(value["version"], 1);
            assert_eq!(value["source"], "engine");
            assert_eq!(value["dedup"], "none");
            assert_eq!(value["ts"], "2026-12-23T00:00:00.123Z");

            let back: EventEnvelope = serde_json::from_value(value).unwrap();
            assert_eq!(back, env, "round trip failed for {event_type}");
        }
    }

    #[test]
    fn envelope_optional_fields_serialize_null() {
        let env = envelope(EventPayload::MergeGateReady(MergeGateReadyPayload {
            gate_id: "g1".into(),
            failure_code: None,
        }));
        let value = serde_json::to_value(&env).unwrap();
        assert_eq!(value["source_event_id"], serde_json::Value::Null);
        assert_eq!(value["conversation_id"], serde_json::Value::Null);
        assert_eq!(value["causation_id"], serde_json::Value::Null);
        assert_eq!(value["payload"], serde_json::json!({"gate_id": "g1"}));
    }

    #[test]
    fn payload_optional_fields_are_omitted_when_none() {
        let env = envelope(EventPayload::RefUpdated(RefUpdatedPayload {
            ref_name: "refs/heads/main".into(),
            old_oid: None,
            new_oid: Some("2222222".into()),
            kind: RefKind::Branch,
        }));
        let value = serde_json::to_value(&env).unwrap();
        assert_eq!(
            value["payload"],
            serde_json::json!({"ref": "refs/heads/main", "new_oid": "2222222", "kind": "branch"})
        );
    }

    #[test]
    fn worktree_head_changed_payload_has_tagged_head() {
        let env = envelope(EventPayload::WorktreeHeadChanged(
            WorktreeHeadChangedPayload {
                worktree_id: "w1".into(),
                head: HeadState::Unborn {
                    ref_name: "refs/heads/main".into(),
                },
                previous_head: HeadState::Branch {
                    ref_name: "refs/heads/main".into(),
                    oid: "1111111".into(),
                },
            },
        ));
        let value = serde_json::to_value(&env).unwrap();
        assert_eq!(
            value["payload"]["head"],
            serde_json::json!({"kind": "unborn", "ref_name": "refs/heads/main"})
        );
        assert_eq!(
            value["payload"]["previous_head"],
            serde_json::json!({"kind": "branch", "ref_name": "refs/heads/main", "oid": "1111111"})
        );
    }

    #[test]
    fn merge_gate_ready_omits_or_serializes_failure_code() {
        let env = envelope(EventPayload::MergeGateReady(MergeGateReadyPayload {
            gate_id: "g1".into(),
            failure_code: Some("WORKTREE_DIRTY".into()),
        }));
        let value = serde_json::to_value(&env).unwrap();
        assert_eq!(
            value["payload"],
            serde_json::json!({"gate_id": "g1", "failure_code": "WORKTREE_DIRTY"})
        );
        let back: EventEnvelope = serde_json::from_value(value).unwrap();
        assert_eq!(back, env);

        let env = envelope(EventPayload::MergeGateReady(MergeGateReadyPayload {
            gate_id: "g1".into(),
            failure_code: None,
        }));
        let value = serde_json::to_value(&env).unwrap();
        assert_eq!(value["payload"], serde_json::json!({"gate_id": "g1"}));
    }

    #[test]
    fn unknown_event_type_fails_to_deserialize_cleanly() {
        let mut value = serde_json::to_value(envelope(EventPayload::MergeGateReady(
            MergeGateReadyPayload {
                gate_id: "g1".into(),
                failure_code: None,
            },
        )))
        .unwrap();
        value["type"] = serde_json::json!("future.unknown");
        assert!(serde_json::from_value::<EventEnvelope>(value).is_err());
    }
}
