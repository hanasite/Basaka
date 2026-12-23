// TypeScript mirrors of the engine JSON shapes (serde snake_case).
// Field names match the serialized wire format exactly.

export type RepoId = string;
export type WorktreeId = string;
export type ConversationId = string;
export type RunId = string;
export type MergeGateId = string;
export type Timestamp = string;
export type Sha = string;
export type RefName = string;

// ---------------------------------------------------------------------------
// Git / repository
// ---------------------------------------------------------------------------

export type RefKind = 'branch' | 'tag' | 'remote';

export interface RefEntry {
  name: RefName;
  kind: RefKind;
  target_oid: Sha;
  peeled_oid: Sha | null;
}

export interface CommitInfo {
  oid: Sha;
  parents: Sha[];
  author_ts: number;
  committer_ts: number;
  subject: string;
  refs: RefName[];
}

export type HeadState =
  | { kind: 'branch'; ref_name: RefName; oid: Sha }
  | { kind: 'detached'; oid: Sha }
  | { kind: 'unborn'; ref_name: RefName };

export interface IndexState {
  staged_count: number;
  conflicted_count: number;
}

export interface WorkingState {
  unstaged_count: number;
  untracked_count: number;
  dirty: boolean;
}

export interface RepositoryInfo {
  id: RepoId;
  root_path: string;
  git_dir: string;
  common_dir: string;
  is_bare: boolean;
  is_unborn: boolean;
  git_version: string;
}

export interface WorktreeInfo {
  id: WorktreeId;
  repo_id: RepoId;
  path: string;
  git_dir: string;
  is_main: boolean;
  locked: boolean;
  prunable: boolean;
  head: HeadState;
  index_state: IndexState;
  working_state: WorkingState;
  branch_checked_out: RefName | null;
}

export type ScanTrigger = 'watcher' | 'manual' | 'periodic' | 'after_write';

export type WorktreeBranch =
  | { new: string }
  | { existing: string }
  | 'detached';

export interface GraphPage {
  commits: CommitInfo[];
  refs: RefEntry[];
  next_cursor?: string | null;
}

export interface StatusResult {
  repository: RepositoryInfo;
  refs: RefEntry[];
  worktrees: WorktreeInfo[];
  merge_gates: MergeGateRow[];
  latest_seq: number;
}

// ---------------------------------------------------------------------------
// Lanes
// ---------------------------------------------------------------------------

export interface LaneDisplayConfig {
  key: string;
  title?: string | null;
  color?: string | null;
  order?: number | null;
  hidden: boolean;
}

export interface LaneDisplay {
  title: string | null;
  color: string | null;
  order: number | null;
  hidden: boolean;
}

export interface Lane {
  key: string;
  repo_id: RepoId;
  ref_name: RefName | null;
  worktree_id: WorktreeId | null;
  tip_oid: Sha | null;
  display: LaneDisplay;
}

// ---------------------------------------------------------------------------
// Conversations / sessions / runs
// ---------------------------------------------------------------------------

export type ObservationLevel = 'full_hook' | 'transcript' | 'pty_title' | 'launch_only';
export type ConversationKind = 'top' | 'lane';
export type ConversationState = 'active' | 'idle' | 'archived';
export type IsolationMode = 'isolated' | 'shared';

export type RunState =
  | 'created'
  | 'starting'
  | 'running'
  | 'waiting_for_input'
  | 'needs_review'
  | 'completed'
  | 'failed'
  | 'archived';

export interface Conversation {
  id: ConversationId;
  repo_id: RepoId;
  kind: ConversationKind;
  provider_id: string;
  provider_session_id: string | null;
  worktree_id: WorktreeId | null;
  title: string;
  state: ConversationState;
  created_at: Timestamp;
  last_active_at: Timestamp;
}

export interface SessionRecord {
  provider_session_id: string;
  conversation_id: ConversationId;
  provider_id: string;
  created_at: Timestamp;
  resumable: boolean;
}

export interface Run {
  id: RunId;
  conversation_id: ConversationId;
  worktree_id: WorktreeId;
  pid: number | null;
  state: RunState;
  observation: ObservationLevel;
  started_at: Timestamp | null;
  ended_at: Timestamp | null;
  exit_code: number | null;
}

export interface ProfileSummary {
  id: string;
  provider_id: string;
  model: string | null;
  isolation: IsolationMode | null;
  is_default: boolean;
}

