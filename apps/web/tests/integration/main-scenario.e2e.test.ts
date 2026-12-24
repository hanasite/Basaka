// Phase 5 Task S4: scripted v0.1 main acceptance scenario (steps 1-8)
// against the real engine child + fixture agent, driving the real stores.

import { rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

import { HttpBridge } from '../../src/bridge/HttpBridge';
import type {
  EngineConnection,
  PlatformBridge,
  StreamHandlers,
} from '../../src/bridge/types';
import { computeLayout } from '../../src/canvas/layout';
import { summarizeDiff } from '../../src/diff/model';
import {
  createWorktree,
  diffBranch,
  graphPage,
} from '../../src/engine/rpc';
import {
  createEngineController,
  type EngineController,
} from '../../src/store/engineController';
import {
  cancelGraphRefreshTimer,
  resetGraphStore,
  useGraphStore,
} from '../../src/store/graphStore';
import {
  cancelMergeRefreshTimer,
  resetMergeStore,
  useMergeStore,
} from '../../src/store/mergeStore';
import {
  cancelRunsRefreshTimer,
  resetRunsStore,
  useRunsStore,
} from '../../src/store/runsStore';
import {
  buildEngineBins,
  commitFile,
  createCollector,
  createTempDir,
  fixtureAgentBin,
  git,
  initTestRepo,
  sleep,
  startEngine,
  waitFor,
  type Collected,
  type EngineHandle,
} from './helpers';

interface ScenarioHarness {
  bridge: HttpBridge;
  collected: Collected;
  controller: EngineController;
}

function wrapHandlers(collected: Collected, controller: EngineController): StreamHandlers {
  const base = controller.handlers;
  return {
    onHello: (latestSeq) => {
      collected.hellos.push(latestSeq);
      base.onHello(latestSeq);
    },
    onEvent: (event) => {
      collected.events.push(event);
      base.onEvent(event);
    },
    onRunSnapshot: (snapshot) => {
      collected.snapshots.push(snapshot);
      base.onRunSnapshot(snapshot);
    },
    onRunOutput: (chunk) => {
      collected.outputs.push(chunk);
      base.onRunOutput(chunk);
    },
    onResyncRequired: (latestSeq, reason) => {
      collected.resyncs.push({ latestSeq, reason });
      base.onResyncRequired(latestSeq, reason);
    },
    onRunResyncRequired: (runId) => {
      collected.runResyncs.push(runId);
      base.onRunResyncRequired(runId);
    },
    onConnectionState: (state) => {
      collected.states.push(state);
      base.onConnectionState(state);
    },
    onProtocolError: (op, code, message) => {
      collected.errors.push({ op, code, message });
      base.onProtocolError(op, code, message);
    },
  };
}

function createHarness(connection: EngineConnection): ScenarioHarness {
  cancelGraphRefreshTimer();
  cancelRunsRefreshTimer();
  cancelMergeRefreshTimer();
  resetGraphStore();
  resetRunsStore();
  resetMergeStore();

  const bridge = new HttpBridge(connection);
  const platformBridge: PlatformBridge = bridge;
  useGraphStore.getState().attachBridge(platformBridge);
  useRunsStore.getState().attachBridge(platformBridge);
  useMergeStore.getState().attachBridge(platformBridge);

  const controller = createEngineController(
    platformBridge,
    useGraphStore,
    useRunsStore,
    (events) => useMergeStore.getState().applyEvents(events),
  );
  controller.start();
  const collected = createCollector();
  bridge.connect(wrapHandlers(collected, controller));
  return { bridge, collected, controller };
}

async function waitConnected(harness: ScenarioHarness): Promise<void> {
  await waitFor('bridge connected', 10000, () =>
    harness.collected.states.includes('connected'),
  );
  await waitFor('hello frame', 10000, () => harness.collected.hellos.length > 0);
}

interface StateSnapshot {
  commitOids: string[];
  worktreeIds: string[];
  laneKeys: string[];
  conversationIds: string[];
  runStates: Record<string, string>;
  gateStates: Record<string, string>;
}

function captureState(): StateSnapshot {
  const graph = useGraphStore.getState();
  const runs = useRunsStore.getState();
  const merge = useMergeStore.getState();
  return {
    commitOids: graph.commits.map((commit) => commit.oid).sort(),
    worktreeIds: graph.worktrees.map((worktree) => worktree.id).sort(),
    laneKeys: graph.lanes.map((lane) => lane.key).sort(),
    conversationIds: runs.conversations.map((conversation) => conversation.id).sort(),
    runStates: Object.fromEntries(runs.runs.map((run) => [run.id, run.state])),
    gateStates: Object.fromEntries(merge.gates.map((gate) => [gate.id, gate.state])),
  };
}

let tempDir = '';
let repoDir = '';
let engine: EngineHandle | null = null;
let harness: ScenarioHarness;
let mainWorktreeId = '';
let wtAId = '';
let wtBId = '';
let convAId = '';
let convBId = '';
let runAId = '';
let runBId = '';
let oidA = '';
let oidB = '';
let gateAId = '';
let conflictGateId = '';
let mainAfterAMerge = '';

beforeAll(async () => {
  buildEngineBins();

  tempDir = createTempDir('basaka-main-scenario-');
  repoDir = path.join(tempDir, 'repo');
  initTestRepo(repoDir);

  // 3 base commits on main.
  commitFile(repoDir, 'shared.txt', 'line1\nline2\nline3\n', 'base shared file');
  commitFile(repoDir, 'README.md', 'basaka main scenario\n', 'add readme');
  commitFile(repoDir, 'notes.txt', 'notes\n', 'add notes');

  const settingsPath = path.join(tempDir, 'user-settings.json');
  writeFileSync(
    settingsPath,
    JSON.stringify({
      env: {
        ANTHROPIC_AUTH_TOKEN: 'placeholder-provider-token',
        ANTHROPIC_BASE_URL: 'http://127.0.0.1:15721',
        ANTHROPIC_DEFAULT_SONNET_MODEL: 'deepseek-flash',
      },
    }),
  );

  const tokenFile = path.join(tempDir, 'engine.token');
  engine = await startEngine({
    repoDir,
    tokenFile,
    env: {
      BASAKA_HOME: path.join(tempDir, 'basaka-home'),
      BASAKA_USER_CLAUDE_SETTINGS: settingsPath,
      BASAKA_CLAUDE_BIN: fixtureAgentBin,
      FAKE_AGENT_MODE: 'interactive',
    },
  });
  harness = createHarness(engine.connection);
  await waitConnected(harness);
});

afterAll(async () => {
  try {
    harness?.bridge.disconnect();
  } catch {
    // ignore
  }
  cancelGraphRefreshTimer();
  cancelRunsRefreshTimer();
  cancelMergeRefreshTimer();
  resetGraphStore();
  resetRunsStore();
  resetMergeStore();
  if (engine) {
    await engine.stop();
    engine = null;
  }
  if (tempDir) {
    try {
      rmSync(tempDir, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
    } catch {
      // best-effort temp cleanup
    }
  }
});

describe('v0.1 main acceptance scenario', () => {
  it('step 1: opens an existing repo and lays out its commit graph', async () => {
    await useGraphStore.getState().openRepo(repoDir);
    harness.controller.ensureSubscribed();

    const graph = useGraphStore.getState();
    expect(graph.repoId).toBeTruthy();
    expect(graph.error).toBeNull();

    const page = await graphPage(harness.bridge, { limit: 200 });
    const expectedOids = git(repoDir, ['rev-list', '--all', '--topo-order'])
      .split(/\r?\n/)
      .filter(Boolean);
    expect(page.commits).toHaveLength(3);
    expect(page.commits.map((commit) => commit.oid).sort()).toEqual(
      [...expectedOids].sort(),
    );

    const layout = computeLayout({
      commits: page.commits,
      refs: graph.refs,
      worktrees: graph.worktrees,
      lanes: graph.lanes,
    });
    expect(layout.rowCount).toBe(3);
    expect(layout.nodes.map((node) => node.oid).sort()).toEqual(
      [...expectedOids].sort(),
    );
    const mainWorktree = graph.worktrees.find((worktree) => worktree.is_main);
    expect(mainWorktree).toBeTruthy();
    mainWorktreeId = mainWorktree!.id;
  });

  it('step 2: creates worktrees A and B and shows lanes for both', async () => {
    const createdA = await createWorktree(harness.bridge, {
      path: path.join(tempDir, 'wt-a'),
      branch: { new: 'feat/a' },
      start_ref: 'main',
    });
    const createdB = await createWorktree(harness.bridge, {
      path: path.join(tempDir, 'wt-b'),
      branch: { new: 'feat/b' },
      start_ref: 'main',
    });
    wtAId = createdA.id;
    wtBId = createdB.id;
    expect(wtAId).not.toBe(wtBId);

    await useGraphStore.getState().refreshSnapshot();
    const laneAKey = `wt:${wtAId}+ref:refs/heads/feat/a`;
    const laneBKey = `wt:${wtBId}+ref:refs/heads/feat/b`;

    await waitFor('lanes for worktrees A and B', 5000, () => {
      const keys = useGraphStore.getState().lanes.map((lane) => lane.key);
      return keys.includes(laneAKey) && keys.includes(laneBKey);
    });

    const graph = useGraphStore.getState();
    expect(graph.worktrees.map((worktree) => worktree.id)).toEqual(
      expect.arrayContaining([mainWorktreeId, wtAId, wtBId]),
    );
    expect(graph.lanes.find((lane) => lane.key === laneAKey)?.tip_oid).toBe(
      git(repoDir, ['rev-parse', 'refs/heads/main']),
    );
  });

  it('step 3: starts conversations and live runs in A and B in parallel', async () => {
    const convA = await useRunsStore.getState().startConversation(wtAId);
    const convB = await useRunsStore.getState().startConversation(wtBId);
    expect(convA?.id).toBeTruthy();
    expect(convB?.id).toBeTruthy();
    convAId = convA!.id;
    convBId = convB!.id;

    const runA = await useRunsStore.getState().startRun(convAId);
    const runB = await useRunsStore.getState().startRun(convBId);
    expect(runA?.id).toBeTruthy();
    expect(runB?.id).toBeTruthy();
    runAId = runA!.id;
    runBId = runB!.id;

    harness.bridge.followRun(runAId);
    harness.bridge.followRun(runBId);

    const snapA = await waitFor('live snapshot for run A', 10000, () =>
      harness.collected.snapshots.find(
        (snapshot) => snapshot.run_id === runAId && snapshot.live === true,
      ),
    );
    const snapB = await waitFor('live snapshot for run B', 10000, () =>
      harness.collected.snapshots.find(
        (snapshot) => snapshot.run_id === runBId && snapshot.live === true,
      ),
    );
    expect(snapA.run_id).toBe(runAId);
    expect(snapB.run_id).toBe(runBId);

    await waitFor('runsStore shows both runs running', 8000, () => {
      const runs = useRunsStore.getState().runs;
      const a = runs.find((run) => run.id === runAId);
      const b = runs.find((run) => run.id === runBId);
      return (
        a !== undefined &&
        b !== undefined &&
        a.state === 'running' &&
        b.state === 'running'
      );
    });
  });

  it('step 4: agent commits emit events, update layout/heads/runs, and stopping runs exits them', async () => {
    const wtADir = path.join(tempDir, 'wt-a');
    const wtBDir = path.join(tempDir, 'wt-b');

    // Simulated agent edits in both worktrees.
    writeFileSync(path.join(wtADir, 'shared.txt'), 'line1\nline2\nline3-a\n');
    writeFileSync(path.join(wtADir, 'a-agent.txt'), 'agent A change\n');
    writeFileSync(path.join(wtBDir, 'shared.txt'), 'line1-b\nline2\nline3\n');
    writeFileSync(path.join(wtBDir, 'b-agent.txt'), 'agent B change\n');

    // Both worktrees become dirty -> dirty_changed events over WS.
    await waitFor('dirty_changed for worktree A', 8000, () =>
      harness.collected.events.find(
        (event) =>
          event.type === 'worktree.dirty_changed' &&
          event.payload.worktree_id === wtAId &&
          event.payload.dirty === true,
      ),
    );
    await waitFor('dirty_changed for worktree B', 8000, () =>
      harness.collected.events.find(
        (event) =>
          event.type === 'worktree.dirty_changed' &&
          event.payload.worktree_id === wtBId &&
          event.payload.dirty === true,
      ),
    );

    git(wtADir, ['add', '-A']);
    git(wtADir, ['commit', '-q', '-m', 'agent A work']);
    oidA = git(wtADir, ['rev-parse', 'HEAD']);

    git(wtBDir, ['add', '-A']);
    git(wtBDir, ['commit', '-q', '-m', 'agent B work']);
    oidB = git(wtBDir, ['rev-parse', 'HEAD']);

    await waitFor('commit.created for A', 6000, () =>
      harness.collected.events.find(
        (event) => event.type === 'commit.created' && event.payload.oid === oidA,
      ),
    );
    await waitFor('commit.created for B', 6000, () =>
      harness.collected.events.find(
        (event) => event.type === 'commit.created' && event.payload.oid === oidB,
      ),
    );
    await waitFor('head_changed for A', 6000, () =>
      harness.collected.events.find(
        (event) =>
          event.type === 'worktree.head_changed' &&
          event.payload.worktree_id === wtAId &&
          event.payload.head.kind !== 'unborn' &&
          event.payload.head.oid === oidA,
      ),
    );
    await waitFor('head_changed for B', 6000, () =>
      harness.collected.events.find(
        (event) =>
          event.type === 'worktree.head_changed' &&
          event.payload.worktree_id === wtBId &&
          event.payload.head.kind !== 'unborn' &&
          event.payload.head.oid === oidB,
      ),
    );

    // Layout and worktree heads reflect the new commits in the store.
    await waitFor('graph store shows both new commits', 6000, () => {
      const graph = useGraphStore.getState();
      const oids = graph.commits.map((commit) => commit.oid);
      const wtA = graph.worktrees.find((worktree) => worktree.id === wtAId);
      const wtB = graph.worktrees.find((worktree) => worktree.id === wtBId);
      return (
        oids.includes(oidA) &&
        oids.includes(oidB) &&
        wtA?.head.kind === 'branch' &&
        wtA.head.oid === oidA &&
        wtB?.head.kind === 'branch' &&
        wtB.head.oid === oidB
      );
    });

    const graph = useGraphStore.getState();
    const layout = computeLayout({
      commits: graph.commits,
      refs: graph.refs,
      worktrees: graph.worktrees,
      lanes: graph.lanes,
    });
    expect(layout.nodesByOid[oidA]).toBeTruthy();
    expect(layout.nodesByOid[oidB]).toBeTruthy();

    // Stop both runs: run.exited events arrive and runsStore reflects exit.
    const stoppedA = await useRunsStore.getState().stopRun(runAId);
    const stoppedB = await useRunsStore.getState().stopRun(runBId);
    expect(stoppedA?.id).toBe(runAId);
    expect(stoppedB?.id).toBe(runBId);

    await waitFor('run.exited for A', 8000, () =>
      harness.collected.events.find(
        (event) => event.type === 'run.exited' && event.payload.run_id === runAId,
      ),
    );
    await waitFor('run.exited for B', 8000, () =>
      harness.collected.events.find(
        (event) => event.type === 'run.exited' && event.payload.run_id === runBId,
      ),
    );
    await waitFor('runsStore marks both runs exited', 8000, () => {
      const runs = useRunsStore.getState().runs;
      const a = runs.find((run) => run.id === runAId);
      const b = runs.find((run) => run.id === runBId);
      return (
        a !== undefined &&
        b !== undefined &&
        a.ended_at !== null &&
        b.ended_at !== null &&
        a.state !== 'running' &&
        b.state !== 'running'
      );
    });
  });

  it('step 5: reviews A diff and merges A into main cleanly', async () => {
    const diff = await diffBranch(harness.bridge, {
      branch: 'refs/heads/feat/a',
      base: 'refs/heads/main',
    });
    expect(diff.map((file) => file.path).sort()).toEqual(['a-agent.txt', 'shared.txt']);
    expect(summarizeDiff(diff)).toEqual({
      files: 2,
      additions: 2,
      deletions: 1,
      binary: 0,
    });

    const gate = await useMergeStore
      .getState()
      .preflightNew('refs/heads/feat/a', 'refs/heads/main', 'merge_commit');
    expect(gate?.state).toBe('ready');
    expect(gate?.snapshot?.merge_tree.clean).toBe(true);
    expect(gate?.snapshot?.merge_tree.conflicts).toEqual([]);
    gateAId = gate!.id;

    const approved = await useMergeStore.getState().approve(gateAId);
    expect(approved?.state).toBe('approved');

    const merged = await useMergeStore.getState().execute(gateAId);
    expect(merged?.state).toBe('merged');
    expect(merged?.result_oid).toBeTruthy();
    expect(merged?.failure).toBeNull();
    const resultOid = merged!.result_oid!;
    mainAfterAMerge = resultOid;

    expect(git(repoDir, ['rev-parse', 'refs/heads/main'])).toBe(resultOid);
    expect(useMergeStore.getState().error).toBeNull();

    await waitFor('mergeStore folds gate to merged', 6000, () => {
      const stored = useMergeStore
        .getState()
        .gates.find((item) => item.id === gateAId);
      return stored?.state === 'merged' && stored.result_oid === resultOid;
    });

    await waitFor('merge_gate.merged event', 5000, () =>
      harness.collected.events.find(
        (event) =>
          event.type === 'merge_gate.merged' &&
          event.payload.gate_id === gateAId &&
          event.payload.result_oid === resultOid,
      ),
    );
  });

  it('step 6: conflicts B with main, blocks execute, and folds mergeStore to conflict', async () => {
    // Main gets a new commit editing the same line feat/b changed.
    mainAfterAMerge = commitFile(
      repoDir,
      'shared.txt',
      'line1-main-after-merge\nline2\nline3-a\n',
      'main line1 change after merge',
    );
    expect(git(repoDir, ['rev-parse', 'refs/heads/main'])).toBe(mainAfterAMerge);

    const gate = await useMergeStore
      .getState()
      .preflightNew('refs/heads/feat/b', 'refs/heads/main', 'merge_commit');
    expect(gate?.state).toBe('conflict');
    expect(gate?.snapshot?.merge_tree.clean).toBe(false);
    expect(
      (gate?.snapshot?.merge_tree.conflicts ?? []).map((conflict) => conflict.path),
    ).toContain('shared.txt');
    conflictGateId = gate!.id;

    await waitFor('merge_gate.conflict event', 5000, () =>
      harness.collected.events.find(
        (event) =>
          event.type === 'merge_gate.conflict' &&
          event.payload.gate_id === conflictGateId,
      ),
    );

    // Execute must fail and leave main untouched; store captures the error.
    const executed = await useMergeStore.getState().execute(conflictGateId);
    expect(executed).toBeNull();
    expect(useMergeStore.getState().error).toContain('MERGE_CONFLICT');
    expect(git(repoDir, ['rev-parse', 'refs/heads/main'])).toBe(mainAfterAMerge);
    expect(
      harness.collected.events.find(
        (event) =>
          event.type === 'merge_gate.merged' &&
          event.payload.gate_id === conflictGateId,
      ),
    ).toBeUndefined();

    // Allow the debounced mergeGet reconcile to run, then confirm fold state.
    await sleep(400);
    const stored = useMergeStore
      .getState()
      .gates.find((item) => item.id === conflictGateId);
    expect(stored?.state).toBe('conflict');
    expect(
      (stored?.snapshot?.merge_tree.conflicts ?? []).map((conflict) => conflict.path),
    ).toContain('shared.txt');
  });

  it('step 7: closing and reopening the desktop restores identical state with no lost events', async () => {
    await sleep(300);
    const beforeClose = captureState();
    expect(beforeClose.gateStates[conflictGateId]).toBe('conflict');
    expect(beforeClose.gateStates[gateAId]).toBe('merged');

    const oldHarness = harness;
    oldHarness.bridge.disconnect();
    oldHarness.controller.stop();

    // Fresh bridge + stores, as after a desktop restart.
    harness = createHarness(engine!.connection);
    await waitConnected(harness);

    await useGraphStore.getState().openRepo(repoDir);
    const cursorAtOpen = useGraphStore.getState().lastSeq;
    harness.controller.ensureSubscribed();
    await Promise.all([
      useRunsStore.getState().loadAll(),
      useMergeStore.getState().loadGates(),
    ]);

    await waitFor('reopened state matches pre-close state', 8000, () => {
      const now = captureState();
      try {
        expect(now).toEqual(beforeClose);
        return true;
      } catch {
        return false;
      }
    });

    // Events emitted after the snapshot (graph.loaded during snapshot load,
    // then a manual scan) are delivered from the subscription cursor with no
    // gaps or duplicates.
    await sleep(300);
    const beforeScanSeq = useGraphStore.getState().lastSeq;
    await harness.bridge.rpc('repo.scan', {});
    const scanEvent = await waitFor('repo.scan_completed event after reopen', 5000, () =>
      harness.collected.events.find(
        (event) => event.type === 'repo.scan_completed' && event.seq > beforeScanSeq,
      ),
    );
    expect(scanEvent.seq).toBeGreaterThan(beforeScanSeq);
    await waitFor('store applied scan event', 5000, () =>
      useGraphStore.getState().lastSeq >= scanEvent.seq,
    );

    const seqs = harness.collected.events
      .map((event) => event.seq)
      .sort((a, b) => a - b);
    expect(seqs.length).toBeGreaterThan(0);
    expect(seqs[0]).toBe(cursorAtOpen + 1);
    for (let i = 1; i < seqs.length; i += 1) {
      expect(seqs[i]).toBe(seqs[i - 1] + 1);
    }
    expect(new Set(seqs).size).toBe(seqs.length);
    expect(harness.collected.resyncs).toEqual([]);
    expect(harness.collected.errors).toEqual([]);

    await sleep(300);
    expect(captureState()).toEqual(beforeClose);
  });

  it('step 8: detects an external terminal commit in main within 6 seconds', async () => {
    const startSeq = useGraphStore.getState().lastSeq;
    const started = Date.now();
    const oid = commitFile(
      repoDir,
      'terminal-external.txt',
      'external terminal change\n',
      'external terminal commit',
    );

    const event = await waitFor('commit.created for external terminal commit', 6000, () =>
      harness.collected.events.find(
        (event) =>
          event.type === 'commit.created' &&
          event.payload.oid === oid &&
          event.seq > startSeq,
      ),
    );
    await waitFor('ref.updated for main', 6000, () =>
      harness.collected.events.find(
        (event) =>
          event.type === 'ref.updated' &&
          event.payload.ref === 'refs/heads/main' &&
          event.payload.new_oid === oid,
      ),
    );
    await waitFor('graph store shows external commit', 6000, () =>
      useGraphStore.getState().commits.some((commit) => commit.oid === oid),
    );
    const elapsed = Date.now() - started;

    expect(event.payload.subject).toBe('external terminal commit');
    expect(elapsed).toBeLessThanOrEqual(6000);
    expect(useGraphStore.getState().lastSeq).toBeGreaterThanOrEqual(event.seq);
    expect(harness.collected.resyncs).toEqual([]);
    expect(harness.collected.errors).toEqual([]);
  }, 60000);
});
