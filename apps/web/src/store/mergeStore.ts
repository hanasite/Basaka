import { create } from 'zustand';
import { RpcError } from '../bridge/types';
import type { PlatformBridge } from '../bridge/types';
import type {
  DiffScope,
  EventEnvelope,
  FileDiff,
  MergeGate,
  MergeGateState,
  MergeStrategy,
} from '../engine/types';
import {
  diffBranch as rpcDiffBranch,
  diffCommit as rpcDiffCommit,
  diffWorktree as rpcDiffWorktree,
  mergeApprove as rpcMergeApprove,
  mergeCancel as rpcMergeCancel,
  mergeExecute as rpcMergeExecute,
  mergeGet as rpcMergeGet,
  mergeList as rpcMergeList,
  mergePreflight as rpcMergePreflight,
  mergePreflightNew as rpcMergePreflightNew,
  mergeReject as rpcMergeReject,
} from '../engine/rpc';

const MERGE_REFRESH_DEBOUNCE_MS = 150;

export type DiffSource =
  | { kind: 'branch'; branch: string; base?: string }
  | { kind: 'commit'; oid: string }
  | { kind: 'worktree'; worktree_id: string; scope: DiffScope };

export interface MergeState {
  bridge: PlatformBridge | null;
  gates: MergeGate[];
  activeGateId: string | null;
  diff: FileDiff[];
  diffSource: DiffSource | null;
  selectedFilePath: string | null;
  readFiles: Record<string, true>;
  busy: boolean;
  error: string | null;

  attachBridge(bridge: PlatformBridge | null): void;
  loadGates(): Promise<void>;
  preflightNew(
    sourceRef: string,
    targetRef: string,
    strategy: MergeStrategy,
  ): Promise<MergeGate | null>;
  repreflight(gateId: string): Promise<MergeGate | null>;
  approve(gateId: string): Promise<MergeGate | null>;
  execute(gateId: string): Promise<MergeGate | null>;
  cancel(gateId: string): Promise<MergeGate | null>;
  reject(gateId: string, reason?: string): Promise<MergeGate | null>;
  applyEvents(batch: EventEnvelope[]): void;
  openBranchDiff(branch: string, base?: string): Promise<void>;
  openCommitDiff(oid: string): Promise<void>;
  openWorktreeDiff(worktreeId: string, scope: DiffScope): Promise<void>;
  selectFile(path: string | null): void;
  markFileRead(path: string): void;
  clearError(): void;
  reset(): void;
}

const initialMergeData = {
  gates: [] as MergeGate[],
  activeGateId: null as string | null,
  diff: [] as FileDiff[],
  diffSource: null as DiffSource | null,
  selectedFilePath: null as string | null,
  readFiles: {} as Record<string, true>,
  busy: false,
  error: null as string | null,
};

function errorText(error: unknown): string {
  if (error instanceof RpcError) {
    return `${error.code}: ${error.message}`;
  }
  if (error instanceof Error) {
    return error.message;
  }
  return String(error);
}

function failureError(gate: MergeGate): string | null {
  if (gate.state === 'failed' && gate.failure) {
    return `${gate.failure.error_code}: ${gate.failure.message}`;
  }
  return null;
}

function upsertGate(gates: MergeGate[], gate: MergeGate): MergeGate[] {
  const index = gates.findIndex((item) => item.id === gate.id);
  if (index === -1) {
    return [...gates, gate];
  }
  const next = gates.slice();
  next[index] = gate;
  return next;
}

function placeholderGate(gateId: string, event: EventEnvelope): MergeGate {
  let sourceRef = '';
  let targetRef = '';
  let strategy: MergeStrategy = 'merge_commit';
  let sourceOid: string | null = null;
  let targetOid: string | null = null;
  if (event.type === 'merge_gate.created') {
    sourceRef = event.payload.source_ref;
    targetRef = event.payload.target_ref;
    strategy = event.payload.strategy;
  } else if (event.type === 'merge_gate.merging') {
    const intent = event.payload.intent;
    targetRef = intent.target_ref;
    strategy = intent.strategy;
    sourceOid = intent.source_oid ?? null;
    targetOid = intent.old_oid;
  }
  return {
    id: gateId,
    repo_id: event.repo_id ?? '',
    source_ref: sourceRef,
    source_oid: sourceOid,
    target_ref: targetRef,
    target_oid: targetOid,
    merge_base: null,
    strategy,
    snapshot: null,
    state: 'draft',
    created_at: event.ts,
    updated_at: event.ts,
    approved_by: null,
    result_oid: null,
    failure: null,
  };
}