/** Result of the `run.attach` RPC and the `run.snapshot` WS frame. */
export interface AttachResult {
  run_id: RunId;
  live: boolean;
  state: RunState;
  observation: ObservationLevel;
  pid: number | null;
  cols: number;
  rows: number;
  output: string;
  truncated: boolean;
  output_total_bytes: number;
}

// ---------------------------------------------------------------------------
// Memory
// ---------------------------------------------------------------------------

export type MemoryChangeKind = 'added' | 'modified';
export type MemoryApplyAction = 'create' | 'overwrite';

export interface MemoryChange {
  path: string;
  kind: MemoryChangeKind;
  bytes: number;
}

export interface MemoryChanges {
  conversation_id: string;
  isolation: IsolationMode;
  slug: string;
  changed: MemoryChange[];
}

export interface MemoryApplyFile {
  path: string;
  action: MemoryApplyAction;
  bytes: number;
  source: string;
  destination: string;
}

export interface MemoryApplyResult {
  conversation_id: string;
  isolation: IsolationMode;
  dry_run: boolean;
  applied: boolean;
  files: MemoryApplyFile[];
  remaining: MemoryChange[];
}

// ---------------------------------------------------------------------------
// Merge gate
// ---------------------------------------------------------------------------

export type MergeStrategy = 'merge_commit' | 'fast_forward' | 'squash';

export type MergeGateState =
  | 'draft'
  | 'preflight'
  | 'conflict'
  | 'stale'
  | 'ready'
  | 'approved'
  | 'merging'
  | 'merged'
  | 'failed'
  | 'cancelled'
  | 'rejected'
  | 'recovered';

export type MergeMode = 'worktree_merge' | 'cas_ref_update';

export interface ConflictFile {
  path: string;
  kind?: string | null;
}

export interface MergeIntent {
  target_ref: RefName;
  old_oid: Sha;
  source_oid?: Sha | null;
  tree_oid?: Sha | null;
  expected_parents?: Sha[];
  worktree_id?: WorktreeId | null;
  strategy: MergeStrategy;
}

export interface MergeGateRow {
  id: MergeGateId;
  repo_id: RepoId;
  source_ref: RefName;
  target_ref: RefName;
  strategy: MergeStrategy;
  state: MergeGateState;
  approved_by: string | null;
  result_oid: Sha | null;
  failure_code: string | null;
  failure_message: string | null;
}

export interface MergeTreeResult {
  tree_oid: Sha;
  clean: boolean;
  conflicts: ConflictFile[];
}

export interface SnapshotWorktreeState {
  worktree_id: WorktreeId;
  head: HeadState;
  index: IndexState;
  working: WorkingState;
}

export interface SnapshotSource {
  ref: RefName;
  oid: Sha;
  worktree?: SnapshotWorktreeState | null;
}

export interface SnapshotTarget {
  ref: RefName;
  oid: Sha;
  checked_out_in?: WorktreeId | null;
  index: IndexState;
  working: WorkingState;
}

export interface MergeConfig {
  merge_ff: string | null;
  autocrlf: string | null;
}

export interface PreflightSnapshot {
  captured_at: string;
  source: SnapshotSource;
  target: SnapshotTarget;
  merge_base: Sha;
  merge_tree: MergeTreeResult;
  config: MergeConfig;
  merge_strategy: MergeStrategy;
}

export interface MergeFailure {
  error_code: string;
  message: string;
}

export interface MergeGate {
  id: MergeGateId;
  repo_id: RepoId;
  source_ref: RefName;
  source_oid: Sha | null;
  target_ref: RefName;
  target_oid: Sha | null;
  merge_base: Sha | null;
  strategy: MergeStrategy;
  snapshot: PreflightSnapshot | null;
  state: MergeGateState;
  created_at: string;
  updated_at: string;
  approved_by: string | null;
  result_oid: Sha | null;
  failure: MergeFailure | null;
}

export type DiffLineKind = 'ctx' | 'add' | 'del';

export interface DiffLine {
  kind: DiffLineKind;
  old_no: number | null;
  new_no: number | null;
  text: string;
}

export interface Hunk {
  header: string;
  old_start: number;
  old_lines: number;
  new_start: number;
  new_lines: number;
  lines: DiffLine[];
}

export interface FileDiff {
  path: string;
  old_path?: string | null;
  binary: boolean;
  hunks: Hunk[];
}

export type DiffScope = 'staged' | 'unstaged' | 'all';

// ---------------------------------------------------------------------------
// Events
// ---------------------------------------------------------------------------

