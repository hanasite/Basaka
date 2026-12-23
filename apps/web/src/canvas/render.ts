// Canvas 2D renderer for the git graph. Draws only visible rows.

import type { ObservationLevel, RunState } from '../engine/types';
import type { GraphLayout, LayoutNode } from './types';
import {
  nodeWorldPosition,
  visibleRows,
  type CanvasMetrics,
  type Viewport,
} from './viewport';

export interface GraphTheme {
  background: string;
  laneColors: string[];
  edgeColor: string;
  textColor: string;
  mutedTextColor: string;
  selectedRingColor: string;
  dirtyDotColor: string;
  refBadgeBackground: string;
  refBadgeText: string;
  headBadgeBackground: string;
  font: string;
  /** Reserved for Phase 4 conflict dashed-lane highlighting. */
  conflictLaneColor: string;
}

export const DEFAULT_GRAPH_THEME: GraphTheme = {
  background: '#12141a',
  laneColors: [
    '#4f8cff',
    '#2f9e44',
    '#e0a000',
    '#d9534f',
    '#a855f7',
    '#06b6d4',
    '#f97316',
    '#64748b',
  ],
  edgeColor: '#4b5563',
  textColor: '#e6e8ee',
  mutedTextColor: '#9ca3af',
  selectedRingColor: '#ffffff',
  dirtyDotColor: '#e0a000',
  refBadgeBackground: '#2b3240',
  refBadgeText: '#e6e8ee',
  headBadgeBackground: '#2f9e44',
  font: '12px system-ui, sans-serif',
  conflictLaneColor: '#d9534f',
};

export const RUN_STATE_COLORS: Record<RunState, string> = {
  created: '#6b7280',
  starting: '#6b7280',
  running: '#e0a000',
  waiting_for_input: '#d9534f',
  needs_review: '#3b82f6',
  completed: '#2f9e44',
  failed: '#c92a2a',
  archived: '#6b7280',
};

export const OBSERVATION_CODES: Record<ObservationLevel, string> = {
  full_hook: 'FH',
  transcript: 'TR',
  pty_title: 'PT',
  launch_only: 'LO',
};

export interface WorktreeRunInfo {
  state: RunState;
  observation: ObservationLevel;
}

export interface ConflictHighlight {
  sourceRef: string;
  targetRef: string;
}

export interface DrawGraphArgs {
  layout: GraphLayout;
  viewport: Viewport;
  width: number;
  height: number;
  dpr: number;
  metrics: CanvasMetrics;
  theme: GraphTheme;
  runByWorktree: Record<string, WorktreeRunInfo>;
  dirtyByWorktree: Record<string, boolean>;
  selectedOid?: string | null;
  conflict?: ConflictHighlight | null;
}

function cleanRef(ref: string): string {
  return ref.startsWith('HEAD -> ') ? ref.slice('HEAD -> '.length) : ref;
}

function refMatches(ref: string, wanted: string): boolean {
  const clean = cleanRef(ref);
  return (
    clean === wanted ||
    shortRef(clean) === shortRef(wanted) ||
    shortRef(clean) === wanted
  );
}

function shortRef(ref: string): string {
  if (ref.startsWith('HEAD -> ')) {
    return `HEAD -> ${shortRef(ref.slice('HEAD -> '.length))}`;
  }
  if (ref.startsWith('refs/heads/')) {
    return ref.slice('refs/heads/'.length);
  }
  if (ref.startsWith('refs/tags/')) {
    return `tag:${ref.slice('refs/tags/'.length)}`;
  }
  if (ref.startsWith('refs/remotes/')) {
    return ref.slice('refs/remotes/'.length);
  }
  return ref;
}

function nodeBadges(node: LayoutNode): Array<{ label: string; isHead: boolean }> {
  const badges: Array<{ label: string; isHead: boolean }> = [];
  const labels = new Set<string>();
  for (const ref of node.refs) {
    const label = shortRef(ref);
    if (labels.has(label)) {
      continue;
    }
    labels.add(label);
    badges.push({ label, isHead: label === 'HEAD' || label.startsWith('HEAD -> ') });
  }
  if (node.headWorktreeIds.length > 0 && !badges.some((badge) => badge.isHead)) {
    badges.unshift({ label: 'HEAD', isHead: true });
  }
  return badges;
}

function truncateText(
  ctx: CanvasRenderingContext2D,
  text: string,
  maxWidth: number,
): string {
  if (maxWidth <= 0) {
    return '';
  }
  if (ctx.measureText(text).width <= maxWidth) {
    return text;
  }
  let low = 0;
  let high = text.length;
  while (low < high) {
    const mid = Math.ceil((low + high) / 2);
    if (ctx.measureText(`${text.slice(0, mid)}…`).width <= maxWidth) {
      low = mid;
    } else {
      high = mid - 1;
    }
  }
  return `${text.slice(0, low)}…`;
}

