import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { MergeGatePanel } from './MergeGatePanel';
import {
  cancelMergeRefreshTimer,
  resetMergeStore,
  useMergeStore,
} from '../store/mergeStore';
import { resetGraphStore, useGraphStore } from '../store/graphStore';
import type { PlatformBridge } from '../bridge/types';
import type {
  FileDiff,
  MergeGate,
  MergeStrategy,
  PreflightSnapshot,
  RefEntry,
} from '../engine/types';

function snapshot(clean: boolean, conflicts: string[]): PreflightSnapshot {
  return {
    captured_at: '2026-12-24T00:00:00.000Z',
    source: { ref: 'refs/heads/feat/x', oid: 's1' },
    target: {
      ref: 'refs/heads/main',
      oid: 't1',
      index: { staged_count: 0, conflicted_count: 0 },
      working: { unstaged_count: 0, untracked_count: 0, dirty: false },
    },
    merge_base: 'b1',
    merge_tree: {
      tree_oid: 'tree1',
      clean,
      conflicts: conflicts.map((path) => ({ path, kind: 'both_modified' })),
    },
    config: { merge_ff: null, autocrlf: 'false' },
    merge_strategy: 'merge_commit',
  };
}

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
    snapshot: snapshot(true, []),
    state: 'ready',
    created_at: '2026-12-24T00:00:00.000Z',
    updated_at: '2026-12-24T00:00:00.000Z',
    approved_by: null,
    result_oid: null,
    failure: null,
    ...overrides,
  };
}

const branchRefs: RefEntry[] = [
  { name: 'refs/heads/main', kind: 'branch', target_oid: 't1', peeled_oid: null },
  { name: 'refs/heads/feat/x', kind: 'branch', target_oid: 's1', peeled_oid: null },
  { name: 'refs/tags/v1', kind: 'tag', target_oid: 't1', peeled_oid: null },
];

