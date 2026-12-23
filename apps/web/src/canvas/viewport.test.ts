import { describe, expect, it } from 'vitest';
import {
  DEFAULT_METRICS,
  DEFAULT_VIEWPORT,
  MAX_ZOOM,
  MIN_ZOOM,
  hitTestNode,
  nodeWorldPosition,
  screenToWorld,
  visibleRows,
  worldToScreen,
  zoomAt,
} from './viewport';
import type { Viewport } from './viewport';
import { computeLayout } from './layout';

describe('screenToWorld / worldToScreen', () => {
  it('are inverses of each other', () => {
    const vp: Viewport = { panX: 40, panY: -25, zoom: 1.5 };
    const screen = worldToScreen(vp, 120, 80);
    const world = screenToWorld(vp, screen.x, screen.y);

    expect(world.x).toBeCloseTo(120, 10);
    expect(world.y).toBeCloseTo(80, 10);
  });

  it('apply pan and zoom', () => {
    const vp: Viewport = { panX: 10, panY: 20, zoom: 2 };
    expect(worldToScreen(vp, 5, 7)).toEqual({ x: 20, y: 34 });
    expect(screenToWorld(vp, 20, 34)).toEqual({ x: 5, y: 7 });
  });
});

describe('zoomAt', () => {
  it('keeps the world point under the cursor fixed', () => {
    const vp: Viewport = { panX: 20, panY: -10, zoom: 1.5 };
    const cursor = { x: 300, y: 200 };
    const worldBefore = screenToWorld(vp, cursor.x, cursor.y);

    const next = zoomAt(vp, cursor.x, cursor.y, 1.2);
    const worldAfter = screenToWorld(next, cursor.x, cursor.y);

    expect(next.zoom).toBeCloseTo(1.8, 10);
    expect(worldAfter.x).toBeCloseTo(worldBefore.x, 10);
    expect(worldAfter.y).toBeCloseTo(worldBefore.y, 10);
    expect(worldToScreen(next, worldBefore.x, worldBefore.y)).toEqual(
      expect.objectContaining({ x: expect.closeTo(cursor.x, 8), y: expect.closeTo(cursor.y, 8) }),
    );
  });

  it('clamps zoom to [0.25, 3] while keeping the cursor point fixed', () => {
    const vp: Viewport = { panX: 0, panY: 0, zoom: 1 };

    const zoomedIn = zoomAt(vp, 100, 50, 10);
    expect(zoomedIn.zoom).toBe(MAX_ZOOM);
    expect(MAX_ZOOM).toBe(3);
    expect(worldToScreen(zoomedIn, screenToWorld(vp, 100, 50).x, screenToWorld(vp, 100, 50).y)).toEqual(
      expect.objectContaining({ x: expect.closeTo(100, 8), y: expect.closeTo(50, 8) }),
    );

    const alreadyMax = zoomAt({ ...vp, zoom: MAX_ZOOM }, 100, 50, 1.5);
    expect(alreadyMax.zoom).toBe(MAX_ZOOM);

    const zoomedOut = zoomAt(vp, 100, 50, 0.01);
    expect(zoomedOut.zoom).toBe(MIN_ZOOM);
    expect(MIN_ZOOM).toBe(0.25);

    const alreadyMin = zoomAt({ ...vp, zoom: MIN_ZOOM }, 100, 50, 0.5);
    expect(alreadyMin.zoom).toBe(MIN_ZOOM);
  });

  it('does not mutate the input viewport', () => {
    const vp: Viewport = { panX: 1, panY: 2, zoom: 1 };
    zoomAt(vp, 10, 10, 2);
    expect(vp).toEqual({ panX: 1, panY: 2, zoom: 1 });
  });
});

