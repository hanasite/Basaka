import { describe, expect, it } from 'vitest';
import { computeLayout, deriveLanes, layoutFor } from './layout';
import type { GraphEdge, GraphLayout, LayoutInput, LayoutNode } from './types';
import type {
  CommitInfo,
  Lane,
  LaneDisplayConfig,
  RefEntry,
  WorktreeInfo,
} from '../engine/types';

function wt(
  id: string,
  head:
    | { kind: 'branch'; ref_name: string; oid: string }
    | { kind: 'detached'; oid: string }
    | { kind: 'unborn'; ref_name: string },
  branchCheckedOut: string | null = head.kind === 'detached' ? null : head.ref_name,
): WorktreeInfo {
  return {
    id,
    repo_id: 'r_test',
    path: `/tmp/${id}`,
    git_dir: `/tmp/${id}/.git`,
    is_main: id === 'w_main',
    locked: false,
    prunable: false,
    head,
    index_state: { staged_count: 0, conflicted_count: 0 },
    working_state: { unstaged_count: 0, untracked_count: 0, dirty: false },
    branch_checked_out: branchCheckedOut,
  };
}

function branchRef(name: string, oid: string): RefEntry {
  return { name, kind: 'branch', target_oid: oid, peeled_oid: null };
}

function tagRef(name: string, oid: string): RefEntry {
  return { name, kind: 'tag', target_oid: oid, peeled_oid: null };
}

function remoteRef(name: string, oid: string): RefEntry {
  return { name, kind: 'remote', target_oid: oid, peeled_oid: null };
}

function commit(oid: string, parents: string[], refs: string[] = [], ts = 0): CommitInfo {
  return {
    oid,
    parents,
    author_ts: ts,
    committer_ts: ts,
    subject: `commit ${oid}`,
    refs,
  };
}

function lane(key: string, tip: string | null, overrides: Partial<Lane> = {}): Lane {
  return {
    key,
    repo_id: 'r_test',
    ref_name: null,
    worktree_id: null,
    tip_oid: tip,
    display: { title: null, color: null, order: null, hidden: false },
    ...overrides,
  };
}

function nodeAt(layout: GraphLayout, oid: string): LayoutNode {
  const node = layout.nodesByOid[oid];
  if (!node) {
    throw new Error(`missing node ${oid}`);
  }
  return node;
}

function edgeKey(edge: GraphEdge): string {
  return `${edge.fromOid}->${edge.toOid}@${edge.fromRow}:${edge.fromCol}->${edge.toRow}:${edge.toCol}`;
}