function updateGate(
  gates: MergeGate[],
  event: EventEnvelope,
  gateId: string,
  patch: (gate: MergeGate) => Partial<MergeGate>,
): MergeGate[] {
  const index = gates.findIndex((item) => item.id === gateId);
  if (index === -1) {
    const placeholder = placeholderGate(gateId, event);
    const next = { ...placeholder, ...patch(placeholder), updated_at: event.ts };
    return [...gates, next];
  }
  const current = gates[index];
  const next = { ...current, ...patch(current), updated_at: event.ts };
  const copy = gates.slice();
  copy[index] = next;
  return copy;
}

export function applyMergeEvent(gates: MergeGate[], event: EventEnvelope): MergeGate[] {
  switch (event.type) {
    case 'merge_gate.created': {
      const payload = event.payload;
      return updateGate(gates, event, payload.gate_id, (gate) => ({
        repo_id: event.repo_id ?? gate.repo_id,
        source_ref: payload.source_ref,
        target_ref: payload.target_ref,
        strategy: payload.strategy,
        state: 'draft' as MergeGateState,
      }));
    }
    case 'merge_gate.preflighted':
      // The engine follows preflighted with conflict/ready/stale; leave state.
      return updateGate(gates, event, event.payload.gate_id, () => ({}));
    case 'merge_gate.conflict':
      return updateGate(gates, event, event.payload.gate_id, () => ({
        state: 'conflict' as MergeGateState,
      }));
    case 'merge_gate.stale':
      return updateGate(gates, event, event.payload.gate_id, () => ({
        state: 'stale' as MergeGateState,
      }));
    case 'merge_gate.ready':
      return updateGate(gates, event, event.payload.gate_id, () => ({
        state: 'ready' as MergeGateState,
      }));
    case 'merge_gate.approved': {
      const payload = event.payload;
      return updateGate(gates, event, payload.gate_id, () => ({
        state: 'approved' as MergeGateState,
        approved_by: payload.approved_by,
      }));
    }
    case 'merge_gate.merging': {
      const payload = event.payload;
      const intent = payload.intent;
      return updateGate(gates, event, payload.gate_id, (gate) => ({
        state: 'merging' as MergeGateState,
        target_ref: intent.target_ref,
        target_oid: intent.old_oid,
        source_oid: intent.source_oid ?? gate.source_oid,
        strategy: intent.strategy,
      }));
    }
    case 'merge_gate.merged': {
      const payload = event.payload;
      return updateGate(gates, event, payload.gate_id, () => ({
        state: 'merged' as MergeGateState,
        result_oid: payload.result_oid,
      }));
    }
    case 'merge_gate.failed': {
      const payload = event.payload;
      return updateGate(gates, event, payload.gate_id, () => ({
        state: 'failed' as MergeGateState,
        failure: { error_code: payload.error_code, message: payload.message },
      }));
    }
    case 'merge_gate.cancelled':
      return updateGate(gates, event, event.payload.gate_id, () => ({
        state: 'cancelled' as MergeGateState,
      }));
    case 'merge_gate.rejected':
      return updateGate(gates, event, event.payload.gate_id, () => ({
        state: 'rejected' as MergeGateState,
      }));
    case 'merge_gate.recovered':
      return updateGate(gates, event, event.payload.gate_id, () => ({
        state: event.payload.resolved_to,
      }));
    default:
      return gates;
  }
}

const pendingRefreshes = new Map<string, ReturnType<typeof setTimeout>>();

export function cancelMergeRefreshTimer(): void {
  for (const timer of pendingRefreshes.values()) {
    clearTimeout(timer);
  }
  pendingRefreshes.clear();
}

function scheduleMergeRefresh(getState: () => MergeState, gateId: string): void {
  const existing = pendingRefreshes.get(gateId);
  if (existing !== undefined) {
    clearTimeout(existing);
  }
  const timer = setTimeout(() => {
    pendingRefreshes.delete(gateId);
    void refreshGateFromEngine(getState, gateId);
  }, MERGE_REFRESH_DEBOUNCE_MS);
  pendingRefreshes.set(gateId, timer);
}

async function refreshGateFromEngine(
  getState: () => MergeState,
  gateId: string,
): Promise<void> {
  const bridge = getState().bridge;
  if (!bridge) {
    return;
  }
  try {
    const gate = await rpcMergeGet(bridge, gateId);
    if (!gate || getState().bridge !== bridge) {
      return;
    }
    const current = getState();
    const failure = failureError(gate);
    useMergeStore.setState({
      gates: upsertGate(current.gates, gate),
      ...(failure ? { error: failure } : {}),
    });
  } catch {
    // Unknown gate / transient refresh errors are ignored by design.
  }
}

type SetPartial = (partial: Partial<MergeState>) => void;

