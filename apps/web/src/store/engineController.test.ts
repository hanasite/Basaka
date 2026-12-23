import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { createEngineController } from './engineController';
import {
  cancelGraphRefreshTimer,
  resetGraphStore,
  useGraphStore,
} from './graphStore';
import { cancelRunsRefreshTimer, resetRunsStore, useRunsStore } from './runsStore';
import { resetUiStore, subscribeRunStream, useUiStore } from './uiStore';
import {
  cancelMergeRefreshTimer,
  resetMergeStore,
  useMergeStore,
} from './mergeStore';
import type {
  RunStreamEvent,
} from './uiStore';
import type {
  AttachResult,
  Conversation,
  EventEnvelope,
  EventEnvelopeBase,
  EventEnvelopeOf,
  EventPayloadMap,
  EventType,
  RepositoryInfo,
} from '../engine/types';
import type {
  PlatformBridge,
  StreamHandlers,
} from '../bridge/types';

const repoInfo: RepositoryInfo = {
  id: 'r1',
  root_path: '/tmp/repo',
  git_dir: '/tmp/repo/.git',
  common_dir: '/tmp/repo/.git',
  is_bare: false,
  is_unborn: false,
  git_version: '2.50.0',
};

type RpcHandler = (params?: Record<string, unknown>) => unknown;

class FakeBridge {
  readonly kind = 'web' as const;
  handlers: StreamHandlers | null = null;
  private readonly responses: Record<string, RpcHandler>;

  rpc = vi.fn(
    async <T = unknown>(
      method: string,
      params?: Record<string, unknown>,
    ): Promise<T> => {
      const handler = this.responses[method];
      if (!handler) {
        throw new Error(`unexpected rpc: ${method}`);
      }
      return (await handler(params)) as T;
    },
  );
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
      'repo.open': () => ({ repo_id: 'r1', repository: repoInfo, latest_seq: 10 }),
      'refs.list': () => [],
      'worktree.list': () => [],
      'lanes.list': () => [],
      'graph.page': () => ({ commits: [], refs: [] }),
      'conversation.list': () => [],
      'session.list': () => [],
      'run.list': () => [],
      'profiles.list': () => [],
      ...overrides,
    };
  }

  rpcCalls(method: string): Array<Record<string, unknown> | undefined> {
    return this.rpc.mock.calls
      .filter((call) => call[0] === method)
      .map((call) => call[1]);
  }

  emitHello(latestSeq: number): void {
    this.handlers!.onHello(latestSeq);
  }

  emitEvent(e: EventEnvelope): void {
    this.handlers!.onEvent(e);
  }

  emitResyncRequired(latestSeq: number, reason = 'lag'): void {
    this.handlers!.onResyncRequired(latestSeq, reason);
  }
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

function commitCreated(
  seq: number,
  oid: string,
  parents: string[] = [],
  refs: string[] = [],
): EventEnvelope {
  return event(seq, 'commit.created', {
    oid,
    parents,
    author_ts: seq,
    committer_ts: seq,
    subject: `commit ${oid}`,
    refs,
  });
}

function refUpdated(
  seq: number,
  ref: string,
  newOid: string | null,
  oldOid: string | null = null,
): EventEnvelope {
  return event(seq, 'ref.updated', {
    ref,
    old_oid: oldOid,
    new_oid: newOid,
    kind: 'branch',
  });
}

async function flushAsync(): Promise<void> {
  for (let i = 0; i < 20; i += 1) {
    await Promise.resolve();
  }
}

interface Harness {
  bridge: FakeBridge;
  controller: ReturnType<typeof createEngineController>;
}

function createHarness(overrides: Record<string, RpcHandler> = {}): Harness {
  const bridge = new FakeBridge(overrides);
  const platformBridge = bridge as unknown as PlatformBridge;
  useGraphStore.getState().attachBridge(platformBridge);
  useRunsStore.getState().attachBridge(platformBridge);
  const controller = createEngineController(platformBridge, useGraphStore, useRunsStore);
  controller.start();
  bridge.handlers = controller.handlers;
  return { bridge, controller };
}