describe('deriveLanes', () => {
  it('derives worktree lanes in worktree order with combined keys', () => {
    const worktrees = [
      wt('w_main', { kind: 'branch', ref_name: 'refs/heads/main', oid: 'aaa' }),
      wt('w_feat', { kind: 'branch', ref_name: 'refs/heads/feat', oid: 'bbb' }),
    ];
    const refs = [
      branchRef('refs/heads/main', 'aaa'),
      branchRef('refs/heads/feat', 'bbb'),
      branchRef('refs/heads/other', 'ccc'),
      tagRef('refs/tags/v1', 'ddd'),
      remoteRef('refs/remotes/origin/main', 'eee'),
    ];

    const lanes = deriveLanes('r_repo', worktrees, refs, []);

    expect(lanes.map((l) => l.key)).toEqual([
      'wt:w_main+ref:refs/heads/main',
      'wt:w_feat+ref:refs/heads/feat',
      'ref:refs/heads/other',
    ]);
    expect(lanes.every((l) => l.repo_id === 'r_repo')).toBe(true);
    expect(lanes[0]).toMatchObject({
      ref_name: 'refs/heads/main',
      worktree_id: 'w_main',
      tip_oid: 'aaa',
      display: { title: null, color: null, order: null, hidden: false },
    });
    expect(lanes[1]).toMatchObject({
      ref_name: 'refs/heads/feat',
      worktree_id: 'w_feat',
      tip_oid: 'bbb',
    });
    expect(lanes[2]).toMatchObject({
      ref_name: 'refs/heads/other',
      worktree_id: null,
      tip_oid: 'ccc',
    });
  });

  it('sorts unchecked-out branches by name and ignores tags/remotes', () => {
    const worktrees = [
      wt('w1', { kind: 'branch', ref_name: 'refs/heads/main', oid: 'aaa' }),
    ];
    const refs = [
      branchRef('refs/heads/main', 'aaa'),
      branchRef('refs/heads/zeta', 'ccc'),
      branchRef('refs/heads/alpha', 'bbb'),
      tagRef('refs/tags/v1', 'ddd'),
      remoteRef('refs/remotes/origin/main', 'eee'),
    ];

    const lanes = deriveLanes('r_test', worktrees, refs, []);

    expect(lanes.map((l) => l.key)).toEqual([
      'wt:w1+ref:refs/heads/main',
      'ref:refs/heads/alpha',
      'ref:refs/heads/zeta',
    ]);
  });

  it('gives detached worktrees a plain lane and unborn worktrees no tip', () => {
    const worktrees = [
      wt('w_det', { kind: 'detached', oid: 'bbb' }, null),
      wt('w_unborn', { kind: 'unborn', ref_name: 'refs/heads/main' }),
    ];

    const lanes = deriveLanes('r_test', worktrees, [], []);

    expect(lanes).toHaveLength(2);
    expect(lanes[0]).toMatchObject({
      key: 'wt:w_det',
      ref_name: null,
      worktree_id: 'w_det',
      tip_oid: 'bbb',
    });
    expect(lanes[1]).toMatchObject({
      key: 'wt:w_unborn+ref:refs/heads/main',
      ref_name: 'refs/heads/main',
      worktree_id: 'w_unborn',
      tip_oid: null,
    });
  });

  it('applies display overrides and orders configured lanes first ascending', () => {
    const worktrees = [
      wt('w1', { kind: 'branch', ref_name: 'refs/heads/main', oid: '1' }),
      wt('w2', { kind: 'detached', oid: '2' }, null),
    ];
    const refs = [branchRef('refs/heads/other', '3')];
    const configs: LaneDisplayConfig[] = [
      {
        key: 'wt:w1+ref:refs/heads/main',
        title: 'Main',
        color: '#ff0000',
        order: 5,
        hidden: false,
      },
      { key: 'wt:w2', color: '#00ff00', order: 1, hidden: true },
    ];

    const lanes = deriveLanes('r_test', worktrees, refs, configs);

    expect(lanes.map((l) => l.key)).toEqual([
      'wt:w2',
      'wt:w1+ref:refs/heads/main',
      'ref:refs/heads/other',
    ]);
    expect(lanes[0].display).toEqual({
      title: null,
      color: '#00ff00',
      order: 1,
      hidden: true,
    });
    expect(lanes[1].display).toEqual({
      title: 'Main',
      color: '#ff0000',
      order: 5,
      hidden: false,
    });
    expect(lanes[2].display).toEqual({
      title: null,
      color: null,
      order: null,
      hidden: false,
    });
  });

  it('is independent of branch input order and ignores duplicate worktree keys', () => {
    const refsA = [branchRef('refs/heads/b', '2'), branchRef('refs/heads/a', '1')];
    const refsB = [branchRef('refs/heads/a', '1'), branchRef('refs/heads/b', '2')];
    expect(deriveLanes('r', [], refsA, [])).toEqual(deriveLanes('r', [], refsB, []));

    const dupes = [
      wt('w1', { kind: 'branch', ref_name: 'refs/heads/main', oid: '1' }),
      wt('w1', { kind: 'branch', ref_name: 'refs/heads/main', oid: '1' }),
    ];
    expect(deriveLanes('r', dupes, [], [])).toHaveLength(1);
  });
});

