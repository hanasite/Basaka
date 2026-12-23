import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  cancelMergeRefreshTimer,
  resetMergeStore,
  useMergeStore,
} from './mergeStore';
import { RpcError } from '../bridge/types';
import type { PlatformBridge } from '../bridge/types';
import type {
  EventEnvelopeBase,
  EventEnvelopeOf,
  EventPayloadMap,
  EventType,
  FileDiff,
  MergeGate,
  MergeGateState,
  MergeStrategy,
} from '../engine/types';

function gate(overrides: Partial<MergeGate> = {}): MergeGate {
  return {
    id: 'g1',
    repo_id: 'r1',
    source_ref: 'refs/heads/feat/x',
    source_oid: 's1',
    target_ref: 'refs/heads/main',
    target_oid: 't1',
    merge_base: 'b1',
    strategy: 'merge_commit',
    snapshot: null,
    state: 'draft',
    created_at: '2026-12-24T00:00:00.000Z',
    updated_at: '2026-12-24T00:00:00.000Z',
    approved_by: null,
    result_oid: null,
    failure: null,
    ...overrides,
  };
}

const diffFiles: FileDiff[] = [
  {
    path: 'src/a.txt',
    binary: false,
    hunks: [
      {
        header: '@@ -1,1 +1,2 @@',
        old_start: 1,
        old_lines: 1,
        new_start: 1,
        new_lines: 2,
        lines: [
          { kind: 'ctx', old_no: 1, new_no: 1, text: 'same' },
          { kind: 'add', old_no: null, new_no: 2, text: 'added' },
        ],
      },
    ],
  },
  {
    path: 'img.png',
    binary: true,
    hunks: [],
  },
];

type RpcHandler = (params?: Record<string, unknown>) => unknown;

class FakeBridge {
  readonly kind = 'web' as const;
  private responses: Record<string, RpcHandler>;

  rpc = vi.fn(async (method: string, params?: Record<string, unknown>) => {
    const handler = this.responses[method];
    if (!handler) {
      throw new Error(`unexpected rpc: ${method}`);
    }
    return handler(params);
  });
  connect = vi.fn();
  disconnect = vi.fn();
  subscribeEvents = vi.fn();
  followRun = vi.fn();
  unfollowRun = vi.fn();
  sendInput = vi.fn();
  resize = vi.fn();
  pickRepoDirectory = vi.fn(async () => null);

  constructor(overrides: Record<string, RpcHandler> = {}) {
    this.responses = {
      'merge.list': () => [gate()],
      'merge.get': (params) => gate({ id: String(params?.gate_id ?? 'g1'), state: 'ready' }),
      'merge.preflight': (params) => {
        if (params?.gate_id !== undefined) {
          return gate({ id: String(params.gate_id), state: 'ready' });
        }
        return gate({
          id: 'g-new',
          state: 'ready',
          source_ref: String(params?.source_ref ?? 'refs/heads/feat/x'),
          target_ref: String(params?.target_ref ?? 'refs/heads/main'),
          strategy: String(params?.strategy ?? 'merge_commit') as MergeStrategy,
        });
      },
      'merge.approve': (params) =>
        gate({
          id: String(params?.gate_id ?? 'g1'),
          state: 'approved',
          approved_by: String(params?.approved_by ?? 'human'),
        }),
      'merge.execute': (params) =>
        gate({
          id: String(params?.gate_id ?? 'g1'),
          state: 'merged',
          result_oid: 'res1',
        }),
      'merge.cancel': (params) =>
        gate({ id: String(params?.gate_id ?? 'g1'), state: 'cancelled' }),
      'merge.reject': (params) =>
        gate({ id: String(params?.gate_id ?? 'g1'), state: 'rejected' }),
      'diff.branch': () => diffFiles,
      'diff.commit': () => diffFiles,
      'diff.worktree': () => diffFiles,
      ...overrides,
    };
  }

  rpcCalls(method: string): Array<Record<string, unknown> | undefined> {
    return this.rpc.mock.calls
      .filter((call) => call[0] === method)
      .map((call) => call[1]);
  }
}

let bridge: FakeBridge;

function setup(overrides: Record<string, RpcHandler> = {}): FakeBridge {
  bridge = new FakeBridge(overrides);
  useMergeStore.getState().attachBridge(bridge as unknown as PlatformBridge);
  return bridge;
}