async function openAndSubscribe(harness: Harness): Promise<void> {
  harness.bridge.emitHello(10);
  await useGraphStore.getState().openRepo('/tmp/repo');
  harness.controller.ensureSubscribed();
  harness.bridge.subscribeEvents.mockClear();
}

const baseConversation: Conversation = {
  id: 'conv1',
  repo_id: 'r1',
  kind: 'top',
  provider_id: 'claude',
  provider_session_id: null,
  worktree_id: 'w1',
  title: 'Chat',
  state: 'idle',
  created_at: '2026-12-24T00:00:00.000Z',
  last_active_at: '2026-12-24T00:00:00.000Z',
};

beforeEach(() => {
  cancelGraphRefreshTimer();
  cancelRunsRefreshTimer();
  resetGraphStore();
  resetRunsStore();
  resetUiStore();
  resetMergeStore();
});

afterEach(() => {
  cancelGraphRefreshTimer();
  cancelRunsRefreshTimer();
  vi.useRealTimers();
  resetGraphStore();
  resetRunsStore();
  resetUiStore();
  resetMergeStore();
});

describe('engineController connection and subscription', () => {
  it('does not subscribe on hello until a repo is open', async () => {
    const { bridge, controller } = createHarness();

    bridge.emitHello(10);
    expect(bridge.subscribeEvents).not.toHaveBeenCalled();

    controller.ensureSubscribed();
    expect(bridge.subscribeEvents).not.toHaveBeenCalled();

    await useGraphStore.getState().openRepo('/tmp/repo');

    expect(useGraphStore.getState().repoId).toBe('r1');
    expect(useGraphStore.getState().repoPath).toBe('/tmp/repo');
    expect(useGraphStore.getState().repository).toEqual(repoInfo);
    expect(useGraphStore.getState().lastSeq).toBe(10);

    controller.ensureSubscribed();
    expect(bridge.subscribeEvents).toHaveBeenCalledTimes(1);
    expect(bridge.subscribeEvents).toHaveBeenCalledWith(10);

    const pageCall = bridge.rpcCalls('graph.page')[0];
    expect(pageCall).toMatchObject({ limit: 200 });
  });

  it('does nothing in ensureSubscribed before the socket is ready', async () => {
    const { bridge, controller } = createHarness();

    await useGraphStore.getState().openRepo('/tmp/repo');
    controller.ensureSubscribed();
    expect(bridge.subscribeEvents).not.toHaveBeenCalled();

    bridge.emitHello(10);
    expect(bridge.subscribeEvents).toHaveBeenCalledWith(10);
  });

  it('re-subscribes from the last applied seq after reconnect hello', async () => {
    const { bridge, controller } = createHarness();
    await openAndSubscribe({ bridge, controller });

    bridge.emitEvent(commitCreated(11, 'c1'));
    bridge.emitEvent(commitCreated(12, 'c2', ['c1']));
    expect(useGraphStore.getState().lastSeq).toBe(12);

    const snapshotCalls = bridge.rpcCalls('refs.list').length;
    bridge.emitHello(999);

    expect(bridge.subscribeEvents).toHaveBeenCalledTimes(1);
    expect(bridge.subscribeEvents).toHaveBeenCalledWith(12);
    expect(bridge.rpcCalls('refs.list')).toHaveLength(snapshotCalls);
  });

  it('follows the active run on ensureSubscribed', async () => {
    const { bridge, controller } = createHarness();
    await openAndSubscribe({ bridge, controller });

    useRunsStore.setState({ activeRunId: 'run-1' });
    controller.ensureSubscribed();

    expect(bridge.followRun).toHaveBeenCalledWith('run-1');
  });

  it('stops handling hello after stop()', async () => {
    const { bridge, controller } = createHarness();
    await openAndSubscribe({ bridge, controller });

    controller.stop();
    bridge.emitHello(10);

    expect(bridge.subscribeEvents).not.toHaveBeenCalled();
  });
});