async function runGateAction(
  get: () => MergeState,
  set: SetPartial,
  gateId: string,
  action: (bridge: PlatformBridge) => Promise<MergeGate>,
): Promise<MergeGate | null> {
  const bridge = get().bridge;
  if (!bridge) {
    set({ error: 'no bridge attached' });
    return null;
  }
  set({ busy: true, error: null });
  try {
    const gate = await action(bridge);
    set({
      gates: upsertGate(get().gates, gate),
      activeGateId: gate.id || gateId,
      busy: false,
      error: failureError(gate),
    });
    return gate;
  } catch (error) {
    set({ busy: false, error: errorText(error) });
    return null;
  }
}

async function runDiffAction(
  get: () => MergeState,
  set: SetPartial,
  source: DiffSource,
  load: (bridge: PlatformBridge) => Promise<FileDiff[]>,
): Promise<void> {
  const bridge = get().bridge;
  if (!bridge) {
    set({ error: 'no bridge attached' });
    return;
  }
  set({ busy: true, error: null });
  try {
    const diff = await load(bridge);
    set({
      diff,
      diffSource: source,
      selectedFilePath: diff[0]?.path ?? null,
      readFiles: {},
      busy: false,
      error: null,
    });
  } catch (error) {
    set({ busy: false, error: errorText(error) });
  }
}

export const useMergeStore = create<MergeState>()((set, get) => ({
  ...initialMergeData,
  bridge: null,

  attachBridge: (bridge) => set({ bridge }),

  loadGates: async () => {
    const bridge = get().bridge;
    if (!bridge) {
      set({ error: 'no bridge attached' });
      return;
    }
    set({ busy: true, error: null });
    try {
      const gates = await rpcMergeList(bridge);
      set({ gates, busy: false, error: null });
    } catch (error) {
      set({ busy: false, error: errorText(error) });
    }
  },

  preflightNew: async (sourceRef, targetRef, strategy) =>
    runGateAction(get, set, '', (bridge) =>
      rpcMergePreflightNew(bridge, {
        source_ref: sourceRef,
        target_ref: targetRef,
        strategy,
      }),
    ),

  repreflight: async (gateId) =>
    runGateAction(get, set, gateId, (bridge) => rpcMergePreflight(bridge, gateId)),

  approve: async (gateId) =>
    runGateAction(get, set, gateId, (bridge) => rpcMergeApprove(bridge, gateId)),

  execute: async (gateId) =>
    runGateAction(get, set, gateId, (bridge) => rpcMergeExecute(bridge, gateId)),

  cancel: async (gateId) =>
    runGateAction(get, set, gateId, (bridge) => rpcMergeCancel(bridge, gateId)),

  reject: async (gateId, reason) =>
    runGateAction(get, set, gateId, (bridge) =>
      rpcMergeReject(bridge, gateId, reason),
    ),

  applyEvents: (batch) => {
    let gates = get().gates;
    const touched: string[] = [];
    const seen = new Set<string>();
    const sorted = [...batch].sort((a, b) => a.seq - b.seq);
    for (const event of sorted) {
      if (!event.type.startsWith('merge_gate.')) {
        continue;
      }
      gates = applyMergeEvent(gates, event);
      const gateId = (event as unknown as { payload: { gate_id: string } }).payload
        .gate_id;
      if (!seen.has(gateId)) {
        seen.add(gateId);
        touched.push(gateId);
      }
    }
    if (touched.length === 0) {
      return;
    }
    let error = get().error;
    for (const gateId of touched) {
      const gate = gates.find((item) => item.id === gateId);
      const failure = gate ? failureError(gate) : null;
      if (failure) {
        error = failure;
      }
    }
    set({ gates, error });
    for (const gateId of touched) {
      scheduleMergeRefresh(get, gateId);
    }
  },

  openBranchDiff: async (branch, base) =>
    runDiffAction(
      get,
      set,
      base === undefined ? { kind: 'branch', branch } : { kind: 'branch', branch, base },
      (bridge) =>
        rpcDiffBranch(bridge, base === undefined ? { branch } : { branch, base }),
    ),

  openCommitDiff: async (oid) =>
    runDiffAction(get, set, { kind: 'commit', oid }, (bridge) =>
      rpcDiffCommit(bridge, { oid }),
    ),

  openWorktreeDiff: async (worktreeId, scope) =>
    runDiffAction(
      get,
      set,
      { kind: 'worktree', worktree_id: worktreeId, scope },
      (bridge) => rpcDiffWorktree(bridge, { worktree_id: worktreeId, scope }),
    ),

  selectFile: (path) => set({ selectedFilePath: path }),

  markFileRead: (path) =>
    set((state) => ({ readFiles: { ...state.readFiles, [path]: true } })),

  clearError: () => set({ error: null }),

  reset: () => {
    cancelMergeRefreshTimer();
    set({ ...initialMergeData, bridge: null });
  },
}));

export function resetMergeStore(): void {
  cancelMergeRefreshTimer();
  useMergeStore.setState({ ...initialMergeData, bridge: null });
}
