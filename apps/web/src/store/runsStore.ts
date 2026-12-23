import { create } from 'zustand';
import type { PlatformBridge } from '../bridge/types';
import type {
  Conversation,
  EventEnvelope,
  MemoryApplyResult,
  MemoryChange,
  ProfileSummary,
  Run,
  SessionRecord,
} from '../engine/types';
import {
  applyMemoryChanges as rpcApplyMemoryChanges,
  archiveConversation as rpcArchiveConversation,
  createConversation as rpcCreateConversation,
  listConversations as rpcListConversations,
  listMemoryChanges as rpcListMemoryChanges,
  listRuns as rpcListRuns,
  listSessions as rpcListSessions,
  profilesList as rpcProfilesList,
  startRun as rpcStartRun,
  stopRun as rpcStopRun,
} from '../engine/rpc';

const CONVERSATION_REFRESH_DEBOUNCE_MS = 150;

export interface RunsEventState {
  conversations: Conversation[];
  runs: Run[];
  memoryChanges: Record<string, MemoryChange[]>;
}

export interface ApplyRunEventsResult {
  state: RunsEventState;
  needsConversationRefresh: boolean;
}

function upsertConversation(
  conversations: Conversation[],
  conversation: Conversation,
): Conversation[] {
  const index = conversations.findIndex((item) => item.id === conversation.id);
  if (index === -1) {
    return [...conversations, conversation];
  }
  const next = conversations.slice();
  next[index] = conversation;
  return next;
}

function upsertRun(runs: Run[], run: Run): Run[] {
  const index = runs.findIndex((item) => item.id === run.id);
  if (index === -1) {
    return [...runs, run];
  }
  const next = runs.slice();
  next[index] = run;
  return next;
}

export function applyRunEvents(
  state: RunsEventState,
  batch: EventEnvelope[],
): ApplyRunEventsResult {
  const events = [...batch].sort((a, b) => a.seq - b.seq);
  let conversations = state.conversations;
  let runs = state.runs;
  let memoryChanges = state.memoryChanges;
  let needsConversationRefresh = false;

  for (const event of events) {
    switch (event.type) {
      case 'conversation.created':
        needsConversationRefresh = true;
        break;
      case 'conversation.state_changed': {
        const payload = event.payload;
        conversations = conversations.map((conversation) =>
          conversation.id === payload.conversation_id
            ? { ...conversation, state: payload.state }
            : conversation,
        );
        break;
      }
      case 'run.created': {
        const payload = event.payload;
        if (runs.some((run) => run.id === payload.run_id)) {
          break;
        }
        runs = [
          ...runs,
          {
            id: payload.run_id,
            conversation_id: payload.conversation_id,
            worktree_id: payload.worktree_id,
            pid: null,
            state: 'created',
            observation: 'launch_only',
            started_at: null,
            ended_at: null,
            exit_code: null,
          },
        ];
        break;
      }
      case 'run.started': {
        const payload = event.payload;
        runs = runs.map((run) =>
          run.id === payload.run_id ? { ...run, pid: payload.pid } : run,
        );
        break;
      }
      case 'run.state_changed': {
        const payload = event.payload;
        runs = runs.map((run) =>
          run.id === payload.run_id ? { ...run, state: payload.state } : run,
        );
        break;
      }
      case 'run.exited': {
        const payload = event.payload;
        runs = runs.map((run) =>
          run.id === payload.run_id
            ? { ...run, exit_code: payload.exit_code ?? null, ended_at: event.ts }
            : run,
        );
        break;
      }
      case 'session.bound': {
        const payload = event.payload;
        conversations = conversations.map((conversation) =>
          conversation.id === payload.conversation_id
            ? { ...conversation, provider_session_id: payload.provider_session_id }
            : conversation,
        );
        break;
      }
      case 'session.observation_degraded':
      case 'session.observation_recovered': {
        const payload = event.payload;
        runs = runs.map((run) =>
          run.id === payload.run_id ? { ...run, observation: payload.to } : run,
        );
        break;
      }
      case 'memory.changed': {
        const payload = event.payload;
        const previous = memoryChanges[payload.conversation_id] ?? [];
        const bytesByPath = new Map(previous.map((change) => [change.path, change.bytes]));
        memoryChanges = {
          ...memoryChanges,
          [payload.conversation_id]: payload.changes.map((change) => ({
            path: change.path,
            kind: change.kind,
            bytes: bytesByPath.get(change.path) ?? 0,
          })),
        };
        break;
      }
      default:
        break;
    }
  }

  return {
    state: { conversations, runs, memoryChanges },
    needsConversationRefresh,
  };
}

export interface RunsState {
  conversations: Conversation[];
  runs: Run[];
  sessions: SessionRecord[];
  profiles: ProfileSummary[];
  activeRunId: string | null;
  memoryChanges: Record<string, MemoryChange[]>;
  error: string | null;
  bridge: PlatformBridge | null;

  attachBridge(bridge: PlatformBridge | null): void;
  loadAll(): Promise<void>;
  applyEvents(batch: EventEnvelope[]): void;
  refreshConversations(): Promise<void>;
  startConversation(
    worktreeId?: string | null,
    profileId?: string,
  ): Promise<Conversation | null>;
  startRun(conversationId: string): Promise<Run | null>;
  stopRun(runId: string): Promise<Run | null>;
  archiveConversation(id: string): Promise<Conversation | null>;
  selectRun(runId: string | null): void;
  refreshMemory(conversationId: string): Promise<void>;
  applyMemory(
    conversationId: string,
    paths: string[],
    apply: boolean,
  ): Promise<MemoryApplyResult | null>;
}

