import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { GraphCanvas } from './GraphCanvas';
import { resetGraphStore, useGraphStore } from '../store/graphStore';
import { resetRunsStore, useRunsStore } from '../store/runsStore';
import { resetUiStore, useUiStore } from '../store/uiStore';
import { resetMergeStore, useMergeStore } from '../store/mergeStore';
import {
  DEFAULT_METRICS,
  DEFAULT_VIEWPORT,
  nodeWorldPosition,
  worldToScreen,
} from '../canvas/viewport';
import type { CommitInfo, Lane, MergeGate, RefEntry } from '../engine/types';

interface RecordingContext {
  fillText: ReturnType<typeof vi.fn>;
  arc: ReturnType<typeof vi.fn>;
  fillRect: ReturnType<typeof vi.fn>;
  stroke: ReturnType<typeof vi.fn>;
  fill: ReturnType<typeof vi.fn>;
  strokeRect: ReturnType<typeof vi.fn>;
  setLineDash: ReturnType<typeof vi.fn>;
  [key: string]: unknown;
}

function createRecordingContext(): RecordingContext {
  return {
    fillText: vi.fn(),
    arc: vi.fn(),
    fillRect: vi.fn(),
    stroke: vi.fn(),
    fill: vi.fn(),
    strokeRect: vi.fn(),
    setLineDash: vi.fn(),
    canvas: null,
    fillStyle: '',
    strokeStyle: '',
    lineWidth: 1,
    font: '',
    textAlign: 'left',
    textBaseline: 'alphabetic',
    globalAlpha: 1,
    save: vi.fn(),
    restore: vi.fn(),
    setTransform: vi.fn(),
    clearRect: vi.fn(),
    beginPath: vi.fn(),
    closePath: vi.fn(),
    moveTo: vi.fn(),
    lineTo: vi.fn(),
    bezierCurveTo: vi.fn(),
    translate: vi.fn(),
    scale: vi.fn(),
    measureText: vi.fn((text: string) => ({ width: text.length * 7 })),
  };
}

class StubResizeObserver {
  observe(): void {}
  unobserve(): void {}
  disconnect(): void {}
}

const commits: CommitInfo[] = [
  {
    oid: 'a',
    parents: ['b'],
    author_ts: 2,
    committer_ts: 2,
    subject: 'first commit',
    refs: ['refs/heads/main'],
  },
  {
    oid: 'b',
    parents: [],
    author_ts: 1,
    committer_ts: 1,
    subject: 'second commit',
    refs: [],
  },
];

const lanes: Lane[] = [
  {
    key: 'wt:w1+ref:refs/heads/main',
    repo_id: 'r1',
    ref_name: 'refs/heads/main',
    worktree_id: 'w1',
    tip_oid: 'a',
    display: { title: null, color: null, order: null, hidden: false },
  },
];

let ctx: RecordingContext;

function setGraphData(extra: Partial<ReturnType<typeof useGraphStore.getState>> = {}): void {
  useGraphStore.setState({
    repoId: 'r1',
    repoPath: '/tmp/repo',
    commits,
    refs: [] as RefEntry[],
    worktrees: [],
    lanes,
    lastSeq: 1,
    hasMore: false,
    loading: false,
    selectedOid: null,
    ...extra,
  });
}

beforeEach(() => {
  vi.stubGlobal('ResizeObserver', StubResizeObserver);
  ctx = createRecordingContext();
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(
    ctx as unknown as CanvasRenderingContext2D,
  );
  resetGraphStore();
  resetRunsStore();
  resetUiStore();
  resetMergeStore();
});

