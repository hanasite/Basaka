import { create } from 'zustand';
import type { AttachResult } from '../engine/types';
import type { ConnectionState, RunOutputChunk } from '../bridge/types';
import { DEFAULT_VIEWPORT, type Viewport } from '../canvas/viewport';

export type SidebarTab = 'commit' | 'worktrees' | 'conversations' | 'lanes' | 'merge';

export type RunStreamEvent =
  | { type: 'snapshot'; snapshot: AttachResult }
  | { type: 'output'; chunk: RunOutputChunk }
  | { type: 'resync'; runId: string };

export interface UiState {
  connection: ConnectionState;
  selectedWorktreeId: string | null;
  selectedConversationId: string | null;
  sidebarTab: SidebarTab;
  lastError: string | null;
  resyncCount: number;
  terminalEvent: number;
  viewport: Viewport;

  setConnection(connection: ConnectionState): void;
  selectWorktree(worktreeId: string | null): void;
  selectConversation(conversationId: string | null): void;
  setSidebarTab(tab: SidebarTab): void;
  setLastError(error: string | null): void;
  incrementResyncCount(): void;
  bumpTerminalEvent(): void;
  setViewport(viewport: Viewport): void;
}

const initialState = {
  connection: 'disconnected' as ConnectionState,
  selectedWorktreeId: null as string | null,
  selectedConversationId: null as string | null,
  sidebarTab: 'commit' as SidebarTab,
  lastError: null as string | null,
  resyncCount: 0,
  terminalEvent: 0,
  viewport: DEFAULT_VIEWPORT,
};

export const useUiStore = create<UiState>()((set) => ({
  ...initialState,
  setConnection: (connection) => set({ connection }),
  selectWorktree: (selectedWorktreeId) => set({ selectedWorktreeId }),
  selectConversation: (selectedConversationId) => set({ selectedConversationId }),
  setSidebarTab: (sidebarTab) => set({ sidebarTab }),
  setLastError: (lastError) => set({ lastError }),
  incrementResyncCount: () => set((state) => ({ resyncCount: state.resyncCount + 1 })),
  bumpTerminalEvent: () => set((state) => ({ terminalEvent: state.terminalEvent + 1 })),
  setViewport: (viewport) => set({ viewport }),
}));

export function resetUiStore(): void {
  useUiStore.setState(initialState);
}

type RunStreamListener = (event: RunStreamEvent) => void;

const runStreamListeners = new Set<RunStreamListener>();

export function subscribeRunStream(listener: RunStreamListener): () => void {
  runStreamListeners.add(listener);
  return () => {
    runStreamListeners.delete(listener);
  };
}

export function emitRunStream(event: RunStreamEvent): void {
  useUiStore.getState().bumpTerminalEvent();
  for (const listener of [...runStreamListeners]) {
    listener(event);
  }
}
