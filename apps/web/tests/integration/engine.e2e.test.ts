// Phase 3 real-engine integration test: spawns target/debug/basaka-engine and
// drives it through HttpBridge + the engine RPC wrappers (scenarios A-D).

import { rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

import { HttpBridge } from '../../src/bridge/HttpBridge';
import type { EngineConnection, PlatformBridge } from '../../src/bridge/types';
import { computeLayout } from '../../src/canvas/layout';
import {
  createConversation,
  createWorktree,
  fetchSnapshot,
  graphPage,
  lanesList,
  openRepo,
  startRun,
  stopRun,
} from '../../src/engine/rpc';
import type { WorktreeInfo } from '../../src/engine/types';
import {
  buildEngineBins,
  commitFile,
  concatBytes,
  containsAscii,
  createCollector,
  createTempDir,
  fixtureAgentBin,
  git,
  handlersFor,
  initTestRepo,
  maxSeq,
  sleep,
  startEngine,
  waitFor,
  type Collected,
  type EngineHandle,
} from './helpers';

let tempDir = '';
let repoDir = '';
let engine: EngineHandle | null = null;
let connection: EngineConnection;
let bridge: HttpBridge;
let bridgeC: HttpBridge | null = null;
let collected: Collected;
let collectedC: Collected | null = null;

beforeAll(async () => {
  buildEngineBins();

  tempDir = createTempDir('basaka-e2e-');
  repoDir = path.join(tempDir, 'repo');
  initTestRepo(repoDir);

  const c1 = commitFile(repoDir, 'one.txt', 'one\n', 'commit one');
  const c2 = commitFile(repoDir, 'two.txt', 'two\n', 'commit two');
  const c3 = commitFile(repoDir, 'three.txt', 'three\n', 'commit three');
  git(repoDir, ['checkout', '-q', '-b', 'feat/a', c2]);
  commitFile(repoDir, 'a.txt', 'a\n', 'feat a');
  git(repoDir, ['checkout', '-q', '-b', 'feat/b', c3]);
  commitFile(repoDir, 'b.txt', 'b\n', 'feat b');
  git(repoDir, ['checkout', '-q', 'main']);
  expect(c1).not.toBe(c2);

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
  connection = engine.connection;
  collected = createCollector();
  bridge = new HttpBridge(connection);
  bridge.connect(handlersFor(collected));
  await waitFor('bridge connected', 10000, () => collected.states.includes('connected'));
  await waitFor('hello frame', 10000, () => collected.hellos.length > 0);
});

afterAll(async () => {
  try {
    bridge.disconnect();
  } catch {
    // ignore
  }
  try {
    bridgeC?.disconnect();
  } catch {
    // ignore
  }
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

describe('Phase 3 real-engine integration', () => {
  it('Scenario A: opens the repo, snapshots graph/refs/lanes and creates a worktree', async () => {
    const opened = await openRepo(bridge, repoDir);
    expect(opened.repo_id).toBeTruthy();
    bridge.subscribeEvents(opened.latest_seq);

    const snapshot = await fetchSnapshot(bridge);

    const expectedCommits = git(repoDir, ['rev-list', '--all', '--topo-order'])
      .split(/\r?\n/)
      .filter(Boolean);
    const layout = computeLayout({
      commits: snapshot.page.commits,
      refs: snapshot.refs,
      worktrees: snapshot.worktrees,
      lanes: snapshot.lanes,
    });
    expect(layout.nodes.map((node) => node.oid).sort()).toEqual(
      [...expectedCommits].sort(),
    );
    expect(layout.rowCount).toBe(expectedCommits.length);

    const expectedRefs = git(repoDir, ['for-each-ref', '--format=%(refname)'])
      .split(/\r?\n/)
      .filter(Boolean)
      .sort();
    expect(snapshot.refs.map((ref) => ref.name).sort()).toEqual(expectedRefs);

    const mainWorktree = snapshot.worktrees.find((worktree) => worktree.is_main);
    expect(mainWorktree).toBeTruthy();
    const mainLane = snapshot.lanes.find(
      (lane) => lane.worktree_id === mainWorktree!.id,
    );
    expect(mainLane?.key).toBe(`wt:${mainWorktree!.id}+ref:refs/heads/main`);

    const wtA2Path = path.join(tempDir, 'wt-a2');
    const created = await createWorktree(bridge, {
      path: wtA2Path,
      branch: { new: 'feat/a2' },
      start_ref: 'main',
    });
    expect(path.resolve(created.path).toLowerCase()).toBe(
      path.resolve(wtA2Path).toLowerCase(),
    );

    const listed = await waitFor('worktree.list includes wt-a2', 5000, async () => {
      const worktrees = await bridge.rpc<WorktreeInfo[]>('worktree.list', {});
      return worktrees.find((worktree) => worktree.id === created.id);
    });
    expect(listed.path).toBeTruthy();

    const lane = await waitFor('lanes.list includes feat/a2', 5000, async () => {
      const lanes = await lanesList(bridge);
      return lanes.find(
        (item) =>
          item.ref_name === 'refs/heads/feat/a2' && item.worktree_id === created.id,
      );
    });
    expect(lane.key).toBe(`wt:${created.id}+ref:refs/heads/feat/a2`);
  });

  it('Scenario B: external git commit emits events over WS and updates graph.page', async () => {
    const baseSeq = maxSeq(collected.events);
    const oid = commitFile(repoDir, 'external-b.txt', 'external\n', 'external commit b');

    const createdEvent = await waitFor(
      'commit.created for external commit',
      6000,
      () =>
        collected.events.find(
          (event) => event.type === 'commit.created' && event.payload.oid === oid,
        ),
    );
    expect(createdEvent.seq).toBeGreaterThan(baseSeq);
    expect(createdEvent.payload.subject).toBe('external commit b');

    const refEvent = await waitFor('ref.updated for main', 6000, () =>
      collected.events.find(
        (event) =>
          event.type === 'ref.updated' &&
          event.payload.ref === 'refs/heads/main' &&
          event.payload.new_oid === oid,
      ),
    );
    expect(refEvent.payload.kind).toBe('branch');

    const page = await waitFor('graph.page includes external commit', 6000, async () => {
      const result = await graphPage(bridge, { limit: 200 });
      return result.commits.some((commit) => commit.oid === oid) ? result : undefined;
    });
    expect(page.commits.find((commit) => commit.oid === oid)?.subject).toBe(
      'external commit b',
    );
    expect(collected.errors).toEqual([]);
    expect(collected.resyncs).toEqual([]);
  });

  it('Scenario C: reconnect from lastSeq replays two commits contiguously', async () => {
    await sleep(400);
    const beforeDisconnectSeq = maxSeq(collected.events);
    expect(beforeDisconnectSeq).toBeGreaterThan(0);
    bridge.disconnect();

    const oid1 = commitFile(repoDir, 'reconnect-1.txt', '1\n', 'reconnect commit 1');
    const oid2 = commitFile(repoDir, 'reconnect-2.txt', '2\n', 'reconnect commit 2');

    collectedC = createCollector();
    bridgeC = new HttpBridge(connection);
    bridgeC.connect(handlersFor(collectedC));
    await waitFor('new bridge connected', 10000, () =>
      collectedC!.states.includes('connected'),
    );
    await waitFor('hello on new bridge', 10000, () => collectedC!.hellos.length > 0);
    bridgeC.subscribeEvents(beforeDisconnectSeq);

    await waitFor('replayed commit 1', 8000, () =>
      collectedC!.events.find(
        (event) => event.type === 'commit.created' && event.payload.oid === oid1,
      ),
    );
    await waitFor('replayed commit 2', 8000, () =>
      collectedC!.events.find(
        (event) => event.type === 'commit.created' && event.payload.oid === oid2,
      ),
    );

    const seqs = collectedC.events.map((event) => event.seq).sort((a, b) => a - b);
    expect(seqs.length).toBeGreaterThan(0);
    expect(seqs[0]).toBe(beforeDisconnectSeq + 1);
    for (let i = 1; i < seqs.length; i += 1) {
      expect(seqs[i]).toBe(seqs[i - 1] + 1);
    }
    expect(new Set(seqs).size).toBe(seqs.length);

    const commit1 = collectedC.events.find(
      (event) => event.type === 'commit.created' && event.payload.oid === oid1,
    );
    expect(commit1?.payload.subject).toBe('reconnect commit 1');
  });

  it('Scenario D: start run, follow live snapshot and PTY output, then stop', async () => {
    const activeBridge: PlatformBridge = bridgeC ?? bridge;
    const activeCollected = collectedC ?? collected;

    const worktrees = await activeBridge.rpc<WorktreeInfo[]>('worktree.list', {});
    const mainWorktree = worktrees.find((worktree) => worktree.is_main);
    expect(mainWorktree).toBeTruthy();

    const conversation = await createConversation(activeBridge, {
      worktree_id: mainWorktree!.id,
    });
    expect(conversation.id).toBeTruthy();

    const run = await startRun(activeBridge, conversation.id);
    expect(run.id).toBeTruthy();

    activeBridge.followRun(run.id);
    const snapshot = await waitFor('live run.snapshot', 10000, () =>
      activeCollected.snapshots.find(
        (item) => item.run_id === run.id && item.live === true,
      ),
    );
    expect(typeof snapshot.output_total_bytes).toBe('number');

    const outputStart = activeCollected.outputs.length;
    activeBridge.sendInput(run.id, 'ping\r', false);

    const outputBytes = await waitFor('PONG in run.output', 10000, () => {
      const chunks = activeCollected.outputs
        .slice(outputStart)
        .filter((chunk) => chunk.run_id === run.id);
      if (chunks.length === 0) {
        return undefined;
      }
      for (let i = 1; i < chunks.length; i += 1) {
        if (chunks[i].end_offset <= chunks[i - 1].end_offset) {
          throw new Error(
            `non-increasing end_offset: ${chunks[i - 1].end_offset} -> ${chunks[i].end_offset}`,
          );
        }
      }
      const combined = concatBytes(chunks);
      return containsAscii(combined, 'PONG') ? combined : undefined;
    });
    expect(containsAscii(outputBytes, 'PONG')).toBe(true);
    expect(activeCollected.runResyncs).toEqual([]);

    const stopped = await stopRun(activeBridge, run.id);
    expect(stopped.id).toBe(run.id);
    activeBridge.unfollowRun(run.id);
  }, 60000);
});