function event<K extends EventType>(
  seq: number,
  type: K,
  payload: EventPayloadMap[K],
  extra: Partial<EventEnvelopeBase> = {},
): EventEnvelopeOf<K> {
  const base: EventEnvelopeBase = {
    id: `evt-${seq}`,
    seq,
    version: 1,
    ts: `2026-12-24T00:00:${String(seq).padStart(2, '0')}.000Z`,
    source: 'engine',
    source_event_id: null,
    repo_id: 'r1',
    worktree_id: null,
    lane_key: null,
    conversation_id: null,
    run_id: null,
    session_id: null,
    correlation_id: null,
    causation_id: null,
    dedup: 'none',
  };
  return { ...base, ...extra, type, payload };
}

async function flushAsync(): Promise<void> {
  for (let i = 0; i < 20; i += 1) {
    await Promise.resolve();
  }
}

function gateState(id: string): MergeGateState | undefined {
  return useMergeStore.getState().gates.find((item) => item.id === id)?.state;
}

beforeEach(() => {
  cancelMergeRefreshTimer();
  resetMergeStore();
});

afterEach(() => {
  cancelMergeRefreshTimer();
  vi.useRealTimers();
  resetMergeStore();
});

describe('mergeStore RPC actions', () => {
  it('preflightNew calls merge.preflight with exact params and stores the gate', async () => {
    setup({
      'merge.preflight': () =>
        gate({
          id: 'g2',
          state: 'ready',
          source_ref: 'refs/heads/feat/x',
          target_ref: 'refs/heads/main',
          strategy: 'fast_forward',
        }),
    });

    const result = await useMergeStore
      .getState()
      .preflightNew('refs/heads/feat/x', 'refs/heads/main', 'fast_forward');

    expect(bridge.rpcCalls('merge.preflight')).toEqual([
      {
        source_ref: 'refs/heads/feat/x',
        target_ref: 'refs/heads/main',
        strategy: 'fast_forward',
      },
    ]);
    expect(result?.id).toBe('g2');
    const state = useMergeStore.getState();
    expect(state.activeGateId).toBe('g2');
    expect(state.gates).toHaveLength(1);
    expect(state.gates[0]).toMatchObject({
      id: 'g2',
      state: 'ready',
      strategy: 'fast_forward',
    });
    expect(state.busy).toBe(false);
    expect(state.error).toBeNull();
  });

  it('loadGates replaces gates from merge.list', async () => {
    setup({ 'merge.list': () => [gate({ id: 'g1' }), gate({ id: 'g2', state: 'ready' })] });

    await useMergeStore.getState().loadGates();

    expect(useMergeStore.getState().gates.map((item) => item.id)).toEqual(['g1', 'g2']);
    expect(bridge.rpcCalls('merge.list')).toHaveLength(1);
  });

  it('approve and execute update gate state and call the right RPCs', async () => {
    setup();
    useMergeStore.setState({ gates: [gate({ id: 'g1', state: 'ready' })] });

    const approved = await useMergeStore.getState().approve('g1');
    expect(bridge.rpcCalls('merge.approve')).toEqual([
      { gate_id: 'g1', approved_by: 'human' },
    ]);
    expect(approved?.state).toBe('approved');
    expect(gateState('g1')).toBe('approved');
    expect(useMergeStore.getState().activeGateId).toBe('g1');

    const merged = await useMergeStore.getState().execute('g1');
    expect(bridge.rpcCalls('merge.execute')).toEqual([{ gate_id: 'g1' }]);
    expect(merged?.state).toBe('merged');
    const stored = useMergeStore.getState().gates.find((item) => item.id === 'g1');
    expect(stored?.state).toBe('merged');
    expect(stored?.result_oid).toBe('res1');
  });

  it('sets error from gate.failure when an action returns a failed gate', async () => {
    setup({
      'merge.execute': (params) =>
        gate({
          id: String(params?.gate_id),
          state: 'failed',
          failure: { error_code: 'WORKTREE_DIRTY', message: 'target worktree is dirty' },
        }),
    });
    useMergeStore.setState({ gates: [gate({ id: 'g1', state: 'approved' })] });

    const result = await useMergeStore.getState().execute('g1');

    expect(result?.state).toBe('failed');
    const state = useMergeStore.getState();
    expect(state.gates[0].failure).toEqual({
      error_code: 'WORKTREE_DIRTY',
      message: 'target worktree is dirty',
    });
    expect(state.error).toContain('WORKTREE_DIRTY');
    expect(state.error).toContain('target worktree is dirty');
    expect(state.busy).toBe(false);
  });

  it('cancel, reject and repreflight call the right RPCs', async () => {
    setup();
    useMergeStore.setState({
      gates: [
        gate({ id: 'g1', state: 'ready' }),
        gate({ id: 'g2', state: 'conflict' }),
        gate({ id: 'g3', state: 'stale' }),
      ],
    });

    await useMergeStore.getState().cancel('g1');
    expect(bridge.rpcCalls('merge.cancel')).toEqual([{ gate_id: 'g1' }]);
    expect(gateState('g1')).toBe('cancelled');

    await useMergeStore.getState().reject('g2', 'not worth it');
    expect(bridge.rpcCalls('merge.reject')).toEqual([
      { gate_id: 'g2', reason: 'not worth it' },
    ]);
    expect(gateState('g2')).toBe('rejected');

    await useMergeStore.getState().reject('g3');
    expect(bridge.rpcCalls('merge.reject')[1]).toEqual({ gate_id: 'g3' });
    expect(gateState('g3')).toBe('rejected');

    await useMergeStore.getState().repreflight('g1');
    expect(bridge.rpcCalls('merge.preflight')).toEqual([{ gate_id: 'g1' }]);
    expect(gateState('g1')).toBe('ready');
  });

  it('captures RPC errors without throwing out of actions', async () => {
    setup({
      'merge.approve': () => {
        throw new RpcError('CONFLICT_STATE_CHANGED', 'gate state changed');
      },
    });
    useMergeStore.setState({ gates: [gate({ id: 'g1', state: 'ready' })] });

    const result = await useMergeStore.getState().approve('g1');

    expect(result).toBeNull();
    const state = useMergeStore.getState();
    expect(state.error).toContain('CONFLICT_STATE_CHANGED');
    expect(state.error).toContain('gate state changed');
    expect(state.busy).toBe(false);
    expect(gateState('g1')).toBe('ready');
  });

  it('clearError clears the error', async () => {
    setup({
      'merge.approve': () => {
        throw new Error('boom');
      },
    });
    useMergeStore.setState({ gates: [gate({ id: 'g1', state: 'ready' })] });
    await useMergeStore.getState().approve('g1');
    expect(useMergeStore.getState().error).toBe('boom');

    useMergeStore.getState().clearError();
    expect(useMergeStore.getState().error).toBeNull();
  });
});