export type EventSource = 'hook' | 'transcript' | 'pty' | 'engine' | 'git' | 'user';
export type DedupKind = 'exact' | 'heuristic' | 'none';

export type FileChangeKind = 'A' | 'M' | 'D' | 'R' | 'C' | 'U' | '?';
export type WorktreeBusyReason = 'index_lock' | 'detached' | 'prunable' | 'locked';

export interface RepoOpenedPayload {
  root_path: string;
  git_dir: string;
  common_dir: string;
  is_bare: boolean;
  is_unborn: boolean;
  git_version: string;
  problem?: string | null;
}

export interface RepoScanCompletedPayload {
  trigger: ScanTrigger;
  changed_count: number;
}

export interface RefUpdatedPayload {
  ref: RefName;
  old_oid?: Sha | null;
  new_oid?: Sha | null;
  kind: RefKind;
}

export interface GraphLoadedPayload {
  tip_count: number;
  new_commit_count: number;
  cursor?: string | null;
}

export interface WorktreeCreatedPayload {
  worktree_id: WorktreeId;
  path: string;
  branch?: RefName | null;
  head: HeadState;
}

export interface WorktreeRemovedPayload {
  worktree_id: WorktreeId;
  path: string;
}

export interface WorktreeHeadChangedPayload {
  worktree_id: WorktreeId;
  head: HeadState;
  previous_head: HeadState;
}

export interface WorktreeDirtyChangedPayload {
  worktree_id: WorktreeId;
  dirty: boolean;
  staged: number;
  unstaged: number;
  untracked: number;
  conflicted: number;
}

export interface WorktreeBusyPayload {
  worktree_id: WorktreeId;
  reason: WorktreeBusyReason;
}

export interface CommitCreatedPayload {
  oid: Sha;
  parents: Sha[];
  author_ts: number;
  committer_ts: number;
  subject: string;
  refs: RefName[];
}

export interface FileChange {
  worktree_id: WorktreeId;
  path: string;
  change: FileChangeKind;
  old_path?: string | null;
}

export interface FilesChangedPayload {
  changes: FileChange[];
}

export interface ConversationCreatedPayload {
  conversation_id: ConversationId;
  kind: ConversationKind;
  provider_id: string;
  worktree_id?: WorktreeId | null;
  profile_id?: string | null;
}

export interface ConversationStateChangedPayload {
  conversation_id: ConversationId;
  state: ConversationState;
}

export interface RunCreatedPayload {
  run_id: RunId;
  conversation_id: ConversationId;
  worktree_id: WorktreeId;
}

export interface RunStartedPayload {
  run_id: RunId;
  pid: number;
}

export interface RunStateChangedPayload {
  run_id: RunId;
  state: RunState;
  reason?: string | null;
}

export interface RunExitedPayload {
  run_id: RunId;
  exit_code?: number | null;
  signal?: string | null;
  duration_ms: number;
}

export interface AgentStartedPayload {
  run_id: RunId;
  provider_id: string;
  pid: number;
}

export interface AgentExitedPayload {
  run_id: RunId;
  provider_id: string;
  exit_code?: number | null;
}

export interface SessionBoundPayload {
  conversation_id: ConversationId;
  provider_session_id: string;
}

export interface SessionResumedPayload {
  conversation_id: ConversationId;
  provider_session_id: string;
  run_id: RunId;
}

export interface SessionObservationDegradedPayload {
  run_id: RunId;
  from: ObservationLevel;
  to: ObservationLevel;
  reason: string;
}

export interface SessionObservationRecoveredPayload {
  run_id: RunId;
  from: ObservationLevel;
  to: ObservationLevel;
}

export interface SessionOutputPayload {
  run_id: RunId;
  text_excerpt: string;
  truncated: boolean;
}

export interface MemoryChangedFile {
  path: string;
  kind: MemoryChangeKind;
}

export interface MemoryChangedPayload {
  conversation_id: ConversationId;
  changes: MemoryChangedFile[];
}

export interface MergeGateCreatedPayload {
  gate_id: MergeGateId;
  source_ref: RefName;
  target_ref: RefName;
  strategy: MergeStrategy;
}

export interface MergeGatePreflightedPayload {
  gate_id: MergeGateId;
  clean: boolean;
  conflicts: ConflictFile[];
  snapshot_digest: string;
}

export interface MergeGateConflictPayload {
  gate_id: MergeGateId;
  files: ConflictFile[];
}

export interface MergeGateStalePayload {
  gate_id: MergeGateId;
  reasons: string[];
}