describe('computeLayout', () => {
  it('lays out a linear history in one column', () => {
    const commits = [commit('a', ['b']), commit('b', ['c']), commit('c', [])];
    const layout = computeLayout({ commits, refs: [], worktrees: [], lanes: [] });

    expect(layout.rowCount).toBe(3);
    expect(layout.nodes).toHaveLength(3);
    expect(layout.maxColumn).toBe(0);
    expect(layout.nodes.map((n) => [n.oid, n.row, n.col])).toEqual([
      ['a', 0, 0],
      ['b', 1, 0],
      ['c', 2, 0],
    ]);
    expect(layout.edges.map(edgeKey)).toEqual([
      'a->b@0:0->1:0',
      'b->c@1:0->2:0',
    ]);
  });

  it('lays out a fork in two columns with edges converging at the root', () => {
    const commits = [
      commit('m2', ['m1']),
      commit('f1', ['root']),
      commit('m1', ['root']),
      commit('root', []),
    ];
    const layout = computeLayout({ commits, refs: [], worktrees: [], lanes: [] });

    expect(nodeAt(layout, 'm2')).toMatchObject({ row: 0, col: 0 });
    expect(nodeAt(layout, 'f1')).toMatchObject({ row: 1, col: 1 });
    expect(nodeAt(layout, 'm1')).toMatchObject({ row: 2, col: 0 });
    expect(nodeAt(layout, 'root')).toMatchObject({ row: 3, col: 1 });
    expect(layout.maxColumn).toBe(1);
    expect(layout.edges).toHaveLength(3);
    expect(nodeAt(layout, 'root').col).toBe(nodeAt(layout, 'f1').col);
  });

  it('gives a merge commit edges to two distinct parent columns', () => {
    const commits = [
      commit('M', ['m1', 'f1']),
      commit('f1', ['f0']),
      commit('m1', ['root']),
      commit('f0', ['root']),
      commit('root', []),
    ];
    const layout = computeLayout({ commits, refs: [], worktrees: [], lanes: [] });

    expect(nodeAt(layout, 'M')).toMatchObject({ row: 0, col: 0 });
    expect(nodeAt(layout, 'f1')).toMatchObject({ row: 1, col: 1 });
    expect(nodeAt(layout, 'm1')).toMatchObject({ row: 2, col: 0 });
    expect(nodeAt(layout, 'f0')).toMatchObject({ row: 3, col: 1 });

    const mergeEdges = layout.edges.filter((e) => e.fromOid === 'M');
    expect(mergeEdges).toHaveLength(2);
    expect(new Set(mergeEdges.map((e) => e.toCol)).size).toBe(2);
    expect(mergeEdges.map((e) => e.toOid).sort()).toEqual(['f1', 'm1']);
    expect(mergeEdges.every((e) => e.fromRow === 0 && e.fromCol === 0)).toBe(true);
    expect(layout.edges).toHaveLength(5);
  });

  it('omits edges for parents outside the loaded page', () => {
    const commits = [commit('a', ['b', 'outside']), commit('b', [])];
    const layout = computeLayout({ commits, refs: [], worktrees: [], lanes: [] });

    expect(layout.edges).toHaveLength(1);
    expect(layout.edges[0]).toMatchObject({ fromOid: 'a', toOid: 'b' });
    expect(layout.nodes.every((n) => n.row >= 0 && n.col >= 0)).toBe(true);
  });

  it('maps lanes to node columns and hides lanes without a loaded tip', () => {
    const commits = [
      commit('m2', ['m1'], ['HEAD -> refs/heads/main']),
      commit('f1', ['m1'], ['refs/heads/feat']),
      commit('m1', []),
    ];
    const worktrees = [
      wt('w_main', { kind: 'branch', ref_name: 'refs/heads/main', oid: 'm2' }),
      wt('w_feat', { kind: 'branch', ref_name: 'refs/heads/feat', oid: 'f1' }),
    ];
    const lanes = deriveLanes('r_repo', worktrees, [], [
      { key: 'wt:w_feat+ref:refs/heads/feat', hidden: true },
    ]);
    const layout = computeLayout({ commits, refs: [], worktrees, lanes });

    expect(nodeAt(layout, 'm2')).toMatchObject({ col: 0 });
    expect(nodeAt(layout, 'f1')).toMatchObject({ col: 1 });
    // m2 is the first parent of both tips: f1's lane still shows at its tip.
    expect(layout.lanes).toHaveLength(2);
    expect(layout.lanes[0]).toEqual({
      key: 'wt:w_main+ref:refs/heads/main',
      column: 0,
      refName: 'refs/heads/main',
      worktreeId: 'w_main',
      colorIndex: 0,
      hidden: false,
      title: undefined,
    });
    expect(layout.lanes[1]).toEqual({
      key: 'wt:w_feat+ref:refs/heads/feat',
      column: -1,
      refName: 'refs/heads/feat',
      worktreeId: 'w_feat',
      colorIndex: 1,
      hidden: true,
      title: undefined,
    });
    expect(nodeAt(layout, 'm2').headWorktreeIds).toEqual(['w_main']);
    expect(nodeAt(layout, 'f1').headWorktreeIds).toEqual(['w_feat']);
    expect(nodeAt(layout, 'm2').refs).toEqual(['HEAD -> refs/heads/main']);
  });

  it('marks lanes whose tip is not in the loaded page as hidden with column -1', () => {
    const commits = [commit('a', [])];
    const lanes: Lane[] = [
      lane('ref:refs/heads/gone', 'not-loaded', {
        ref_name: 'refs/heads/gone',
      }),
      lane('wt:w1', 'a', {
        worktree_id: 'w1',
        display: { title: 'Worktree', color: null, order: null, hidden: false },
      }),
      lane('wt:w2', 'a', {
        worktree_id: 'w2',
        display: { title: null, color: null, order: null, hidden: true },
      }),
    ];

    const layout = computeLayout({ commits, refs: [], worktrees: [], lanes });

    expect(layout.lanes.map((l) => [l.key, l.column, l.hidden, l.colorIndex])).toEqual([
      ['ref:refs/heads/gone', -1, true, 0],
      ['wt:w1', 0, false, 1],
      ['wt:w2', -1, true, 2],
    ]);
    expect(layout.lanes[1].title).toBe('Worktree');
    expect(nodeAt(layout, 'a').headWorktreeIds).toEqual(['w1', 'w2']);
  });

  it('handles two worktrees sharing the same tip commit', () => {
    const commits = [commit('a', [])];
    const worktrees = [
      wt('w_main', { kind: 'branch', ref_name: 'refs/heads/main', oid: 'a' }),
      wt('w_det', { kind: 'detached', oid: 'a' }, null),
    ];
    const lanes = deriveLanes('r_repo', worktrees, [], []);
    const layout = computeLayout({ commits, refs: [], worktrees, lanes });

    expect(layout.lanes).toHaveLength(2);
    expect(layout.lanes[0]).toMatchObject({ key: 'wt:w_main+ref:refs/heads/main', column: 0 });
    expect(layout.lanes[1]).toMatchObject({ key: 'wt:w_det', column: 0 });
    expect(nodeAt(layout, 'a').headWorktreeIds).toEqual(['w_main', 'w_det']);
    expect(layout.nodes).toHaveLength(1);
  });

  it('builds colorIndex as lane index mod 8', () => {
    const commits = [commit('a', [])];
    const lanes: Lane[] = Array.from({ length: 10 }, (_, i) =>
      lane(`ref:refs/heads/b${i}`, 'a', { ref_name: `refs/heads/b${i}` }),
    );
    const layout = computeLayout({ commits, refs: [], worktrees: [], lanes });

    expect(layout.lanes.map((l) => l.colorIndex)).toEqual([0, 1, 2, 3, 4, 5, 6, 7, 0, 1]);
  });

  it('handles an empty graph', () => {
    const layout = computeLayout({ commits: [], refs: [], worktrees: [], lanes: [] });
    expect(layout).toEqual({
      nodes: [],
      nodesByOid: {},
      lanes: [],
      edges: [],
      maxColumn: 0,
      rowCount: 0,
    });
  });

  it('lays out a 1000-commit graph with branches quickly and within bounds', () => {
    const mainCount = 600;
    const branchCount = 4;
    const branchLen = 100;
    const oldest = 1_700_000_000;
    const commits: CommitInfo[] = [];
    for (let i = 0; i < mainCount; i += 1) {
      const parents = i === 0 ? [] : [`m${i - 1}`];
      commits.push(commit(`m${i}`, parents, [], oldest + i));
    }
    for (let b = 0; b < branchCount; b += 1) {
      const forkAt = 100 * (b + 1);
      for (let j = 1; j <= branchLen; j += 1) {
        const parents = j === 1 ? [`m${forkAt}`] : [`b${b}_${j - 1}`];
        commits.push(
          commit(`b${b}_${j}`, parents, [], oldest + mainCount + b * branchLen + j),
        );
      }
    }
    const newestFirst = [...commits].sort((a, b) => b.committer_ts - a.committer_ts);
    expect(newestFirst).toHaveLength(1000);

    const started = performance.now();
    const layout = computeLayout({ commits: newestFirst, refs: [], worktrees: [], lanes: [] });
    const elapsed = performance.now() - started;

    expect(layout.nodes).toHaveLength(1000);
    expect(Object.keys(layout.nodesByOid)).toHaveLength(1000);
    expect(layout.rowCount).toBe(1000);
    expect(elapsed).toBeLessThan(500);

    const rowToOid = new Set(layout.nodes.map((n) => `${n.row}:${n.oid}`));
    expect(rowToOid.size).toBe(1000);
    for (const edge of layout.edges) {
      expect(edge.fromRow).toBeGreaterThanOrEqual(0);
      expect(edge.fromRow).toBeLessThan(1000);
      expect(edge.toRow).toBeGreaterThanOrEqual(0);
      expect(edge.toRow).toBeLessThan(1000);
      expect(edge.fromCol).toBeGreaterThanOrEqual(0);
      expect(edge.fromCol).toBeLessThanOrEqual(layout.maxColumn);
      expect(edge.toCol).toBeGreaterThanOrEqual(0);
      expect(edge.toCol).toBeLessThanOrEqual(layout.maxColumn);
    }
    for (const node of layout.nodes) {
      expect(node.row).toBeGreaterThanOrEqual(0);
      expect(node.col).toBeGreaterThanOrEqual(0);
      expect(node.col).toBeLessThanOrEqual(layout.maxColumn);
    }
    // Every node except the root has an incoming edge from a child in the page
    // unless it is a branch tip; edges = commits - roots (1).
    expect(layout.edges).toHaveLength(999);
  });
});

describe('layoutFor', () => {
  it('delegates to computeLayout with the store slice', () => {
    const input: LayoutInput = {
      commits: [commit('a', ['b']), commit('b', [])],
      refs: [],
      worktrees: [],
      lanes: [],
      selectedOid: 'a',
    };
    expect(layoutFor(input)).toEqual(computeLayout(input));
  });
});
