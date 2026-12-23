// Typed wrappers over PlatformBridge.rpc for the engine's JSON-RPC methods.

import { RpcError } from '../bridge/types';
import type { PlatformBridge } from '../bridge/types';
import type {
  AttachResult,
  ClearLaneDisplayResult,
  Conversation,
  DiffScope,
  FileDiff,
  GraphPage,
  Lane,
  LaneDisplayConfig,
  MemoryApplyResult,
  MemoryChanges,
  MergeGate,
  MergeStrategy,
  OpenRepoResult,
  ProfileSummary,
  RemoveWorktreeResult,
  Run,
  ScanReport,
  SessionRecord,
  Snapshot,
  WorktreeBranch,
  WorktreeInfo,
} from './types';

export interface GraphPageParams {
  tip?: string;
  before_oid?: string;
  limit?: number;
}

export interface LaneDisplayInput {
  key: string;
  title?: string | null;
  color?: string | null;
  order?: number | null;
  hidden?: boolean;
}

export interface CreateWorktreeInput {
  path: string;
  branch: WorktreeBranch;
  start_ref?: string;
}

export interface RemoveWorktreeInput {
  path?: string;
  worktree_id?: string;
  force?: boolean;
}

export interface CreateConversationInput {
  worktree_id?: string;
  profile?: string;
}

export async function openRepo(bridge: PlatformBridge, path: string): Promise<OpenRepoResult> {
  return bridge.rpc<OpenRepoResult>('repo.open', { path });
}

export async function graphPage(
  bridge: PlatformBridge,
  params: GraphPageParams = {},
): Promise<GraphPage> {
  return bridge.rpc<GraphPage>('graph.page', {
    tip: params.tip,
    before_oid: params.before_oid,
    limit: params.limit ?? 200,
  });
}

export async function fetchSnapshot(bridge: PlatformBridge): Promise<Snapshot> {
  const [refs, worktrees, lanes, page] = await Promise.all([
    bridge.rpc<Snapshot['refs']>('refs.list', {}),
    bridge.rpc<WorktreeInfo[]>('worktree.list', {}),
    bridge.rpc<Lane[]>('lanes.list', {}),
    graphPage(bridge, { before_oid: undefined, tip: undefined, limit: 200 }),
  ]);
  return { refs, worktrees, lanes, page };
}

export async function lanesList(bridge: PlatformBridge): Promise<Lane[]> {
  return bridge.rpc<Lane[]>('lanes.list', {});
}

export async function setLaneDisplay(
  bridge: PlatformBridge,
  input: LaneDisplayInput,
): Promise<LaneDisplayConfig> {
  const params: Record<string, unknown> = { key: input.key };
  if (input.title !== undefined) params.title = input.title;
  if (input.color !== undefined) params.color = input.color;
  if (input.order !== undefined) params.order = input.order;
  if (input.hidden !== undefined) params.hidden = input.hidden;
  return bridge.rpc<LaneDisplayConfig>('lane.display_set', params);
}

export async function clearLaneDisplay(
  bridge: PlatformBridge,
  key: string,
): Promise<ClearLaneDisplayResult> {
  return bridge.rpc<ClearLaneDisplayResult>('lane.display_clear', { key });
}

export async function profilesList(bridge: PlatformBridge): Promise<ProfileSummary[]> {
  return bridge.rpc<ProfileSummary[]>('profiles.list', {});
}

export async function createWorktree(
  bridge: PlatformBridge,
  input: CreateWorktreeInput,
): Promise<WorktreeInfo> {
  const params: Record<string, unknown> = { path: input.path, branch: input.branch };
  if (input.start_ref !== undefined) params.start_ref = input.start_ref;
  return bridge.rpc<WorktreeInfo>('worktree.create', params);
}

function normalizePath(path: string): string {
  return path.replace(/\\/g, '/').replace(/\/+$/, '');
}

export async function removeWorktree(
  bridge: PlatformBridge,
  input: RemoveWorktreeInput,
): Promise<RemoveWorktreeResult> {
  let worktreeId = input.worktree_id;
  if (!worktreeId) {
    if (!input.path) {
      throw new RpcError('INVALID_PARAMS', 'removeWorktree requires path or worktree_id');
    }
    const worktrees = await bridge.rpc<WorktreeInfo[]>('worktree.list', {});
    const wanted = normalizePath(input.path);
    const match = worktrees.find((wt) => normalizePath(wt.path) === wanted);
    if (!match) {
      throw new RpcError('INVALID_PARAMS', `unknown worktree path: ${input.path}`);
    }
    worktreeId = match.id;
  }
  return bridge.rpc<RemoveWorktreeResult>('worktree.remove', {
    worktree_id: worktreeId,
    force: input.force ?? false,
  });
}

export async function listConversations(bridge: PlatformBridge): Promise<Conversation[]> {
  return bridge.rpc<Conversation[]>('conversation.list', {});
}

export async function createConversation(
  bridge: PlatformBridge,
  input: CreateConversationInput = {},
): Promise<Conversation> {
  const params: Record<string, unknown> = {};
  if (input.worktree_id !== undefined) params.worktree_id = input.worktree_id;
  if (input.profile !== undefined) params.profile = input.profile;
  return bridge.rpc<Conversation>('conversation.create', params);
}