afterEach(() => {
  cleanup();
  resetGraphStore();
  resetRunsStore();
  resetUiStore();
  resetMergeStore();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

describe('GraphCanvas', () => {
  it('renders only an accessible canvas', () => {
    setGraphData();
    const { container } = render(<GraphCanvas />);

    const canvas = screen.getByLabelText('Git graph canvas');
    expect(canvas.tagName).toBe('CANVAS');
    expect(container.children).toHaveLength(1);
  });

  it('draws both commit nodes and their subjects', () => {
    setGraphData();
    render(<GraphCanvas />);

    const texts = ctx.fillText.mock.calls.map((call) => String(call[0]));
    expect(texts).toContain('first commit');
    expect(texts).toContain('second commit');

    const nodeArcs = ctx.arc.mock.calls.filter(
      (call) => call[2] === DEFAULT_METRICS.nodeRadius,
    );
    expect(nodeArcs).toHaveLength(2);
    for (const node of [
      { row: 0, col: 0 },
      { row: 1, col: 0 },
    ]) {
      const world = nodeWorldPosition(node.row, node.col, DEFAULT_METRICS);
      expect(
        nodeArcs.some(
          (call) =>
            Math.abs((call[0] as number) - world.x) < 0.001 &&
            Math.abs((call[1] as number) - world.y) < 0.001,
        ),
      ).toBe(true);
    }
  });

  it('selects the clicked node in the graph store', () => {
    setGraphData();
    render(<GraphCanvas />);
    const canvas = screen.getByLabelText('Git graph canvas');

    const world = nodeWorldPosition(1, 0, DEFAULT_METRICS);
    const pos = worldToScreen(DEFAULT_VIEWPORT, world.x, world.y);
    fireEvent(
      canvas,
      new MouseEvent('pointerdown', {
        bubbles: true,
        clientX: pos.x,
        clientY: pos.y,
        button: 0,
      }),
    );
    fireEvent(
      canvas,
      new MouseEvent('pointerup', {
        bubbles: true,
        clientX: pos.x,
        clientY: pos.y,
        button: 0,
      }),
    );

    expect(useGraphStore.getState().selectedOid).toBe('b');
  });

  it('pans on pointer drag without selecting', () => {
    setGraphData();
    render(<GraphCanvas />);
    const canvas = screen.getByLabelText('Git graph canvas');

    fireEvent(
      canvas,
      new MouseEvent('pointerdown', { bubbles: true, clientX: 50, clientY: 50, button: 0 }),
    );
    fireEvent(
      canvas,
      new MouseEvent('pointermove', { bubbles: true, clientX: 80, clientY: 70 }),
    );
    fireEvent(
      canvas,
      new MouseEvent('pointerup', { bubbles: true, clientX: 80, clientY: 70 }),
    );

    const vp = useUiStore.getState().viewport;
    expect(vp.panX).toBe(30);
    expect(vp.panY).toBe(20);
    expect(useGraphStore.getState().selectedOid).toBeNull();
  });

  it('changes and clamps zoom on wheel', () => {
    setGraphData();
    render(<GraphCanvas />);
    const canvas = screen.getByLabelText('Git graph canvas');

    expect(useUiStore.getState().viewport).toEqual(DEFAULT_VIEWPORT);
    fireEvent.wheel(canvas, { deltaY: -100, clientX: 100, clientY: 100 });
    expect(useUiStore.getState().viewport.zoom).toBeGreaterThan(1);

    for (let i = 0; i < 100; i += 1) {
      fireEvent.wheel(canvas, { deltaY: -1000, clientX: 100, clientY: 100 });
    }
    expect(useUiStore.getState().viewport.zoom).toBe(3);

    for (let i = 0; i < 100; i += 1) {
      fireEvent.wheel(canvas, { deltaY: 1000, clientX: 100, clientY: 100 });
    }
    expect(useUiStore.getState().viewport.zoom).toBe(0.25);
  });

  it('requests more commits when the visible rows reach the end', () => {
    const loadMore = vi.fn(async () => {});
    setGraphData({ hasMore: true, loading: false, loadMore });
    render(<GraphCanvas />);

    expect(loadMore).toHaveBeenCalledTimes(1);
  });

  it('does not load more when there is none or while loading', () => {
    const loadMore = vi.fn(async () => {});
    setGraphData({ hasMore: false, loading: false, loadMore });
    const { unmount } = render(<GraphCanvas />);
    expect(loadMore).not.toHaveBeenCalled();
    unmount();

    resetGraphStore();
    resetUiStore();
    setGraphData({ hasMore: true, loading: true, loadMore });
    render(<GraphCanvas />);
    expect(loadMore).not.toHaveBeenCalled();
  });

  it('draws dirty markers and run status badges for worktrees', () => {
    setGraphData({
      worktrees: [
        {
          id: 'w1',
          repo_id: 'r1',
          path: '/tmp/repo',
          git_dir: '/tmp/repo/.git',
          is_main: true,
          locked: false,
          prunable: false,
          head: { kind: 'branch', ref_name: 'refs/heads/main', oid: 'a' },
          index_state: { staged_count: 0, conflicted_count: 0 },
          working_state: { unstaged_count: 1, untracked_count: 0, dirty: true },
          branch_checked_out: 'refs/heads/main',
        },
      ],
    });
    useRunsStore.setState({
      runs: [
        {
          id: 'run1',
          conversation_id: 'c1',
          worktree_id: 'w1',
          pid: 10,
          state: 'running',
          observation: 'full_hook',
          started_at: '2026-12-24T00:00:00.000Z',
          ended_at: null,
          exit_code: null,
        },
      ],
    });
    render(<GraphCanvas />);

    const texts = ctx.fillText.mock.calls.map((call) => String(call[0]));
    expect(texts).toContain('FH');
    const badgeFills = ctx.arc.mock.calls.filter((call) => call[2] === 4);
    expect(badgeFills.length).toBeGreaterThanOrEqual(1);
  });

  it('draws dashed conflict lane highlights when a conflict gate exists', () => {
    const conflictCommits: CommitInfo[] = [
      { ...commits[0] },
      {
        oid: 'b',
        parents: [],
        author_ts: 1,
        committer_ts: 1,
        subject: 'second commit',
        refs: ['refs/heads/feat/x'],
      },
    ];
    setGraphData({ commits: conflictCommits, lanes: [] });
    const conflictGate: MergeGate = {
      id: 'g1',
      repo_id: 'r1',
      source_ref: 'refs/heads/feat/x',
      source_oid: 'b',
      target_ref: 'refs/heads/main',
      target_oid: 'a',
      merge_base: 'a',
      strategy: 'merge_commit',
      snapshot: null,
      state: 'conflict',
      created_at: '2026-12-24T00:00:00.000Z',
      updated_at: '2026-12-24T00:00:00.000Z',
      approved_by: null,
      result_oid: null,
      failure: null,
    };
    useMergeStore.setState({ gates: [conflictGate], activeGateId: 'g1' });

    render(<GraphCanvas />);

    expect(ctx.setLineDash).toHaveBeenCalledWith([6, 4]);
    expect(ctx.setLineDash).toHaveBeenCalledWith([]);
  });

  it('does not draw conflict highlights without a conflict gate', () => {
    setGraphData();
    render(<GraphCanvas />);

    expect(ctx.setLineDash).not.toHaveBeenCalled();
  });
});