describe('engineController event flow', () => {
  it('applies live events to the graph store and ignores duplicate seqs', async () => {
    const { bridge, controller } = createHarness();
    await openAndSubscribe({ bridge, controller });

    bridge.emitEvent(commitCreated(11, 'c1', [], ['refs/heads/main']));
    bridge.emitEvent(refUpdated(12, 'refs/heads/main', 'c2', 'c1'));
    bridge.emitEvent(commitCreated(13, 'c2', ['c1']));

    let state = useGraphStore.getState();
    expect(state.lastSeq).toBe(13);
    expect(state.commits.map((c) => c.oid)).toEqual(['c2', 'c1']);
    expect(state.refs).toEqual([
      { name: 'refs/heads/main', kind: 'branch', target_oid: 'c2', peeled_oid: null },
    ]);
    expect(state.commits[0].refs).toContain('refs/heads/main');
    expect(state.commits[1].refs).not.toContain('refs/heads/main');

    // Duplicate seq 12 is ignored even with a conflicting payload.
    bridge.emitEvent(refUpdated(12, 'refs/heads/main', 'bogus', 'c2'));

    state = useGraphStore.getState();
    expect(state.lastSeq).toBe(13);
    expect(state.refs[0].target_oid).toBe('c2');
  });

  it('patches worktree head and dirty state from events', async () => {
    const { bridge, controller } = createHarness();
    await openAndSubscribe({ bridge, controller });
    useGraphStore.setState({
      worktrees: [
        {
          id: 'w1',
          repo_id: 'r1',
          path: '/tmp/repo',
          git_dir: '/tmp/repo/.git',
          is_main: true,
          locked: false,
          prunable: false,
          head: { kind: 'branch', ref_name: 'refs/heads/main', oid: 'c1' },
          index_state: { staged_count: 0, conflicted_count: 0 },
          working_state: { unstaged_count: 0, untracked_count: 0, dirty: false },
          branch_checked_out: 'refs/heads/main',
        },
      ],
    });

    bridge.emitEvent(
      event(11, 'worktree.head_changed', {
        worktree_id: 'w1',
        head: { kind: 'detached', oid: 'c2' },
        previous_head: { kind: 'branch', ref_name: 'refs/heads/main', oid: 'c1' },
      }),
    );
    bridge.emitEvent(
      event(12, 'worktree.dirty_changed', {
        worktree_id: 'w1',
        dirty: true,
        staged: 1,
        unstaged: 2,
        untracked: 3,
        conflicted: 0,
      }),
    );

    const wt = useGraphStore.getState().worktrees[0];
    expect(wt.head).toEqual({ kind: 'detached', oid: 'c2' });
    expect(wt.branch_checked_out).toBeNull();
    expect(wt.working_state).toEqual({
      unstaged_count: 2,
      untracked_count: 3,
      dirty: true,
    });
    expect(wt.index_state).toEqual({ staged_count: 1, conflicted_count: 0 });
  });

  it('triggers resync on a seq gap and resumes from the new cursor', async () => {
    const { bridge, controller } = createHarness();
    await openAndSubscribe({ bridge, controller });

    bridge.emitEvent(commitCreated(11, 'c1'));
    bridge.emitEvent(commitCreated(12, 'c2', ['c1']));
    bridge.emitEvent(commitCreated(13, 'c3', ['c2']));
    expect(useGraphStore.getState().lastSeq).toBe(13);

    const refCallsBefore = bridge.rpcCalls('refs.list').length;
    bridge.emitEvent(commitCreated(15, 'c5', ['c3']));

    expect(useGraphStore.getState().lastSeq).toBe(13);
    expect(bridge.subscribeEvents).toHaveBeenCalledWith(13);
    await flushAsync();
    expect(bridge.rpcCalls('refs.list').length).toBeGreaterThan(refCallsBefore);
    expect(useUiStore.getState().resyncCount).toBe(1);

    bridge.subscribeEvents.mockClear();
    bridge.emitResyncRequired(14, 'gap');
    expect(useGraphStore.getState().lastSeq).toBe(14);
    expect(bridge.subscribeEvents).toHaveBeenCalledWith(14);

    bridge.emitEvent(commitCreated(15, 'c5', ['c3']));
    expect(useGraphStore.getState().lastSeq).toBe(15);
    expect(useGraphStore.getState().commits.map((c) => c.oid)).toEqual(['c5']);
  });

  it('handles onResyncRequired by refreshing, setting cursor and subscribing', async () => {
    const { bridge, controller } = createHarness();
    await openAndSubscribe({ bridge, controller });

    const refCallsBefore = bridge.rpcCalls('refs.list').length;
    const convCallsBefore = bridge.rpcCalls('conversation.list').length;

    controller.handlers.onResyncRequired(42, 'events pruned');

    expect(useGraphStore.getState().lastSeq).toBe(42);
    expect(bridge.subscribeEvents).toHaveBeenCalledWith(42);
    expect(useUiStore.getState().resyncCount).toBe(1);

    await flushAsync();
    expect(bridge.rpcCalls('refs.list').length).toBeGreaterThan(refCallsBefore);
    expect(bridge.rpcCalls('conversation.list').length).toBeGreaterThan(convCallsBefore);
  });

  it('applies run and conversation events to the runs store', async () => {
    const { bridge, controller } = createHarness();
    await openAndSubscribe({ bridge, controller });
    useRunsStore.setState({ conversations: [baseConversation] });

    bridge.emitEvent(
      event(11, 'run.created', {
        run_id: 'run1',
        conversation_id: 'conv1',
        worktree_id: 'w1',
      }),
    );
    let run = useRunsStore.getState().runs.find((r) => r.id === 'run1');
    expect(run).toEqual({
      id: 'run1',
      conversation_id: 'conv1',
      worktree_id: 'w1',
      pid: null,
      state: 'created',
      observation: 'launch_only',
      started_at: null,
      ended_at: null,
      exit_code: null,
    });

    bridge.emitEvent(event(12, 'run.started', { run_id: 'run1', pid: 4321 }));
    bridge.emitEvent(
      event(13, 'run.state_changed', { run_id: 'run1', state: 'running' }),
    );
    run = useRunsStore.getState().runs.find((r) => r.id === 'run1');
    expect(run?.pid).toBe(4321);
    expect(run?.state).toBe('running');

    bridge.emitEvent(
      event(14, 'session.observation_degraded', {
        run_id: 'run1',
        from: 'launch_only',
        to: 'pty_title',
        reason: 'no hooks',
      }),
    );
    expect(useRunsStore.getState().runs[0].observation).toBe('pty_title');

    bridge.emitEvent(
      event(15, 'run.exited', {
        run_id: 'run1',
        exit_code: 3,
        duration_ms: 500,
      }),
    );
    run = useRunsStore.getState().runs.find((r) => r.id === 'run1');
    expect(run?.exit_code).toBe(3);
    expect(run?.ended_at).toBe('2026-12-24T00:00:15.000Z');

    bridge.emitEvent(
      event(16, 'session.bound', {
        conversation_id: 'conv1',
        provider_session_id: 'prov-1',
      }),
    );
    expect(useRunsStore.getState().conversations[0].provider_session_id).toBe('prov-1');

    bridge.emitEvent(
      event(17, 'memory.changed', {
        conversation_id: 'conv1',
        changes: [{ path: 'notes/a.md', kind: 'added' }],
      }),
    );
    expect(useRunsStore.getState().memoryChanges.conv1).toEqual([
      { path: 'notes/a.md', kind: 'added', bytes: 0 },
    ]);
  });

  it('coalesces structural events into one debounced snapshot refresh', async () => {
    const { bridge, controller } = createHarness();
    await openAndSubscribe({ bridge, controller });

    vi.useFakeTimers();
    const refCallsBefore = bridge.rpcCalls('refs.list').length;

    bridge.emitEvent(
      event(11, 'worktree.created', {
        worktree_id: 'w2',
        path: '/tmp/w2',
        branch: 'refs/heads/feat',
        head: { kind: 'branch', ref_name: 'refs/heads/feat', oid: 'c1' },
      }),
    );
    vi.advanceTimersByTime(100);
    await flushAsync();
    expect(bridge.rpcCalls('refs.list')).toHaveLength(refCallsBefore);

    bridge.emitEvent(
      event(12, 'repo.scan_completed', { trigger: 'manual', changed_count: 2 }),
    );
    vi.advanceTimersByTime(149);
    await flushAsync();
    expect(bridge.rpcCalls('refs.list')).toHaveLength(refCallsBefore);

    vi.advanceTimersByTime(1);
    await flushAsync();
    expect(bridge.rpcCalls('refs.list')).toHaveLength(refCallsBefore + 1);
  });

  it('forwards run stream events, protocol errors and connection state', async () => {
    const { bridge, controller } = createHarness();
    await openAndSubscribe({ bridge, controller });

    const received: RunStreamEvent[] = [];
    const unsubscribe = subscribeRunStream((e) => received.push(e));

    const snapshot: AttachResult = {
      run_id: 'run1',
      live: true,
      state: 'running',
      observation: 'launch_only',
      pid: 1,
      cols: 80,
      rows: 24,
      output: '',
      truncated: false,
      output_total_bytes: 0,
    };
    const chunk = { run_id: 'run1', end_offset: 3, data: new Uint8Array([1, 2, 3]) };

    controller.handlers.onRunSnapshot(snapshot);
    controller.handlers.onRunOutput(chunk);
    controller.handlers.onRunResyncRequired('run1');

    expect(received).toEqual([
      { type: 'snapshot', snapshot },
      { type: 'output', chunk },
      { type: 'resync', runId: 'run1' },
    ]);
    expect(useUiStore.getState().terminalEvent).toBe(3);

    controller.handlers.onProtocolError('ws', 'INVALID_MESSAGE', 'bad frame');
    expect(useUiStore.getState().lastError).toContain('INVALID_MESSAGE');
    expect(useUiStore.getState().lastError).toContain('bad frame');

    controller.handlers.onConnectionState('reconnecting');
    expect(useUiStore.getState().connection).toBe('reconnecting');

    bridge.subscribeEvents.mockClear();
    controller.ensureSubscribed();
    expect(bridge.subscribeEvents).not.toHaveBeenCalled();

    bridge.emitHello(10);
    expect(bridge.subscribeEvents).toHaveBeenCalledWith(10);

    unsubscribe();
  });

  it('invokes the optional onEvents callback with applied events only', async () => {
    const bridge = new FakeBridge();
    const platformBridge = bridge as unknown as PlatformBridge;
    useGraphStore.getState().attachBridge(platformBridge);
    useRunsStore.getState().attachBridge(platformBridge);
    useMergeStore.getState().attachBridge(platformBridge);
    const onEvents = vi.fn((events: EventEnvelope[]) =>
      useMergeStore.getState().applyEvents(events),
    );
    const controller = createEngineController(
      platformBridge,
      useGraphStore,
      useRunsStore,
      onEvents,
    );
    controller.start();
    bridge.handlers = controller.handlers;
    bridge.emitHello(10);
    await useGraphStore.getState().openRepo('/tmp/repo');
    controller.ensureSubscribed();

    const readyEvent = event(11, 'merge_gate.ready', { gate_id: 'g1' });
    bridge.emitEvent(readyEvent);

    expect(onEvents).toHaveBeenCalledTimes(1);
    expect(onEvents).toHaveBeenCalledWith([readyEvent]);
    expect(useMergeStore.getState().gates[0]).toMatchObject({
      id: 'g1',
      state: 'ready',
    });

    // Duplicate seq is not applied again and must not reach the callback.
    bridge.emitEvent(readyEvent);
    expect(onEvents).toHaveBeenCalledTimes(1);
    cancelMergeRefreshTimer();
  });
});