export async function startRun(bridge: PlatformBridge, conversation_id: string): Promise<Run> {
  return bridge.rpc<Run>('run.start', { conversation_id });
}

export async function stopRun(bridge: PlatformBridge, run_id: string): Promise<Run> {
  return bridge.rpc<Run>('run.stop', { run_id });
}

export async function attachRun(bridge: PlatformBridge, run_id: string): Promise<AttachResult> {
  return bridge.rpc<AttachResult>('run.attach', { run_id });
}

export async function listRuns(
  bridge: PlatformBridge,
  conversation_id?: string,
): Promise<Run[]> {
  return bridge.rpc<Run[]>(
    'run.list',
    conversation_id === undefined ? {} : { conversation_id },
  );
}

export async function listSessions(
  bridge: PlatformBridge,
  conversation_id?: string,
): Promise<SessionRecord[]> {
  return bridge.rpc<SessionRecord[]>(
    'session.list',
    conversation_id === undefined ? {} : { conversation_id },
  );
}

export async function listMemoryChanges(
  bridge: PlatformBridge,
  conversation_id: string,
): Promise<MemoryChanges> {
  return bridge.rpc<MemoryChanges>('memory.list_changes', { conversation_id });
}

export async function applyMemoryChanges(
  bridge: PlatformBridge,
  conversation_id: string,
  paths: string[],
  apply: boolean,
): Promise<MemoryApplyResult> {
  return bridge.rpc<MemoryApplyResult>('memory.apply_to_user', {
    conversation_id,
    paths,
    apply,
  });
}

export async function archiveConversation(
  bridge: PlatformBridge,
  conversation_id: string,
): Promise<Conversation> {
  return bridge.rpc<Conversation>('conversation.archive', { conversation_id });
}

export async function scanRepo(bridge: PlatformBridge): Promise<ScanReport> {
  return bridge.rpc<ScanReport>('repo.scan', {});
}

export interface DiffBranchInput {
  branch: string;
  base?: string;
}

export interface DiffCommitInput {
  oid: string;
}

export interface DiffWorktreeInput {
  worktree_id: string;
  scope: DiffScope;
}

export async function diffBranch(
  bridge: PlatformBridge,
  input: DiffBranchInput,
): Promise<FileDiff[]> {
  const params: Record<string, unknown> = { branch: input.branch };
  if (input.base !== undefined) {
    params.base = input.base;
  }
  return bridge.rpc<FileDiff[]>('diff.branch', params);
}

export async function diffCommit(
  bridge: PlatformBridge,
  input: DiffCommitInput,
): Promise<FileDiff[]> {
  return bridge.rpc<FileDiff[]>('diff.commit', { oid: input.oid });
}

export async function diffWorktree(
  bridge: PlatformBridge,
  input: DiffWorktreeInput,
): Promise<FileDiff[]> {
  return bridge.rpc<FileDiff[]>('diff.worktree', {
    worktree_id: input.worktree_id,
    scope: input.scope,
  });
}

export interface MergePreflightNewInput {
  source_ref: string;
  target_ref: string;
  strategy: MergeStrategy;
}

export async function mergeList(bridge: PlatformBridge): Promise<MergeGate[]> {
  return bridge.rpc<MergeGate[]>('merge.list', {});
}

export async function mergeGet(
  bridge: PlatformBridge,
  gate_id: string,
): Promise<MergeGate | null> {
  return bridge.rpc<MergeGate | null>('merge.get', { gate_id });
}

export async function mergePreflightNew(
  bridge: PlatformBridge,
  input: MergePreflightNewInput,
): Promise<MergeGate> {
  return bridge.rpc<MergeGate>('merge.preflight', {
    source_ref: input.source_ref,
    target_ref: input.target_ref,
    strategy: input.strategy,
  });
}

export async function mergePreflight(
  bridge: PlatformBridge,
  gate_id: string,
): Promise<MergeGate> {
  return bridge.rpc<MergeGate>('merge.preflight', { gate_id });
}

export async function mergeApprove(
  bridge: PlatformBridge,
  gate_id: string,
  approved_by = 'human',
): Promise<MergeGate> {
  return bridge.rpc<MergeGate>('merge.approve', { gate_id, approved_by });
}

export async function mergeExecute(
  bridge: PlatformBridge,
  gate_id: string,
): Promise<MergeGate> {
  return bridge.rpc<MergeGate>('merge.execute', { gate_id });
}

export async function mergeCancel(
  bridge: PlatformBridge,
  gate_id: string,
): Promise<MergeGate> {
  return bridge.rpc<MergeGate>('merge.cancel', { gate_id });
}

export async function mergeReject(
  bridge: PlatformBridge,
  gate_id: string,
  reason?: string,
): Promise<MergeGate> {
  const params: Record<string, unknown> = { gate_id };
  if (reason !== undefined) {
    params.reason = reason;
  }
  return bridge.rpc<MergeGate>('merge.reject', params);
}