describe('mergeStore events', () => {
  it('folds every merge_gate event type and creates placeholders', () => {
    setup();
    const store = useMergeStore.getState();

    store.applyEvents([
      event(1, 'merge_gate.created', {
        gate_id: 'g7',
        source_ref: 'refs/heads/feat/y',
        target_ref: 'refs/heads/main',
        strategy: 'squash',
      }),
    ]);
    let g7 = useMergeStore.getState().gates.find((item) => item.id === 'g7');
    expect(g7).toMatchObject({
      id: 'g7',
      repo_id: 'r1',
      source_ref: 'refs/heads/feat/y',
      target_ref: 'refs/heads/main',
      strategy: 'squash',
      state: 'draft',
    });

    store.applyEvents([
      event(2, 'merge_gate.preflighted', {
        gate_id: 'g7',
        clean: true,
        conflicts: [],
        snapshot_digest: 'digest',
      }),
    ]);
    expect(gateState('g7')).toBe('draft');

    store.applyEvents([
      event(3, 'merge_gate.conflict', {
        gate_id: 'g7',
        files: [{ path: 'shared.txt', kind: 'both_modified' }],
      }),
    ]);
    expect(gateState('g7')).toBe('conflict');

    store.applyEvents([
      event(4, 'merge_gate.stale', { gate_id: 'g7', reasons: ['target moved'] }),
    ]);
    expect(gateState('g7')).toBe('stale');

    store.applyEvents([event(5, 'merge_gate.ready', { gate_id: 'g7' })]);
    expect(gateState('g7')).toBe('ready');

    store.applyEvents([
      event(6, 'merge_gate.approved', { gate_id: 'g7', approved_by: 'human' }),
    ]);
    g7 = useMergeStore.getState().gates.find((item) => item.id === 'g7');
    expect(g7?.state).toBe('approved');
    expect(g7?.approved_by).toBe('human');

    store.applyEvents([
      event(7, 'merge_gate.merging', {
        gate_id: 'g7',
        intent: {
          target_ref: 'refs/heads/main',
          old_oid: 't1',
          source_oid: 's1',
          strategy: 'squash',
        },
      }),
    ]);
    expect(gateState('g7')).toBe('merging');

    store.applyEvents([
      event(8, 'merge_gate.merged', {
        gate_id: 'g7',
        result_oid: 'res9',
        mode: 'cas_ref_update',
      }),
    ]);
    g7 = useMergeStore.getState().gates.find((item) => item.id === 'g7');
    expect(g7?.state).toBe('merged');
    expect(g7?.result_oid).toBe('res9');

    store.applyEvents([
      event(9, 'merge_gate.failed', {
        gate_id: 'g7',
        error_code: 'WORKTREE_DIRTY',
        message: 'target worktree is dirty',
      }),
    ]);
    g7 = useMergeStore.getState().gates.find((item) => item.id === 'g7');
    expect(g7?.state).toBe('failed');
    expect(g7?.failure).toEqual({
      error_code: 'WORKTREE_DIRTY',
      message: 'target worktree is dirty',
    });
    expect(useMergeStore.getState().error).toContain('target worktree is dirty');

    store.applyEvents([
      event(10, 'merge_gate.recovered', {
        gate_id: 'g7',
        found_state: 'merging',
        resolved_to: 'ready',
      }),
    ]);
    expect(gateState('g7')).toBe('ready');

    store.applyEvents([event(11, 'merge_gate.cancelled', { gate_id: 'g7' })]);
    expect(gateState('g7')).toBe('cancelled');

    store.applyEvents([
      event(12, 'merge_gate.rejected', { gate_id: 'g7', reason: 'no' }),
    ]);
    expect(gateState('g7')).toBe('rejected');

    // Placeholder for an unseen gate.
    store.applyEvents([event(13, 'merge_gate.ready', { gate_id: 'g-unseen' })]);
    expect(gateState('g-unseen')).toBe('ready');
    expect(useMergeStore.getState().gates.filter((item) => item.id === 'g-unseen')).toHaveLength(1);
  });

  it('is idempotent for repeated events and ignores non-merge events', () => {
    setup();
    const ready = event(5, 'merge_gate.ready', { gate_id: 'g1' });

    useMergeStore.getState().applyEvents([ready]);
    const first = useMergeStore.getState().gates;
    useMergeStore.getState().applyEvents([ready]);
    useMergeStore.getState().applyEvents([ready]);
    expect(useMergeStore.getState().gates).toHaveLength(1);
    expect(useMergeStore.getState().gates[0]).toEqual(first[0]);

    useMergeStore.getState().applyEvents([
      event(6, 'commit.created', {
        oid: 'c1',
        parents: [],
        author_ts: 1,
        committer_ts: 1,
        subject: 'x',
        refs: [],
      }),
    ]);
    expect(useMergeStore.getState().gates).toHaveLength(1);
    expect(bridge.rpcCalls('merge.get')).toHaveLength(0);
  });

  it('refreshes the full gate record via debounced mergeGet', async () => {
    const fullGate = gate({
      id: 'g1',
      state: 'ready',
      snapshot: {
        captured_at: '2026-12-24T00:00:00.000Z',
        source: { ref: 'refs/heads/feat/x', oid: 's1' },
        target: {
          ref: 'refs/heads/main',
          oid: 't1',
          index: { staged_count: 0, conflicted_count: 0 },
          working: { unstaged_count: 0, untracked_count: 0, dirty: false },
        },
        merge_base: 'b1',
        merge_tree: { tree_oid: 'tree1', clean: true, conflicts: [] },
        config: { merge_ff: null, autocrlf: 'false' },
        merge_strategy: 'merge_commit',
      },
    });
    setup({ 'merge.get': () => fullGate });
    vi.useFakeTimers();

    useMergeStore.getState().applyEvents([event(1, 'merge_gate.ready', { gate_id: 'g1' })]);

    expect(useMergeStore.getState().gates[0].state).toBe('ready');
    expect(useMergeStore.getState().gates[0].snapshot).toBeNull();
    expect(bridge.rpcCalls('merge.get')).toHaveLength(0);

    vi.advanceTimersByTime(149);
    await flushAsync();
    expect(bridge.rpcCalls('merge.get')).toHaveLength(0);

    vi.advanceTimersByTime(1);
    await flushAsync();
    expect(bridge.rpcCalls('merge.get')).toEqual([{ gate_id: 'g1' }]);
    expect(useMergeStore.getState().gates[0].snapshot?.merge_tree.clean).toBe(true);
  });

  it('ignores mergeGet errors for unknown gates during refresh', async () => {
    setup({
      'merge.get': () => {
        throw new RpcError('INVALID_PARAMS', 'unknown gate_id: g-ghost');
      },
    });
    vi.useFakeTimers();

    useMergeStore.getState().applyEvents([event(1, 'merge_gate.created', {
      gate_id: 'g-ghost',
      source_ref: 'refs/heads/feat/x',
      target_ref: 'refs/heads/main',
      strategy: 'merge_commit',
    })]);
    vi.advanceTimersByTime(150);
    await flushAsync();

    expect(bridge.rpcCalls('merge.get')).toEqual([{ gate_id: 'g-ghost' }]);
    expect(useMergeStore.getState().error).toBeNull();
    expect(gateState('g-ghost')).toBe('draft');
  });
});

