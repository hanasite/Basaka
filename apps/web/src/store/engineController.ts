import type { PlatformBridge, StreamHandlers } from '../bridge/types';
import type { EventEnvelope } from '../engine/types';
import type { GraphState } from './graphStore';
import type { RunsState } from './runsStore';
import { emitRunStream, useUiStore } from './uiStore';

export interface StateSource<T> {
  getState(): T;
}

export interface EngineController {
  start(): void;
  stop(): void;
  ensureSubscribed(): void;
  handlers: StreamHandlers;
}

export function createEngineController(
  bridge: PlatformBridge,
  graphStore: StateSource<GraphState>,
  runsStore: StateSource<RunsState>,
  onEvents?: (events: EventEnvelope[]) => void,
): EngineController {
  let connected = false;
  let stopped = false;

  const ensureSubscribed = (): void => {
    if (stopped || !connected) {
      return;
    }
    const graph = graphStore.getState();
    if (graph.repoId) {
      bridge.subscribeEvents(graph.lastSeq);
    }
    const runs = runsStore.getState();
    if (runs.activeRunId) {
      bridge.followRun(runs.activeRunId);
    }
  };

  const handlers: StreamHandlers = {
    onHello: () => {
      if (stopped) {
        return;
      }
      connected = true;
      if (graphStore.getState().repoId) {
        ensureSubscribed();
      }
    },

    onEvent: (event) => {
      if (stopped) {
        return;
      }
      const before = graphStore.getState().lastSeq;
      const result = graphStore.getState().applyEvents([event]);
      if (result.gap) {
        handlers.onResyncRequired(graphStore.getState().lastSeq, 'seq gap');
        return;
      }
      if (graphStore.getState().lastSeq > before) {
        runsStore.getState().applyEvents([event]);
        onEvents?.([event]);
      }
    },

    onRunSnapshot: (snapshot) => {
      emitRunStream({ type: 'snapshot', snapshot });
    },

    onRunOutput: (chunk) => {
      emitRunStream({ type: 'output', chunk });
    },

    onResyncRequired: (latestSeq) => {
      void graphStore.getState().refreshSnapshot();
      void runsStore.getState().loadAll();
      graphStore.getState().setCursor(latestSeq);
      bridge.subscribeEvents(latestSeq);
      useUiStore.getState().incrementResyncCount();
    },

    onRunResyncRequired: (runId) => {
      emitRunStream({ type: 'resync', runId });
    },

    onConnectionState: (state) => {
      if (state !== 'connected') {
        connected = false;
      }
      useUiStore.getState().setConnection(state);
    },

    onProtocolError: (_op, code, message) => {
      useUiStore.getState().setLastError(`${code}: ${message}`);
    },
  };

  return {
    start: () => {
      stopped = false;
      connected = false;
    },
    stop: () => {
      stopped = true;
      connected = false;
    },
    ensureSubscribed,
    handlers,
  };
}
