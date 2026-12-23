import { create } from 'zustand';
import type { PlatformBridge, ConnectionState } from '../bridge/types';
import type {
  CommitInfo,
  EventEnvelope,
  Lane,
  RefEntry,
  RefUpdatedPayload,
  RepositoryInfo,
  WorktreeInfo,
} from '../engine/types';
import {
  fetchSnapshot as rpcFetchSnapshot,
  graphPage as rpcGraphPage,
  openRepo as rpcOpenRepo,
} from '../engine/rpc';
import { computeLayout } from '../canvas/layout';
import type { GraphLayout } from '../canvas/types';
import { applyEvents as applyEventsReducer } from './events';

const REFRESH_DEBOUNCE_MS = 150;

export interface GraphState {
  connection: ConnectionState;
  repoPath: string | null;
  repoId: string | null;
  repository: RepositoryInfo | null;
  commits: CommitInfo[];
  refs: RefEntry[];
  worktrees: WorktreeInfo[];
  lanes: Lane[];
  lastSeq: number;
  nextCursor: string | null;
  hasMore: boolean;
  selectedOid: string | null;
  loading: boolean;
  error: string | null;
  bridge: PlatformBridge | null;

  attachBridge(bridge: PlatformBridge | null): void;
  openRepo(path: string): Promise<void>;
  refreshSnapshot(): Promise<void>;
  loadMore(): Promise<void>;
  applyEvents(batch: EventEnvelope[]): { gap: boolean };
  setCursor(lastSeq: number): void;
  select(oid: string | null): void;
  setConnection(connection: ConnectionState): void;
}

const initialGraphData = {
  connection: 'disconnected' as ConnectionState,
  repoPath: null as string | null,
  repoId: null as string | null,
  repository: null as RepositoryInfo | null,
  commits: [] as CommitInfo[],
  refs: [] as RefEntry[],
  worktrees: [] as WorktreeInfo[],
  lanes: [] as Lane[],
  lastSeq: 0,
  nextCursor: null as string | null,
  hasMore: false,
  selectedOid: null as string | null,
  loading: false,
  error: null as string | null,
};

function errorMessage(error: unknown): string {
  if (error instanceof Error) {
    return error.message;
  }
  return String(error);
}

let refreshTimer: ReturnType<typeof setTimeout> | null = null;

function cancelGraphRefreshTimer(): void {
  if (refreshTimer !== null) {
    clearTimeout(refreshTimer);
    refreshTimer = null;
  }
}

export { cancelGraphRefreshTimer };

function scheduleGraphRefresh(getState: () => GraphState): void {
  cancelGraphRefreshTimer();
  refreshTimer = setTimeout(() => {
    refreshTimer = null;
    void getState().refreshSnapshot();
  }, REFRESH_DEBOUNCE_MS);
}

function upsertRef(refs: RefEntry[], payload: RefUpdatedPayload): RefEntry[] {
  const existing = refs.find((entry) => entry.name === payload.ref);
  const without = refs.filter((entry) => entry.name !== payload.ref);
  if (payload.new_oid == null) {
    return without;
  }
  return [
    ...without,
    {
      name: payload.ref,
      kind: payload.kind,
      target_oid: payload.new_oid,
      peeled_oid: existing?.peeled_oid ?? null,
    },
  ];
}

function reconcileCommitRefs(commits: CommitInfo[], ref: string, newOid: string | null): CommitInfo[] {
  let changed = false;
  const next = commits.map((commit) => {
    if (newOid !== null && commit.oid === newOid) {
      if (commit.refs.includes(ref)) {
        return commit;
      }
      changed = true;
      return { ...commit, refs: [...commit.refs, ref] };
    }
    if (commit.refs.includes(ref)) {
      changed = true;
      return { ...commit, refs: commit.refs.filter((name) => name !== ref) };
    }
    return commit;
  });
  return changed ? next : commits;
}