describe('mergeStore diff actions', () => {
  it('openBranchDiff calls diff.branch and sets diff, source and selection', async () => {
    setup();

    await useMergeStore.getState().openBranchDiff('refs/heads/feat/x');

    expect(bridge.rpcCalls('diff.branch')).toEqual([{ branch: 'refs/heads/feat/x' }]);
    let state = useMergeStore.getState();
    expect(state.diff).toEqual(diffFiles);
    expect(state.diffSource).toEqual({ kind: 'branch', branch: 'refs/heads/feat/x' });
    expect(state.selectedFilePath).toBe('src/a.txt');
    expect(state.readFiles).toEqual({});

    await useMergeStore.getState().openBranchDiff('refs/heads/feat/x', 'refs/heads/main');
    expect(bridge.rpcCalls('diff.branch')[1]).toEqual({
      branch: 'refs/heads/feat/x',
      base: 'refs/heads/main',
    });
    state = useMergeStore.getState();
    expect(state.diffSource).toEqual({
      kind: 'branch',
      branch: 'refs/heads/feat/x',
      base: 'refs/heads/main',
    });
  });

  it('openCommitDiff and openWorktreeDiff call the right RPCs', async () => {
    setup();

    await useMergeStore.getState().openCommitDiff('abcdef1234');
    expect(bridge.rpcCalls('diff.commit')).toEqual([{ oid: 'abcdef1234' }]);
    expect(useMergeStore.getState().diffSource).toEqual({
      kind: 'commit',
      oid: 'abcdef1234',
    });
    expect(useMergeStore.getState().diff).toEqual(diffFiles);

    await useMergeStore.getState().openWorktreeDiff('w1', 'all');
    expect(bridge.rpcCalls('diff.worktree')).toEqual([
      { worktree_id: 'w1', scope: 'all' },
    ]);
    expect(useMergeStore.getState().diffSource).toEqual({
      kind: 'worktree',
      worktree_id: 'w1',
      scope: 'all',
    });
  });

  it('sets error on diff RPC failure and keeps prior diff', async () => {
    setup();
    await useMergeStore.getState().openCommitDiff('aaa');
    bridge.rpc.mockImplementation(async (method: string) => {
      if (method === 'diff.branch') {
        throw new RpcError('GIT_FAILED', 'bad revision');
      }
      throw new Error(`unexpected ${method}`);
    });

    await useMergeStore.getState().openBranchDiff('refs/heads/missing');

    const state = useMergeStore.getState();
    expect(state.error).toContain('bad revision');
    expect(state.diff).toEqual(diffFiles);
    expect(state.diffSource).toEqual({ kind: 'commit', oid: 'aaa' });
    expect(state.busy).toBe(false);
  });

  it('selectFile, markFileRead and reset manage review state', async () => {
    setup();
    await useMergeStore.getState().openCommitDiff('aaa');

    useMergeStore.getState().selectFile('img.png');
    expect(useMergeStore.getState().selectedFilePath).toBe('img.png');

    useMergeStore.getState().markFileRead('src/a.txt');
    expect(useMergeStore.getState().readFiles).toEqual({ 'src/a.txt': true });

    useMergeStore.setState({ error: 'boom', activeGateId: 'g1', gates: [gate()] });
    useMergeStore.getState().reset();

    const state = useMergeStore.getState();
    expect(state.gates).toEqual([]);
    expect(state.activeGateId).toBeNull();
    expect(state.diff).toEqual([]);
    expect(state.diffSource).toBeNull();
    expect(state.selectedFilePath).toBeNull();
    expect(state.readFiles).toEqual({});
    expect(state.busy).toBe(false);
    expect(state.error).toBeNull();
    expect(state.bridge).toBeNull();
  });
});