const initialRunsData = {
  conversations: [] as Conversation[],
  runs: [] as Run[],
  sessions: [] as SessionRecord[],
  profiles: [] as ProfileSummary[],
  activeRunId: null as string | null,
  memoryChanges: {} as Record<string, MemoryChange[]>,
  error: null as string | null,
};

function errorMessage(error: unknown): string {
  if (error instanceof Error) {
    return error.message;
  }
  return String(error);
}

let conversationRefreshTimer: ReturnType<typeof setTimeout> | null = null;

export function cancelRunsRefreshTimer(): void {
  if (conversationRefreshTimer !== null) {
    clearTimeout(conversationRefreshTimer);
    conversationRefreshTimer = null;
  }
}

function scheduleConversationRefresh(getState: () => RunsState): void {
  cancelRunsRefreshTimer();
  conversationRefreshTimer = setTimeout(() => {
    conversationRefreshTimer = null;
    void getState().refreshConversations();
  }, CONVERSATION_REFRESH_DEBOUNCE_MS);
}

export const useRunsStore = create<RunsState>()((set, get) => ({
  ...initialRunsData,
  bridge: null,

  attachBridge: (bridge) => set({ bridge }),

  loadAll: async () => {
    const bridge = get().bridge;
    if (!bridge) {
      return;
    }
    try {
      const [conversations, sessions, runs, profiles] = await Promise.all([
        rpcListConversations(bridge),
        rpcListSessions(bridge),
        rpcListRuns(bridge),
        rpcProfilesList(bridge),
      ]);
      set({ conversations, sessions, runs, profiles, error: null });
    } catch (error) {
      set({ error: errorMessage(error) });
    }
  },

  applyEvents: (batch) => {
    const state = get();
    const { state: next, needsConversationRefresh } = applyRunEvents(
      {
        conversations: state.conversations,
        runs: state.runs,
        memoryChanges: state.memoryChanges,
      },
      batch,
    );
    set({
      conversations: next.conversations,
      runs: next.runs,
      memoryChanges: next.memoryChanges,
    });
    if (needsConversationRefresh && get().bridge) {
      scheduleConversationRefresh(get);
    }
  },

  refreshConversations: async () => {
    const bridge = get().bridge;
    if (!bridge) {
      return;
    }
    try {
      const conversations = await rpcListConversations(bridge);
      set({ conversations, error: null });
    } catch (error) {
      set({ error: errorMessage(error) });
    }
  },

  startConversation: async (worktreeId, profileId) => {
    const bridge = get().bridge;
    if (!bridge) {
      return null;
    }
    try {
      const conversation = await rpcCreateConversation(bridge, {
        worktree_id: worktreeId ?? undefined,
        profile: profileId,
      });
      set((state) => ({
        conversations: upsertConversation(state.conversations, conversation),
        error: null,
      }));
      return conversation;
    } catch (error) {
      set({ error: errorMessage(error) });
      return null;
    }
  },

  startRun: async (conversationId) => {
    const bridge = get().bridge;
    if (!bridge) {
      return null;
    }
    try {
      const run = await rpcStartRun(bridge, conversationId);
      set((state) => ({
        runs: upsertRun(state.runs, run),
        activeRunId: run.id,
        error: null,
      }));
      return run;
    } catch (error) {
      set({ error: errorMessage(error) });
      return null;
    }
  },

  stopRun: async (runId) => {
    const bridge = get().bridge;
    if (!bridge) {
      return null;
    }
    try {
      const run = await rpcStopRun(bridge, runId);
      set((state) => ({
        runs: upsertRun(state.runs, run),
        error: null,
      }));
      return run;
    } catch (error) {
      set({ error: errorMessage(error) });
      return null;
    }
  },

  archiveConversation: async (id) => {
    const bridge = get().bridge;
    if (!bridge) {
      return null;
    }
    try {
      const conversation = await rpcArchiveConversation(bridge, id);
      set((state) => ({
        conversations: upsertConversation(state.conversations, conversation),
        error: null,
      }));
      return conversation;
    } catch (error) {
      set({ error: errorMessage(error) });
      return null;
    }
  },

  selectRun: (runId) => set({ activeRunId: runId }),

  refreshMemory: async (conversationId) => {
    const bridge = get().bridge;
    if (!bridge) {
      return;
    }
    try {
      const changes = await rpcListMemoryChanges(bridge, conversationId);
      set((state) => ({
        memoryChanges: {
          ...state.memoryChanges,
          [conversationId]: changes.changed,
        },
        error: null,
      }));
    } catch (error) {
      set({ error: errorMessage(error) });
    }
  },

  applyMemory: async (conversationId, paths, apply) => {
    const bridge = get().bridge;
    if (!bridge) {
      return null;
    }
    try {
      const result = await rpcApplyMemoryChanges(bridge, conversationId, paths, apply);
      set((state) => ({
        memoryChanges: {
          ...state.memoryChanges,
          [conversationId]: result.remaining,
        },
        error: null,
      }));
      return result;
    } catch (error) {
      set({ error: errorMessage(error) });
      return null;
    }
  },
}));

export function resetRunsStore(): void {
  cancelRunsRefreshTimer();
  useRunsStore.setState({ ...initialRunsData, bridge: null });
}