export const useGraphStore = create<GraphState>()((set, get) => ({
  ...initialGraphData,
  bridge: null,

  attachBridge: (bridge) => set({ bridge }),

  openRepo: async (path) => {
    const bridge = get().bridge;
    if (!bridge) {
      set({ error: 'no bridge attached' });
      return;
    }
    cancelGraphRefreshTimer();
    set({ loading: true, error: null });
    try {
      const result = await rpcOpenRepo(bridge, path);
      set({
        ...initialGraphData,
        connection: get().connection,
        repoPath: path,
        repoId: result.repo_id,
        repository: result.repository,
        lastSeq: result.latest_seq,
        loading: true,
      });
      await get().refreshSnapshot();
    } catch (error) {
      set({ loading: false, error: errorMessage(error) });
    }
  },

  refreshSnapshot: async () => {
    const bridge = get().bridge;
    const repoId = get().repoId;
    if (!bridge || !repoId) {
      return;
    }
    set({ loading: true });
    try {
      const snapshot = await rpcFetchSnapshot(bridge);
      if (get().repoId !== repoId) {
        return;
      }
      set({
        refs: snapshot.refs,
        worktrees: snapshot.worktrees,
        lanes: snapshot.lanes,
        commits: snapshot.page.commits,
        nextCursor: snapshot.page.next_cursor ?? null,
        hasMore: Boolean(snapshot.page.next_cursor),
        loading: false,
        error: null,
      });
    } catch (error) {
      if (get().repoId !== repoId) {
        return;
      }
      set({ loading: false, error: errorMessage(error) });
    }
  },

  loadMore: async () => {
    const { bridge, repoId, commits, hasMore, loading } = get();
    if (!bridge || !repoId || !hasMore || loading) {
      return;
    }
    const last = commits[commits.length - 1];
    if (!last) {
      return;
    }
    set({ loading: true });
    try {
      const page = await rpcGraphPage(bridge, { before_oid: last.oid, limit: 200 });
      if (get().repoId !== repoId) {
        return;
      }
      const seen = new Set(get().commits.map((commit) => commit.oid));
      const appended = page.commits.filter((commit) => !seen.has(commit.oid));
      set({
        commits: [...get().commits, ...appended],
        nextCursor: page.next_cursor ?? null,
        hasMore: Boolean(page.next_cursor),
        loading: false,
      });
    } catch (error) {
      if (get().repoId !== repoId) {
        return;
      }
      set({ loading: false, error: errorMessage(error) });
    }
  },

  applyEvents: (batch) => {
    const state = get();
    const { cursor, applied, gap } = applyEventsReducer({ lastSeq: state.lastSeq }, batch);
    if (applied.length === 0) {
      return { gap };
    }

    let commits = state.commits;
    let refs = state.refs;
    let worktrees = state.worktrees;
    let needsRefresh = false;

    for (const event of applied) {
      switch (event.type) {
        case 'ref.updated': {
          refs = upsertRef(refs, event.payload);
          commits = reconcileCommitRefs(commits, event.payload.ref, event.payload.new_oid ?? null);
          break;
        }
        case 'commit.created': {
          const payload = event.payload;
          if (commits.some((commit) => commit.oid === payload.oid)) {
            break;
          }
          const refNames = new Set(payload.refs);
          for (const entry of refs) {
            if (entry.target_oid === payload.oid) {
              refNames.add(entry.name);
            }
          }
          commits = [
            {
              oid: payload.oid,
              parents: [...payload.parents],
              author_ts: payload.author_ts,
              committer_ts: payload.committer_ts,
              subject: payload.subject,
              refs: [...refNames],
            },
            ...commits,
          ];
          break;
        }
        case 'worktree.created':
        case 'worktree.removed':
        case 'repo.scan_completed':
          needsRefresh = true;
          break;
        case 'worktree.head_changed': {
          const payload = event.payload;
          worktrees = worktrees.map((worktree) =>
            worktree.id === payload.worktree_id
              ? {
                  ...worktree,
                  head: payload.head,
                  branch_checked_out:
                    payload.head.kind === 'detached' ? null : payload.head.ref_name,
                }
              : worktree,
          );
          break;
        }
        case 'worktree.dirty_changed': {
          const payload = event.payload;
          worktrees = worktrees.map((worktree) =>
            worktree.id === payload.worktree_id
              ? {
                  ...worktree,
                  index_state: {
                    staged_count: payload.staged,
                    conflicted_count: payload.conflicted,
                  },
                  working_state: {
                    unstaged_count: payload.unstaged,
                    untracked_count: payload.untracked,
                    dirty: payload.dirty,
                  },
                }
              : worktree,
          );
          break;
        }
        default:
          break;
      }
    }

    set({ commits, refs, worktrees, lastSeq: cursor.lastSeq });
    if (needsRefresh && get().repoId) {
      scheduleGraphRefresh(get);
    }
    return { gap };
  },

  setCursor: (lastSeq) => set({ lastSeq }),

  select: (selectedOid) => set({ selectedOid }),

  setConnection: (connection) => set({ connection }),
}));

export function resetGraphStore(): void {
  cancelGraphRefreshTimer();
  useGraphStore.setState({ ...initialGraphData, bridge: null });
}

let cachedLayoutKey: unknown[] | null = null;
let cachedLayout: GraphLayout | null = null;

export function selectGraphLayout(state: GraphState): GraphLayout {
  if (
    cachedLayout &&
    cachedLayoutKey &&
    cachedLayoutKey[0] === state.commits &&
    cachedLayoutKey[1] === state.refs &&
    cachedLayoutKey[2] === state.worktrees &&
    cachedLayoutKey[3] === state.lanes &&
    cachedLayoutKey[4] === state.selectedOid
  ) {
    return cachedLayout;
  }
  cachedLayout = computeLayout({
    commits: state.commits,
    refs: state.refs,
    worktrees: state.worktrees,
    lanes: state.lanes,
    selectedOid: state.selectedOid,
  });
  cachedLayoutKey = [
    state.commits,
    state.refs,
    state.worktrees,
    state.lanes,
    state.selectedOid,
  ];
  return cachedLayout;
}

export function useGraphLayout(): GraphLayout {
  return useGraphStore(selectGraphLayout);
}
