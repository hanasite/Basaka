// Pure viewport math for the git graph canvas.

import type { GraphLayout } from './types';

export interface Viewport {
  panX: number;
  panY: number;
  zoom: number;
}

export interface CanvasMetrics {
  rowHeight: number;
  colWidth: number;
  laneGap: number;
  nodeRadius: number;
  headerHeight: number;
  labelWidth: number;
}

export const MIN_ZOOM = 0.25;
export const MAX_ZOOM = 3;

export const DEFAULT_VIEWPORT: Viewport = { panX: 0, panY: 0, zoom: 1 };

export const DEFAULT_METRICS: CanvasMetrics = {
  rowHeight: 34,
  colWidth: 26,
  laneGap: 8,
  nodeRadius: 5,
  headerHeight: 44,
  labelWidth: 300,
};

export interface Point {
  x: number;
  y: number;
}

export function clampZoom(zoom: number): number {
  return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, zoom));
}

export function worldToScreen(vp: Viewport, x: number, y: number): Point {
  return { x: x * vp.zoom + vp.panX, y: y * vp.zoom + vp.panY };
}

export function screenToWorld(vp: Viewport, x: number, y: number): Point {
  return { x: (x - vp.panX) / vp.zoom, y: (y - vp.panY) / vp.zoom };
}

export function zoomAt(vp: Viewport, x: number, y: number, factor: number): Viewport {
  const world = screenToWorld(vp, x, y);
  const zoom = clampZoom(vp.zoom * factor);
  return {
    zoom,
    panX: x - world.x * zoom,
    panY: y - world.y * zoom,
  };
}

export function nodeWorldPosition(row: number, col: number, metrics: CanvasMetrics): Point {
  return {
    x: col * metrics.colWidth + metrics.colWidth / 2,
    y: metrics.headerHeight + row * metrics.rowHeight + metrics.rowHeight / 2,
  };
}

export function visibleRows(
  vp: Viewport,
  viewportHeight: number,
  rowCount: number,
  metrics: CanvasMetrics,
  overscan = 3,
): { start: number; end: number } {
  if (rowCount <= 0) {
    return { start: 0, end: -1 };
  }
  const contentTop = (0 - vp.panY) / vp.zoom - metrics.headerHeight;
  const contentBottom = (viewportHeight - vp.panY) / vp.zoom - metrics.headerHeight;
  let start = Math.floor(contentTop / metrics.rowHeight);
  let end = Math.ceil(contentBottom / metrics.rowHeight) - 1;
  if (end < 0 || start > rowCount - 1) {
    return { start: 0, end: -1 };
  }
  start = Math.max(0, start - overscan);
  end = Math.min(rowCount - 1, end + overscan);
  return { start, end };
}

export function hitTestNode(
  layout: GraphLayout,
  vp: Viewport,
  x: number,
  y: number,
  metrics: CanvasMetrics,
): string | null {
  const world = screenToWorld(vp, x, y);
  const threshold = metrics.nodeRadius + 2;
  let bestOid: string | null = null;
  let bestDistance = Number.POSITIVE_INFINITY;
  for (const node of layout.nodes) {
    const pos = nodeWorldPosition(node.row, node.col, metrics);
    const distance = Math.hypot(world.x - pos.x, world.y - pos.y);
    if (distance <= threshold && distance < bestDistance) {
      bestDistance = distance;
      bestOid = node.oid;
    }
  }
  return bestOid;
}