describe('visibleRows', () => {
  it('returns only visible rows plus overscan for 1000 rows in a 500px viewport', () => {
    const result = visibleRows(DEFAULT_VIEWPORT, 500, 1000, DEFAULT_METRICS, 3);

    expect(result.start).toBe(0);
    expect(result.end).toBe(16);
    expect(result.end - result.start).toBeLessThan(25);
    for (let row = result.start; row <= result.end; row += 1) {
      expect(row).toBeGreaterThanOrEqual(0);
      expect(row).toBeLessThan(1000);
    }
  });

  it('follows panning down the list', () => {
    const vp: Viewport = { panX: 0, panY: -1000, zoom: 1 };
    const result = visibleRows(vp, 500, 1000, DEFAULT_METRICS, 3);

    expect(result.start).toBe(25);
    expect(result.end).toBe(45);
  });

  it('accounts for zoom', () => {
    const vp: Viewport = { panX: 0, panY: 0, zoom: 2 };
    const result = visibleRows(vp, 500, 1000, DEFAULT_METRICS, 3);

    expect(result.start).toBe(0);
    expect(result.end).toBe(9);
  });

  it('clamps to rowCount and handles empty layouts', () => {
    const vp: Viewport = { panX: 0, panY: -100_000, zoom: 1 };
    expect(visibleRows(vp, 500, 10, DEFAULT_METRICS, 3)).toEqual({ start: 0, end: -1 });
    expect(visibleRows(DEFAULT_VIEWPORT, 500, 0, DEFAULT_METRICS, 3)).toEqual({ start: 0, end: -1 });

    const nearEnd = visibleRows({ panX: 0, panY: -44 - 999 * 34, zoom: 1 }, 500, 1000, DEFAULT_METRICS, 3);
    expect(nearEnd).toEqual({ start: 996, end: 999 });
  });

  it('uses the default overscan of 3', () => {
    const withoutOverscan = visibleRows(DEFAULT_VIEWPORT, 500, 1000, DEFAULT_METRICS, 0);
    const withDefault = visibleRows(DEFAULT_VIEWPORT, 500, 1000, DEFAULT_METRICS);
    expect(withoutOverscan).toEqual({ start: 0, end: 13 });
    expect(withDefault).toEqual({ start: 0, end: 16 });
  });
});

describe('hitTestNode', () => {
  const commits = [
    { oid: 'a', parents: ['b'], author_ts: 2, committer_ts: 2, subject: 'a', refs: [] },
    { oid: 'b', parents: [], author_ts: 1, committer_ts: 1, subject: 'b', refs: [] },
  ];
  const layout = computeLayout({ commits, refs: [], worktrees: [], lanes: [] });

  it('finds the node at its screen position', () => {
    const vp: Viewport = { panX: 30, panY: -20, zoom: 1.25 };
    for (const node of layout.nodes) {
      const world = nodeWorldPosition(node.row, node.col, DEFAULT_METRICS);
      const screen = worldToScreen(vp, world.x, world.y);
      expect(hitTestNode(layout, vp, screen.x, screen.y, DEFAULT_METRICS)).toBe(node.oid);
    }
  });

  it('returns null away from any node', () => {
    const vp: Viewport = { panX: 0, panY: 0, zoom: 1 };
    const world = nodeWorldPosition(0, 0, DEFAULT_METRICS);
    const screen = worldToScreen(vp, world.x, world.y);
    const far = DEFAULT_METRICS.nodeRadius + 2 + 10;
    expect(hitTestNode(layout, vp, screen.x + far, screen.y, DEFAULT_METRICS)).toBeNull();
    expect(hitTestNode(layout, vp, -100, -100, DEFAULT_METRICS)).toBeNull();
  });

  it('accepts clicks within radius + 2 world pixels', () => {
    const vp: Viewport = { panX: 0, panY: 0, zoom: 2 };
    const world = nodeWorldPosition(1, 0, DEFAULT_METRICS);
    const screen = worldToScreen(vp, world.x + 6, world.y);
    expect(hitTestNode(layout, vp, screen.x, screen.y, DEFAULT_METRICS)).toBe('b');
  });
});