export function drawGraph(ctx: CanvasRenderingContext2D, args: DrawGraphArgs): void {
  const {
    layout,
    viewport,
    width,
    height,
    dpr,
    metrics,
    theme,
    runByWorktree,
    dirtyByWorktree,
    selectedOid = null,
    conflict = null,
  } = args;

  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, width, height);
  ctx.fillStyle = theme.background;
  ctx.fillRect(0, 0, width, height);

  const { start, end } = visibleRows(viewport, height, layout.rowCount, metrics);
  if (start > end) {
    return;
  }

  ctx.save();
  ctx.translate(viewport.panX, viewport.panY);
  ctx.scale(viewport.zoom, viewport.zoom);

  ctx.lineWidth = 1.5;
  ctx.strokeStyle = theme.edgeColor;
  for (const edge of layout.edges) {
    if (edge.toRow < start || edge.fromRow > end) {
      continue;
    }
    const from = nodeWorldPosition(edge.fromRow, edge.fromCol, metrics);
    const to = nodeWorldPosition(edge.toRow, edge.toCol, metrics);
    ctx.beginPath();
    ctx.moveTo(from.x, from.y);
    if (edge.fromCol === edge.toCol) {
      ctx.lineTo(to.x, to.y);
    } else {
      const midY = (from.y + to.y) / 2;
      ctx.bezierCurveTo(from.x, midY, to.x, midY, to.x, to.y);
    }
    ctx.stroke();
  }

  if (conflict) {
    const columns = new Set<number>();
    let sourceNode: LayoutNode | undefined;
    let targetNode: LayoutNode | undefined;
    for (const node of layout.nodes) {
      for (const ref of node.refs) {
        if (refMatches(ref, conflict.sourceRef)) {
          columns.add(node.col);
          sourceNode ??= node;
        }
        if (refMatches(ref, conflict.targetRef)) {
          columns.add(node.col);
          targetNode ??= node;
        }
      }
    }
    for (const lane of layout.lanes) {
      if (lane.hidden || lane.column < 0 || !lane.refName) {
        continue;
      }
      if (
        refMatches(lane.refName, conflict.sourceRef) ||
        refMatches(lane.refName, conflict.targetRef)
      ) {
        columns.add(lane.column);
      }
    }

    ctx.save();
    ctx.setLineDash([6, 4]);
    ctx.strokeStyle = theme.conflictLaneColor;
    ctx.lineWidth = 1.5;
    const topY = metrics.headerHeight + start * metrics.rowHeight;
    const bottomY = metrics.headerHeight + (end + 1) * metrics.rowHeight;
    for (const column of columns) {
      const x = column * metrics.colWidth + metrics.colWidth / 2;
      ctx.beginPath();
      ctx.moveTo(x, topY);
      ctx.lineTo(x, bottomY);
      ctx.stroke();
    }
    if (sourceNode && targetNode) {
      const from = nodeWorldPosition(sourceNode.row, sourceNode.col, metrics);
      const to = nodeWorldPosition(targetNode.row, targetNode.col, metrics);
      ctx.beginPath();
      ctx.moveTo(from.x, from.y);
      ctx.lineTo(to.x, to.y);
      ctx.stroke();
    }
    ctx.setLineDash([]);
    ctx.restore();
  }

  ctx.font = theme.font;
  ctx.textBaseline = 'middle';
  ctx.textAlign = 'left';

  const labelX = (layout.maxColumn + 1) * metrics.colWidth + metrics.laneGap;
  const worldWidth = width / viewport.zoom;

  for (const node of layout.nodes) {
    if (node.row < start || node.row > end) {
      continue;
    }
    const center = nodeWorldPosition(node.row, node.col, metrics);
    const laneColor = theme.laneColors[node.col % theme.laneColors.length];

    ctx.beginPath();
    ctx.arc(center.x, center.y, metrics.nodeRadius, 0, Math.PI * 2);
    ctx.fillStyle = laneColor;
    ctx.fill();

    if (node.oid === selectedOid) {
      ctx.beginPath();
      ctx.arc(center.x, center.y, metrics.nodeRadius + 3, 0, Math.PI * 2);
      ctx.strokeStyle = theme.selectedRingColor;
      ctx.lineWidth = 2;
      ctx.stroke();
      ctx.lineWidth = 1.5;
    }

    let cursorX = labelX;
    for (const badge of nodeBadges(node)) {
      const badgeWidth = ctx.measureText(badge.label).width + 10;
      ctx.fillStyle = badge.isHead ? theme.headBadgeBackground : theme.refBadgeBackground;
      ctx.fillRect(cursorX, center.y - 8, badgeWidth, 16);
      ctx.fillStyle = theme.refBadgeText;
      ctx.fillText(badge.label, cursorX + 5, center.y);
      cursorX += badgeWidth + 4;
    }

    const subjectX = cursorX + (cursorX > labelX ? 4 : 0);
    const availableWidth = Math.max(40, worldWidth - subjectX - 8);
    ctx.fillStyle = theme.textColor;
    ctx.fillText(truncateText(ctx, node.commit.subject, availableWidth), subjectX, center.y);

    const worktreeId = node.headWorktreeIds[0];
    if (worktreeId) {
      if (dirtyByWorktree[worktreeId]) {
        ctx.beginPath();
        ctx.arc(center.x - metrics.nodeRadius - 5, center.y, 3, 0, Math.PI * 2);
        ctx.fillStyle = theme.dirtyDotColor;
        ctx.fill();
      }
      const run = runByWorktree[worktreeId];
      if (run) {
        ctx.beginPath();
        ctx.arc(center.x + metrics.nodeRadius + 6, center.y, 4, 0, Math.PI * 2);
        ctx.fillStyle = RUN_STATE_COLORS[run.state] ?? '#6b7280';
        ctx.fill();

        const previousFont = ctx.font;
        ctx.font = theme.font.replace(/^\d+px/, '10px');
        ctx.fillStyle = theme.mutedTextColor;
        const code = OBSERVATION_CODES[run.observation] ?? 'LO';
        ctx.fillText(code, center.x + metrics.nodeRadius + 12, center.y);
        ctx.font = previousFont;
      }
    }
  }

  ctx.restore();
}
