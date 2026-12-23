import { useEffect, useMemo, useRef, useState } from 'react';
import type { PointerEvent as ReactPointerEvent } from 'react';
import { useGraphStore, useGraphLayout } from '../store/graphStore';
import { useMergeStore } from '../store/mergeStore';
import { useRunsStore } from '../store/runsStore';
import { useUiStore } from '../store/uiStore';
import {
  DEFAULT_GRAPH_THEME,
  drawGraph,
  type ConflictHighlight,
  type WorktreeRunInfo,
} from '../canvas/render';
import {
  DEFAULT_METRICS,
  hitTestNode,
  visibleRows,
  zoomAt,
} from '../canvas/viewport';

interface DragState {
  startX: number;
  startY: number;
  panX: number;
  panY: number;
  moved: boolean;
}

export function GraphCanvas() {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const dragRef = useRef<DragState | null>(null);
  const [size, setSize] = useState({ width: 800, height: 600 });

  const layout = useGraphLayout();
  const viewport = useUiStore((state) => state.viewport);
  const setViewport = useUiStore((state) => state.setViewport);
  const selectedOid = useGraphStore((state) => state.selectedOid);
  const select = useGraphStore((state) => state.select);
  const hasMore = useGraphStore((state) => state.hasMore);
  const loading = useGraphStore((state) => state.loading);
  const loadMore = useGraphStore((state) => state.loadMore);
  const worktrees = useGraphStore((state) => state.worktrees);
  const runs = useRunsStore((state) => state.runs);
  const gates = useMergeStore((state) => state.gates);

  const conflict = useMemo<ConflictHighlight | null>(() => {
    const conflicting = gates.find((gate) => gate.state === 'conflict');
    return conflicting
      ? { sourceRef: conflicting.source_ref, targetRef: conflicting.target_ref }
      : null;
  }, [gates]);

  const runByWorktree = useMemo(() => {
    const map: Record<string, WorktreeRunInfo> = {};
    for (const run of runs) {
      map[run.worktree_id] = { state: run.state, observation: run.observation };
    }
    return map;
  }, [runs]);

  const dirtyByWorktree = useMemo(() => {
    const map: Record<string, boolean> = {};
    for (const worktree of worktrees) {
      map[worktree.id] = worktree.working_state.dirty;
    }
    return map;
  }, [worktrees]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) {
      return;
    }
    const updateSize = () => {
      const rect = canvas.getBoundingClientRect();
      const width = Math.max(1, Math.round(rect.width || canvas.clientWidth || 800));
      const height = Math.max(1, Math.round(rect.height || canvas.clientHeight || 600));
      setSize((previous) =>
        previous.width === width && previous.height === height
          ? previous
          : { width, height },
      );
    };
    updateSize();
    if (typeof ResizeObserver === 'undefined') {
      return;
    }
    const observer = new ResizeObserver(updateSize);
    observer.observe(canvas);
    return () => observer.disconnect();
  }, []);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) {
      return;
    }
    const ctx = canvas.getContext('2d');
    if (!ctx) {
      return;
    }
    const dpr = typeof window !== 'undefined' ? window.devicePixelRatio || 1 : 1;
    canvas.width = Math.max(1, Math.floor(size.width * dpr));
    canvas.height = Math.max(1, Math.floor(size.height * dpr));
    drawGraph(ctx, {
      layout,
      viewport,
      width: size.width,
      height: size.height,
      dpr,
      metrics: DEFAULT_METRICS,
      theme: DEFAULT_GRAPH_THEME,
      runByWorktree,
      dirtyByWorktree,
      selectedOid,
      conflict,
    });
  }, [layout, viewport, size, runByWorktree, dirtyByWorktree, selectedOid, conflict]);

  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) {
      return;
    }
    const onWheel = (event: WheelEvent) => {
      event.preventDefault();
      const rect = canvas.getBoundingClientRect();
      const x = event.clientX - rect.left;
      const y = event.clientY - rect.top;
      const factor = Math.exp(-event.deltaY * 0.001);
      setViewport(zoomAt(viewport, x, y, factor));
    };
    canvas.addEventListener('wheel', onWheel, { passive: false });
    return () => canvas.removeEventListener('wheel', onWheel);
  }, [viewport, setViewport]);

  useEffect(() => {
    if (!hasMore || loading || layout.rowCount === 0) {
      return;
    }
    const { end } = visibleRows(viewport, size.height, layout.rowCount, DEFAULT_METRICS);
    if (end >= layout.rowCount - 1) {
      void loadMore();
    }
  }, [viewport, size.height, layout.rowCount, hasMore, loading, loadMore]);

  const onPointerDown = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    if (event.button !== 0) {
      return;
    }
    dragRef.current = {
      startX: event.clientX,
      startY: event.clientY,
      panX: viewport.panX,
      panY: viewport.panY,
      moved: false,
    };
  };

  const onPointerMove = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    const drag = dragRef.current;
    if (!drag) {
      return;
    }
    const dx = event.clientX - drag.startX;
    const dy = event.clientY - drag.startY;
    if (!drag.moved && Math.abs(dx) > 3) {
      drag.moved = true;
    }
    if (!drag.moved && Math.abs(dy) > 3) {
      drag.moved = true;
    }
    if (drag.moved) {
      setViewport({ ...viewport, panX: drag.panX + dx, panY: drag.panY + dy });
    }
  };

  const onPointerUp = (event: ReactPointerEvent<HTMLCanvasElement>) => {
    const drag = dragRef.current;
    dragRef.current = null;
    if (!drag || drag.moved) {
      return;
    }
    const rect = event.currentTarget.getBoundingClientRect();
    const hit = hitTestNode(
      layout,
      viewport,
      event.clientX - rect.left,
      event.clientY - rect.top,
      DEFAULT_METRICS,
    );
    if (hit) {
      select(hit);
    }
  };

  return (
    <canvas
      ref={canvasRef}
      className="graph-canvas"
      aria-label="Git graph canvas"
      onPointerDown={onPointerDown}
      onPointerMove={onPointerMove}
      onPointerUp={onPointerUp}
    />
  );
}
