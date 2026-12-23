import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen, waitFor } from '@testing-library/react';
import { Sidebar } from './Sidebar';
import {
  cancelGraphRefreshTimer,
  resetGraphStore,
  useGraphStore,
} from '../store/graphStore';
import { cancelRunsRefreshTimer, resetRunsStore, useRunsStore } from '../store/runsStore';
import { resetUiStore, useUiStore } from '../store/uiStore';
import { resetMergeStore, useMergeStore } from '../store/mergeStore';
import type {
  AttachResult,
  Conversation,
  Lane,
  MemoryApplyResult,
  MemoryChanges,
  ProfileSummary,
  Run,
  WorktreeInfo,
} from '../engine/types';
import type { PlatformBridge } from '../bridge/types';

vi.mock('@xterm/xterm', () => {
  class FakeTerminal {
    cols = 80;
    rows = 24;
    written: unknown[] = [];
    disposed = false;
    private dataHandler: ((data: string) => void) | null = null;

    onData(callback: (data: string) => void) {
      this.dataHandler = callback;
      return { dispose: () => {} };
    }
    loadAddon() {}
    open() {}
    write(data: unknown) {
      this.written.push(data);
    }
    resize(cols: number, rows: number) {
      this.cols = cols;
      this.rows = rows;
    }
    dispose() {
      this.disposed = true;
    }
    focus() {}
    clear() {}
    emitData(data: string) {
      this.dataHandler?.(data);
    }
  }
  return { Terminal: FakeTerminal };
});

vi.mock('@xterm/addon-fit', () => {
  class FakeFitAddon {
    fit() {}
    dispose() {}
    activate() {}
    proposeDimensions() {
      return { cols: 80, rows: 24 };
    }
  }
  return { FitAddon: FakeFitAddon };
});

const worktreeMain: WorktreeInfo = {
  id: 'w_main',
  repo_id: 'r1',
  path: '/tmp/repo',
  git_dir: '/tmp/repo/.git',
  is_main: true,
  locked: false,
  prunable: false,
  head: { kind: 'branch', ref_name: 'refs/heads/main', oid: 'a' },
  index_state: { staged_count: 0, conflicted_count: 0 },
  working_state: { unstaged_count: 2, untracked_count: 0, dirty: true },
  branch_checked_out: 'refs/heads/main',
};

const worktreeFeat: WorktreeInfo = {
  id: 'w_feat',
  repo_id: 'r1',
  path: '/tmp/wt-feat',
  git_dir: '/tmp/wt-feat/.git',
  is_main: false,
  locked: false,
  prunable: false,
  head: { kind: 'branch', ref_name: 'refs/heads/feat/x', oid: 'b' },
  index_state: { staged_count: 0, conflicted_count: 0 },
  working_state: { unstaged_count: 0, untracked_count: 0, dirty: false },
  branch_checked_out: 'refs/heads/feat/x',
};

const laneMain: Lane = {
  key: 'wt:w_main+ref:refs/heads/main',
  repo_id: 'r1',
  ref_name: 'refs/heads/main',
  worktree_id: 'w_main',
  tip_oid: 'a',
  display: { title: null, color: null, order: null, hidden: false },
};

const profileDefault: ProfileSummary = {
  id: 'claude-default',
  provider_id: 'claude',
  model: null,
  isolation: null,
  is_default: true,
};

const conversationFixture: Conversation = {
  id: 'conv1',
  repo_id: 'r1',
  kind: 'top',
  provider_id: 'claude',
  provider_session_id: null,
  worktree_id: 'w_main',
  title: 'Chat',
  state: 'idle',
  created_at: '2026-12-24T00:00:00.000Z',
  last_active_at: '2026-12-24T00:00:00.000Z',
};

const runFixture: Run = {
  id: 'run1',
  conversation_id: 'conv1',
  worktree_id: 'w_main',
  pid: 4321,
  state: 'running',
  observation: 'launch_only',
  started_at: '2026-12-24T00:00:00.000Z',
  ended_at: null,
  exit_code: null,
};