export interface MergeGateReadyPayload {
  gate_id: MergeGateId;
  failure_code?: string | null;
}

export interface MergeGateApprovedPayload {
  gate_id: MergeGateId;
  approved_by: string;
}

export interface MergeGateMergingPayload {
  gate_id: MergeGateId;
  intent: MergeIntent;
}

export interface MergeGateMergedPayload {
  gate_id: MergeGateId;
  result_oid: Sha;
  mode: MergeMode;
}

export interface MergeGateFailedPayload {
  gate_id: MergeGateId;
  error_code: string;
  message: string;
}

export interface MergeGateCancelledPayload {
  gate_id: MergeGateId;
}

export interface MergeGateRejectedPayload {
  gate_id: MergeGateId;
  reason?: string | null;
}

export interface MergeGateRecoveredPayload {
  gate_id: MergeGateId;
  found_state: MergeGateState;
  resolved_to: MergeGateState;
}

export interface EventPayloadMap {
  'repo.opened': RepoOpenedPayload;
  'repo.scan_completed': RepoScanCompletedPayload;
  'ref.updated': RefUpdatedPayload;
  'graph.loaded': GraphLoadedPayload;
  'worktree.created': WorktreeCreatedPayload;
  'worktree.removed': WorktreeRemovedPayload;
  'worktree.head_changed': WorktreeHeadChangedPayload;
  'worktree.dirty_changed': WorktreeDirtyChangedPayload;
  'worktree.busy': WorktreeBusyPayload;
  'commit.created': CommitCreatedPayload;
  'files.changed': FilesChangedPayload;
  'conversation.created': ConversationCreatedPayload;
  'conversation.state_changed': ConversationStateChangedPayload;
  'run.created': RunCreatedPayload;
  'run.started': RunStartedPayload;
  'run.state_changed': RunStateChangedPayload;
  'run.exited': RunExitedPayload;
  'agent.started': AgentStartedPayload;
  'agent.exited': AgentExitedPayload;
  'session.bound': SessionBoundPayload;
  'session.resumed': SessionResumedPayload;
  'session.observation_degraded': SessionObservationDegradedPayload;
  'session.observation_recovered': SessionObservationRecoveredPayload;
  'session.output': SessionOutputPayload;
  'memory.changed': MemoryChangedPayload;
  'merge_gate.created': MergeGateCreatedPayload;
  'merge_gate.preflighted': MergeGatePreflightedPayload;
  'merge_gate.conflict': MergeGateConflictPayload;
  'merge_gate.stale': MergeGateStalePayload;
  'merge_gate.ready': MergeGateReadyPayload;
  'merge_gate.approved': MergeGateApprovedPayload;
  'merge_gate.merging': MergeGateMergingPayload;
  'merge_gate.merged': MergeGateMergedPayload;
  'merge_gate.failed': MergeGateFailedPayload;
  'merge_gate.cancelled': MergeGateCancelledPayload;
  'merge_gate.rejected': MergeGateRejectedPayload;
  'merge_gate.recovered': MergeGateRecoveredPayload;
}

export type EventType = keyof EventPayloadMap;

export interface EventEnvelopeBase {
  id: string;
  seq: number;
  version: number;
  ts: Timestamp;
  source: EventSource;
  source_event_id: string | null;
  repo_id: RepoId | null;
  worktree_id: WorktreeId | null;
  lane_key: string | null;
  conversation_id: ConversationId | null;
  run_id: RunId | null;
  session_id: string | null;
  correlation_id: string | null;
  causation_id: string | null;
  dedup: DedupKind;
}

export type EventEnvelopeOf<K extends EventType> = EventEnvelopeBase & {
  type: K;
  payload: EventPayloadMap[K];
};

export type EventEnvelope = { [K in EventType]: EventEnvelopeOf<K> }[EventType];

// ---------------------------------------------------------------------------
// RPC result shapes not covered by domain entities
// ---------------------------------------------------------------------------

export interface OpenRepoResult {
  repo_id: RepoId;
  repository: RepositoryInfo;
  latest_seq: number;
}

export interface ScanReport {
  trigger: ScanTrigger;
  changed_count: number;
  events: EventEnvelope[];
  latest_seq: number;
}

export interface Snapshot {
  refs: RefEntry[];
  worktrees: WorktreeInfo[];
  lanes: Lane[];
  page: GraphPage;
}

export interface RemoveWorktreeResult {
  removed: boolean;
}

export interface ClearLaneDisplayResult {
  cleared: boolean;
}
