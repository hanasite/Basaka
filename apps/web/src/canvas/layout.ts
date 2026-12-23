// Pure canvas layout and lane derivation (no DOM, no bridge imports).
// `deriveLanes` mirrors `crates/basaka-core/src/lane.rs`; `computeLayout`
// assigns columns for newest-first commits as returned by `graph.page`.

import type {
  Lane,
  LaneDisplay,
  LaneDisplayConfig,
  RefEntry,
  WorktreeInfo,
} from '../engine/types';
import type {
  GraphEdge,
  GraphLayout,
  LayoutInput,
  LayoutLane,
  LayoutNode,
} from './types';

const LANE_COLOR_COUNT = 8;

function defaultDisplay(): LaneDisplay {
  return { title: null, color: null, order: null, hidden: false };
}

function worktreeBranch(wt: WorktreeInfo): string | null {
  if (wt.branch_checked_out != null) {
    return wt.branch_checked_out;
  }
  if (wt.head.kind === 'branch' || wt.head.kind === 'unborn') {
    return wt.head.ref_name;
  }
  return null;
}

function worktreeTip(wt: WorktreeInfo): string | null {
  return wt.head.kind === 'unborn' ? null : wt.head.oid;
}

function compareRefs(a: RefEntry, b: RefEntry): number {
  if (a.name !== b.name) {
    return a.name < b.name ? -1 : 1;
  }
  if (a.target_oid !== b.target_oid) {
    return a.target_oid < b.target_oid ? -1 : 1;
  }
  return 0;
}

export function deriveLanes(
  repoId: string,
  worktrees: WorktreeInfo[],
  refs: RefEntry[],
  configs: LaneDisplayConfig[],
): Lane[] {
  const configByKey = new Map<string, LaneDisplayConfig>();
  for (const config of configs) {
    configByKey.set(config.key, config);
  }

  const seenKeys = new Set<string>();
  const checkedOut = new Set<string>();
  const lanes: Lane[] = [];

  for (const wt of worktrees) {
    const branch = worktreeBranch(wt);
    let key: string;
    let refName: string | null;
    if (branch != null) {
      checkedOut.add(branch);
      key = `wt:${wt.id}+ref:${branch}`;
      refName = branch;
    } else {
      key = `wt:${wt.id}`;
      refName = null;
    }
    if (seenKeys.has(key)) {
      continue;
    }
    seenKeys.add(key);
    lanes.push({
      key,
      repo_id: repoId,
      ref_name: refName,
      worktree_id: wt.id,
      tip_oid: worktreeTip(wt),
      display: defaultDisplay(),
    });
  }

  const branchEntries = refs
    .filter((entry) => entry.kind === 'branch' && !checkedOut.has(entry.name))
    .sort(compareRefs);
  for (const entry of branchEntries) {
    const key = `ref:${entry.name}`;
    if (seenKeys.has(key)) {
      continue;
    }
    seenKeys.add(key);
    lanes.push({
      key,
      repo_id: repoId,
      ref_name: entry.name,
      worktree_id: null,
      tip_oid: entry.target_oid,
      display: defaultDisplay(),
    });
  }

  for (const lane of lanes) {
    const config = configByKey.get(lane.key);
    if (config) {
      lane.display = {
        title: config.title ?? null,
        color: config.color ?? null,
        order: config.order ?? null,
        hidden: config.hidden ?? false,
      };
    }
  }

  lanes.sort((a, b) => (a.display.order ?? Number.MAX_SAFE_INTEGER) - (b.display.order ?? Number.MAX_SAFE_INTEGER));
  return lanes;
}

interface ActiveTip {
  oid: string;
  column: number;
}

export function computeLayout(input: LayoutInput): GraphLayout {
  const { commits } = input;
  const active: ActiveTip[] = [];
  const nodes: LayoutNode[] = [];

  const usedColumns = (): Set<number> => new Set(active.map((tip) => tip.column));
  const lowestFreeColumn = (): number => {
    const used = usedColumns();
    let column = 0;
    while (used.has(column)) {
      column += 1;
    }
    return column;
  };

  for (let row = 0; row < commits.length; row += 1) {
    const commit = commits[row];
    const matching = active.filter((tip) => tip.oid === commit.oid);
    let column: number;
    if (matching.length > 0) {
      column = Math.min(...matching.map((tip) => tip.column));
      for (let i = active.length - 1; i >= 0; i -= 1) {
        if (active[i].oid === commit.oid) {
          active.splice(i, 1);
        }
      }
    } else {
      column = lowestFreeColumn();
    }

    nodes.push({
      oid: commit.oid,
      row,
      col: column,
      commit,
      refs: [...commit.refs],
      headWorktreeIds: [],
    });

    commit.parents.forEach((parent, index) => {
      if (active.some((tip) => tip.oid === parent)) {
        return;
      }
      const parentColumn = index === 0 ? column : lowestFreeColumn();
      active.push({ oid: parent, column: parentColumn });
    });
  }

  const nodesByOid: Record<string, LayoutNode> = {};
  for (const node of nodes) {
    if (!(node.oid in nodesByOid)) {
      nodesByOid[node.oid] = node;
    }
  }

  const lanes: LayoutLane[] = input.lanes.map((lane, index) => {
    const tipNode = lane.tip_oid != null ? nodesByOid[lane.tip_oid] : undefined;
    const hidden = lane.display.hidden || !tipNode;
    const layoutLane: LayoutLane = {
      key: lane.key,
      column: hidden || !tipNode ? -1 : tipNode.col,
      colorIndex: index % LANE_COLOR_COUNT,
      hidden,
    };
    if (lane.ref_name != null) {
      layoutLane.refName = lane.ref_name;
    }
    if (lane.worktree_id != null) {
      layoutLane.worktreeId = lane.worktree_id;
    }
    if (lane.display.title != null) {
      layoutLane.title = lane.display.title;
    }
    return layoutLane;
  });

  for (const lane of input.lanes) {
    if (lane.worktree_id == null || lane.tip_oid == null) {
      continue;
    }
    const node = nodesByOid[lane.tip_oid];
    if (node && !node.headWorktreeIds.includes(lane.worktree_id)) {
      node.headWorktreeIds.push(lane.worktree_id);
    }
  }

  const edges: GraphEdge[] = [];
  for (const node of nodes) {
    for (const parent of node.commit.parents) {
      const parentNode = nodesByOid[parent];
      if (!parentNode) {
        continue;
      }
      edges.push({
        fromOid: node.oid,
        toOid: parent,
        fromRow: node.row,
        toRow: parentNode.row,
        fromCol: node.col,
        toCol: parentNode.col,
      });
    }
  }

  let maxColumn = 0;
  for (const node of nodes) {
    if (node.col > maxColumn) {
      maxColumn = node.col;
    }
  }

  return {
    nodes,
    nodesByOid,
    lanes,
    edges,
    maxColumn,
    rowCount: nodes.length,
  };
}

export function layoutFor(state: LayoutInput): GraphLayout {
  return computeLayout(state);
}