const attachFixture: AttachResult = {
  run_id: 'run1',
  live: true,
  state: 'running',
  observation: 'launch_only',
  pid: 4321,
  cols: 100,
  rows: 30,
  output: '',
  truncated: false,
  output_total_bytes: 0,
};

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
      'refs.list': () => [],
      'worktree.list': () => [worktreeMain],
      'lanes.list': () => [laneMain],
      'graph.page': () => ({ commits: [], refs: [] }),
      'worktree.create': (params) => ({
        ...worktreeFeat,
        id: 'w_new',
        path: String(params?.path ?? ''),
      }),
      'worktree.remove': () => ({ removed: true }),
      'conversation.list': () => [],
      'conversation.create': () => conversationFixture,
      'run.start': () => runFixture,
      'run.stop': () => ({ ...runFixture, state: 'completed' }),
      'run.attach': () => attachFixture,
      'memory.list_changes': (params) => ({
        conversation_id: String(params?.conversation_id ?? ''),
        isolation: 'isolated',
        slug: 's',
        changed: [],
      }),
      'memory.apply_to_user': (params) => ({
        conversation_id: String(params?.conversation_id ?? ''),
        isolation: 'isolated',
        dry_run: !params?.apply,
        applied: Boolean(params?.apply),
        files: [],
        remaining: [],
      }),
      'lane.display_set': (params) => params,
      'lane.display_clear': () => ({ cleared: true }),
      'merge.list': () => [],
      'diff.commit': () => [],
      'diff.branch': () => [],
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
  const platformBridge = bridge as unknown as PlatformBridge;
  useGraphStore.getState().attachBridge(platformBridge);
  useRunsStore.getState().attachBridge(platformBridge);
  useMergeStore.getState().attachBridge(platformBridge);
  return bridge;
}

beforeEach(() => {
  cancelGraphRefreshTimer();
  cancelRunsRefreshTimer();
  resetGraphStore();
  resetRunsStore();
  resetUiStore();
  resetMergeStore();
});

afterEach(() => {
  cleanup();
  cancelGraphRefreshTimer();
  cancelRunsRefreshTimer();
  resetGraphStore();
  resetRunsStore();
  resetUiStore();
  resetMergeStore();
  vi.restoreAllMocks();
});

describe('Sidebar worktrees tab', () => {
  it('lists worktrees with branch and dirty badge', () => {
    setup();
    useGraphStore.setState({ repoId: 'r1', worktrees: [worktreeMain, worktreeFeat] });
    useUiStore.setState({ sidebarTab: 'worktrees' });

    render(<Sidebar />);

    expect(screen.getByText('main')).toBeTruthy();
    expect(screen.getByText('feat/x')).toBeTruthy();
    expect(screen.getByText('dirty')).toBeTruthy();
    expect(screen.getByText('/tmp/repo')).toBeTruthy();
    expect(screen.getByText('/tmp/wt-feat')).toBeTruthy();
  });

  it('creates a worktree with a new branch and start_ref', async () => {
    setup();
    useGraphStore.setState({ repoId: 'r1', worktrees: [worktreeMain] });
    useUiStore.setState({ sidebarTab: 'worktrees' });

    render(<Sidebar />);
    fireEvent.change(screen.getByLabelText('New worktree path'), {
      target: { value: '/tmp/wt-new' },
    });
    fireEvent.change(screen.getByLabelText('Branch mode'), { target: { value: 'new' } });
    fireEvent.change(screen.getByLabelText('Branch name'), { target: { value: 'feat/a' } });
    fireEvent.change(screen.getByLabelText('Start ref'), { target: { value: 'main' } });
    fireEvent.click(screen.getByRole('button', { name: 'Create worktree' }));

    await waitFor(() => {
      expect(bridge.rpcCalls('worktree.create')).toHaveLength(1);
    });
    expect(bridge.rpcCalls('worktree.create')[0]).toEqual({
      path: '/tmp/wt-new',
      branch: { new: 'feat/a' },
      start_ref: 'main',
    });
  });

  it('removes a worktree and offers force remove on failure', async () => {
    let failOnce = true;
    setup({
      'worktree.remove': (params) => {
        if (failOnce && !params?.force) {
          failOnce = false;
          throw new Error('worktree is dirty');
        }
        return { removed: true };
      },
    });
    useGraphStore.setState({ repoId: 'r1', worktrees: [worktreeMain] });
    useUiStore.setState({ sidebarTab: 'worktrees' });

    render(<Sidebar />);
    fireEvent.click(screen.getByRole('button', { name: 'Remove worktree /tmp/repo' }));

    await screen.findByText(/worktree is dirty/);
    fireEvent.click(screen.getByRole('button', { name: 'Force remove' }));

    await waitFor(() => {
      expect(bridge.rpcCalls('worktree.remove')).toHaveLength(2);
    });
    expect(bridge.rpcCalls('worktree.remove')[0]).toEqual({
      worktree_id: 'w_main',
      force: false,
    });
    expect(bridge.rpcCalls('worktree.remove')[1]).toEqual({
      worktree_id: 'w_main',
      force: true,
    });
  });
});