const diffFiles: FileDiff[] = [
  {
    path: 'new.txt',
    binary: false,
    hunks: [
      {
        header: '@@ -0,0 +1,1 @@',
        old_start: 0,
        old_lines: 0,
        new_start: 1,
        new_lines: 1,
        lines: [{ kind: 'add', old_no: null, new_no: 1, text: 'hello' }],
      },
    ],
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
      'merge.list': () => [],
      'merge.get': (params) => gate({ id: String(params?.gate_id ?? 'g1') }),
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
        gate({ id: String(params?.gate_id ?? 'g1'), state: 'approved', approved_by: 'human' }),
      'merge.execute': (params) =>
        gate({ id: String(params?.gate_id ?? 'g1'), state: 'merged', result_oid: 'res1' }),
      'merge.cancel': (params) =>
        gate({ id: String(params?.gate_id ?? 'g1'), state: 'cancelled' }),
      'merge.reject': (params) =>
        gate({ id: String(params?.gate_id ?? 'g1'), state: 'rejected' }),
      'diff.branch': () => diffFiles,
      'diff.commit': () => diffFiles,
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
  useGraphStore.getState().attachBridge(bridge as unknown as PlatformBridge);
  useGraphStore.setState({ refs: branchRefs });
  return bridge;
}

function seedActiveGate(gateFixture: MergeGate): void {
  useMergeStore.setState({ gates: [gateFixture], activeGateId: gateFixture.id });
}

async function renderWithGate(gateFixture: MergeGate, overrides: Record<string, RpcHandler> = {}) {
  setup({ 'merge.list': () => [gateFixture], ...overrides });
  seedActiveGate(gateFixture);
  render(<MergeGatePanel />);
  await waitFor(() => {
    expect(useMergeStore.getState().gates).toHaveLength(1);
  });
}

beforeEach(() => {
  cancelMergeRefreshTimer();
  resetMergeStore();
  resetGraphStore();
});

afterEach(() => {
  cleanup();
  cancelMergeRefreshTimer();
  resetMergeStore();
  resetGraphStore();
  vi.restoreAllMocks();
});

describe('MergeGatePanel', () => {
  it('submits preflight with selected refs and strategy, then opens the branch diff', async () => {
    setup();
    render(<MergeGatePanel />);

    const source = screen.getByLabelText('Source branch') as HTMLSelectElement;
    const target = screen.getByLabelText('Target branch') as HTMLSelectElement;
    const strategy = screen.getByLabelText('Strategy') as HTMLSelectElement;

    expect(Array.from(source.options).map((option) => option.value)).toEqual([
      'refs/heads/main',
      'refs/heads/feat/x',
    ]);
    expect(source.value).toBe('refs/heads/feat/x');
    expect(target.value).toBe('refs/heads/main');

    fireEvent.change(source, { target: { value: 'refs/heads/feat/x' } });
    fireEvent.change(target, { target: { value: 'refs/heads/main' } });
    fireEvent.change(strategy, { target: { value: 'squash' } });
    fireEvent.click(screen.getByRole('button', { name: 'Preflight' }));

    await waitFor(() => {
      expect(bridge.rpcCalls('merge.preflight')).toHaveLength(1);
    });
    expect(bridge.rpcCalls('merge.preflight')[0]).toEqual({
      source_ref: 'refs/heads/feat/x',
      target_ref: 'refs/heads/main',
      strategy: 'squash',
    });
    await waitFor(() => {
      expect(bridge.rpcCalls('diff.branch')).toHaveLength(1);
    });
    expect(bridge.rpcCalls('diff.branch')[0]).toEqual({
      branch: 'refs/heads/feat/x',
      base: 'refs/heads/main',
    });
    expect(useMergeStore.getState().activeGateId).toBe('g-new');
    expect(useMergeStore.getState().diff).toEqual(diffFiles);
  });

  it('shows an enabled Approve for a ready gate and calls merge.approve', async () => {
    await renderWithGate(gate({ id: 'g1', state: 'ready' }));

    const approve = screen.getByRole('button', { name: 'Approve' }) as HTMLButtonElement;
    expect(approve.disabled).toBe(false);
    fireEvent.click(approve);

    await waitFor(() => {
      expect(bridge.rpcCalls('merge.approve')).toHaveLength(1);
    });
    expect(bridge.rpcCalls('merge.approve')[0]).toEqual({
      gate_id: 'g1',
      approved_by: 'human',
    });
  });

  it('shows Execute merge for an approved gate and calls merge.execute', async () => {
    await renderWithGate(gate({ id: 'g1', state: 'approved', approved_by: 'human' }));

    expect(screen.queryByRole('button', { name: 'Approve' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Execute merge' }));

    await waitFor(() => {
      expect(bridge.rpcCalls('merge.execute')).toHaveLength(1);
    });
    expect(bridge.rpcCalls('merge.execute')[0]).toEqual({ gate_id: 'g1' });
  });

  it('lists conflict files and offers no enabled Approve or Execute on conflict', async () => {
    await renderWithGate(
      gate({ id: 'g1', state: 'conflict', snapshot: snapshot(false, ['shared.txt']) }),
    );

    expect(screen.getByText('shared.txt')).toBeTruthy();
    expect(screen.getByText('Conflicts: 1')).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Approve' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Execute merge' })).toBeNull();
    expect(screen.getByRole('button', { name: 'Re-preflight' })).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Reject' })).toBeTruthy();
    expect(screen.getByRole('button', { name: 'Cancel' })).toBeTruthy();
  });

  it('shows Re-preflight for a stale gate and calls merge.preflight with gate_id', async () => {
    await renderWithGate(gate({ id: 'g1', state: 'stale' }));

    expect(screen.queryByRole('button', { name: 'Approve' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Execute merge' })).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Re-preflight' }));

    await waitFor(() => {
      expect(bridge.rpcCalls('merge.preflight')).toHaveLength(1);
    });
    expect(bridge.rpcCalls('merge.preflight')[0]).toEqual({ gate_id: 'g1' });
  });

  it('shows the failure message for a failed gate', async () => {
    await renderWithGate(
      gate({
        id: 'g1',
        state: 'failed',
        failure: { error_code: 'WORKTREE_DIRTY', message: 'target worktree is dirty' },
      }),
    );

    expect(screen.getByText(/WORKTREE_DIRTY/)).toBeTruthy();
    expect(screen.getByText(/target worktree is dirty/)).toBeTruthy();
    expect(screen.queryByRole('button', { name: 'Approve' })).toBeNull();
    expect(screen.queryByRole('button', { name: 'Execute merge' })).toBeNull();
  });

  it('shows the result oid for a merged gate and selects it in the graph', async () => {
    await renderWithGate(
      gate({
        id: 'g1',
        state: 'merged',
        result_oid: 'abcdef1234567890',
        snapshot: snapshot(true, []),
      }),
    );

    expect(screen.getByText(/Merged: abcdef1/)).toBeTruthy();
    fireEvent.click(screen.getByRole('button', { name: 'Show in graph' }));
    expect(useGraphStore.getState().selectedOid).toBe('abcdef1234567890');
  });

  it('calls merge.cancel and merge.reject with optional reason', async () => {
    await renderWithGate(gate({ id: 'g1', state: 'ready' }));
    fireEvent.click(screen.getByRole('button', { name: 'Cancel' }));
    await waitFor(() => {
      expect(bridge.rpcCalls('merge.cancel')).toHaveLength(1);
    });
    expect(bridge.rpcCalls('merge.cancel')[0]).toEqual({ gate_id: 'g1' });

    cleanup();
    resetMergeStore();
    await renderWithGate(gate({ id: 'g2', state: 'conflict', snapshot: snapshot(false, ['a.txt']) }));
    fireEvent.change(screen.getByLabelText('Rejection reason'), {
      target: { value: 'not worth it' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'Reject' }));
    await waitFor(() => {
      expect(bridge.rpcCalls('merge.reject')).toHaveLength(1);
    });
    expect(bridge.rpcCalls('merge.reject')[0]).toEqual({
      gate_id: 'g2',
      reason: 'not worth it',
    });
  });

  it('renders errors with role alert', async () => {
    await renderWithGate(gate({ id: 'g1', state: 'ready' }));
    useMergeStore.setState({ error: 'WORKTREE_DIRTY: target worktree is dirty' });

    const alert = await screen.findByRole('alert');
    expect(alert.textContent).toContain('WORKTREE_DIRTY');
  });

  it('selects a gate from the gate list and opens its branch diff', async () => {
    const g1 = gate({ id: 'g1', state: 'merged', result_oid: 'r1' });
    const g2 = gate({
      id: 'g2',
      source_ref: 'refs/heads/feat/y',
      target_ref: 'refs/heads/main',
      state: 'ready',
    });
    setup({ 'merge.list': () => [g1, g2] });
    render(<MergeGatePanel />);

    await waitFor(() => {
      expect(useMergeStore.getState().gates).toHaveLength(2);
    });
    fireEvent.click(screen.getByRole('button', { name: /feat\/y/ }));

    expect(useMergeStore.getState().activeGateId).toBe('g2');
    await waitFor(() => {
      expect(bridge.rpcCalls('diff.branch')).toHaveLength(1);
    });
    expect(bridge.rpcCalls('diff.branch')[0]).toEqual({
      branch: 'refs/heads/feat/y',
      base: 'refs/heads/main',
    });
  });
});