describe('Sidebar conversations tab', () => {
  it('creates a conversation and starts a run', async () => {
    setup();
    useGraphStore.setState({ repoId: 'r1', worktrees: [worktreeMain] });
    useRunsStore.setState({ profiles: [profileDefault] });
    useUiStore.setState({ sidebarTab: 'conversations' });

    render(<Sidebar />);
    fireEvent.change(screen.getByLabelText('Conversation worktree'), {
      target: { value: 'w_main' },
    });
    fireEvent.click(screen.getByRole('button', { name: 'New conversation' }));

    await waitFor(() => {
      expect(bridge.rpcCalls('conversation.create')).toHaveLength(1);
    });
    expect(bridge.rpcCalls('conversation.create')[0]).toEqual({
      worktree_id: 'w_main',
      profile: 'claude-default',
    });

    const startButton = await screen.findByRole('button', { name: 'Start run' });
    fireEvent.click(startButton);

    await waitFor(() => {
      expect(bridge.rpcCalls('run.start')).toHaveLength(1);
    });
    expect(bridge.rpcCalls('run.start')[0]).toEqual({ conversation_id: 'conv1' });
    expect(useRunsStore.getState().activeRunId).toBe('run1');
    expect(await screen.findByLabelText('Terminal')).toBeTruthy();
  });

  it('refreshes memory changes and applies selected paths dry-run then for real', async () => {
    const changes: MemoryChanges = {
      conversation_id: 'conv1',
      isolation: 'isolated',
      slug: 's',
      changed: [
        { path: 'notes/a.md', kind: 'added', bytes: 12 },
        { path: 'notes/b.md', kind: 'modified', bytes: 5 },
      ],
    };
    const applyResults: MemoryApplyResult[] = [];
    setup({
      'memory.list_changes': () => changes,
      'memory.apply_to_user': (params) => {
        const result: MemoryApplyResult = {
          conversation_id: String(params?.conversation_id),
          isolation: 'isolated',
          dry_run: !params?.apply,
          applied: Boolean(params?.apply),
          files: [
            {
              path: 'notes/a.md',
              action: 'create',
              bytes: 12,
              source: '/tmp/isolated/notes/a.md',
              destination: '/tmp/user/notes/a.md',
            },
          ],
          remaining: params?.apply ? [] : changes.changed,
        };
        applyResults.push(result);
        return result;
      },
    });
    useGraphStore.setState({ repoId: 'r1' });
    useRunsStore.setState({ conversations: [conversationFixture] });
    useUiStore.setState({ sidebarTab: 'conversations', selectedConversationId: 'conv1' });

    render(<Sidebar />);

    await screen.findByText('notes/a.md');
    expect(screen.getByText('notes/b.md')).toBeTruthy();
    expect(
      (screen.getByRole('button', { name: 'Confirm apply' }) as HTMLButtonElement).disabled,
    ).toBe(true);

    fireEvent.click(screen.getByLabelText('notes/b.md'));
    fireEvent.click(screen.getByRole('button', { name: 'Apply selected (dry-run)' }));

    await waitFor(() => {
      expect(bridge.rpcCalls('memory.apply_to_user')).toHaveLength(1);
    });
    expect(bridge.rpcCalls('memory.apply_to_user')[0]).toEqual({
      conversation_id: 'conv1',
      paths: ['notes/a.md'],
      apply: false,
    });

    await waitFor(() => {
      expect(
        (screen.getByRole('button', { name: 'Confirm apply' }) as HTMLButtonElement).disabled,
      ).toBe(false);
    });
    fireEvent.click(screen.getByRole('button', { name: 'Confirm apply' }));

    await waitFor(() => {
      expect(bridge.rpcCalls('memory.apply_to_user')).toHaveLength(2);
    });
    expect(bridge.rpcCalls('memory.apply_to_user')[1]).toEqual({
      conversation_id: 'conv1',
      paths: ['notes/a.md'],
      apply: true,
    });
  });
});

describe('Sidebar lanes tab', () => {
  it('toggles hidden via lane.display_set and resets via lane.display_clear', async () => {
    setup();
    useGraphStore.setState({ repoId: 'r1', lanes: [laneMain] });
    useUiStore.setState({ sidebarTab: 'lanes' });

    render(<Sidebar />);

    fireEvent.click(screen.getByLabelText(`Hide lane ${laneMain.key}`));

    await waitFor(() => {
      expect(bridge.rpcCalls('lane.display_set')).toHaveLength(1);
    });
    expect(bridge.rpcCalls('lane.display_set')[0]).toMatchObject({
      key: laneMain.key,
      hidden: true,
    });

    fireEvent.click(screen.getByLabelText(`Reset lane ${laneMain.key}`));

    await waitFor(() => {
      expect(bridge.rpcCalls('lane.display_clear')).toHaveLength(1);
    });
    expect(bridge.rpcCalls('lane.display_clear')[0]).toEqual({ key: laneMain.key });
  });
});

describe('Sidebar commit tab', () => {
  it('shows selected commit details and opens the commit diff', async () => {
    setup();
    useGraphStore.setState({
      repoId: 'r1',
      commits: [
        {
          oid: 'abcdef1234567890',
          parents: ['1111111'],
          author_ts: 1_766_476_800,
          committer_ts: 1_766_476_800,
          subject: 'Initial commit',
          refs: ['refs/heads/main'],
        },
      ],
      worktrees: [worktreeMain],
      selectedOid: 'abcdef1234567890',
    });
    useUiStore.setState({ sidebarTab: 'commit' });

    render(<Sidebar />);

    expect(screen.getByText('Initial commit')).toBeTruthy();
    expect(screen.getByText('abcdef1')).toBeTruthy();
    const diffButton = screen.getByRole('button', { name: 'Show diff' }) as HTMLButtonElement;
    expect(diffButton.disabled).toBe(false);
    fireEvent.click(diffButton);

    await waitFor(() => {
      expect(bridge.rpcCalls('diff.commit')).toHaveLength(1);
    });
    expect(bridge.rpcCalls('diff.commit')[0]).toEqual({ oid: 'abcdef1234567890' });
    expect(await screen.findByText('No changes to review')).toBeTruthy();
  });

  it('renders the merge tab with the gate panel and diff view', async () => {
    setup();
    useGraphStore.setState({ refs: [] });
    useUiStore.setState({ sidebarTab: 'merge' });

    render(<Sidebar />);

    expect(screen.getByRole('tab', { name: 'Merge' })).toBeTruthy();
    expect(screen.getByLabelText('Merge gate')).toBeTruthy();
    expect(screen.getByLabelText('Diff review')).toBeTruthy();
  });
});
