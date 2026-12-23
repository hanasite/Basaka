// Phase 4 real-engine integration test: merge gate flows (clean merge,
// conflict, stale target, dirty target worktree) driven through HttpBridge +
// the engine RPC wrappers against target/debug/basaka-engine.

import { rmSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { afterAll, beforeAll, describe, expect, it } from 'vitest';

import { HttpBridge } from '../../src/bridge/HttpBridge';
import { RpcError } from '../../src/bridge/types';
import {
  diffBranch,
  mergeApprove,
  mergeCancel,
  mergeExecute,
  mergeGet,
  mergePreflightNew,
  openRepo,
} from '../../src/engine/rpc';
import type { EventEnvelope, FileDiff } from '../../src/engine/types';
import {
  buildEngineBins,
  commitFile,
  createCollector,
  createTempDir,
  git,
  handlersFor,
  initTestRepo,
  maxSeq,
  startEngine,
  waitFor,
  type Collected,
  type EngineHandle,
} from './helpers';

type MergeEventType =
  | 'merge_gate.preflighted'
  | 'merge_gate.ready'
  | 'merge_gate.conflict'
  | 'merge_gate.stale'
  | 'merge_gate.approved'
  | 'merge_gate.merged'
  | 'merge_gate.cancelled';

let tempDir = '';
let repoDir = '';
let engine: EngineHandle | null = null;
let bridge: HttpBridge;
let collected: Collected;
let baseOid = '';
let mainConflictOid = '';
let cleanOid = '';

function findGateEvent<E extends MergeEventType>(
  beforeSeq: number,
  type: E,
  gateId: string,
): Extract<EventEnvelope, { type: E }> | undefined {
  return collected.events.find(
    (event) =>
      event.seq > beforeSeq &&
      event.type === type &&
      (event.payload as { gate_id?: string }).gate_id === gateId,
  ) as Extract<EventEnvelope, { type: E }> | undefined;
}

async function expectRpcError(promise: Promise<unknown>, code: string): Promise<void> {
  try {
    await promise;
  } catch (error) {
    expect(error).toBeInstanceOf(RpcError);
    expect((error as RpcError).code).toBe(code);
    return;
  }
  throw new Error(`expected RpcError ${code}, but the call succeeded`);
}

function addedLines(file: FileDiff): number {
  return file.hunks.reduce(
    (sum, hunk) => sum + hunk.lines.filter((line) => line.kind === 'add').length,
    0,
  );
}

function deletedLines(file: FileDiff): number {
  return file.hunks.reduce(
    (sum, hunk) => sum + hunk.lines.filter((line) => line.kind === 'del').length,
    0,
  );
}

beforeAll(async () => {
  buildEngineBins();

  tempDir = createTempDir('basaka-merge-e2e-');
  repoDir = path.join(tempDir, 'repo');
  initTestRepo(repoDir);

  baseOid = commitFile(
    repoDir,
    'shared.txt',
    'line1\nline2\nline3\nline4\nline5\n',
    'base commit',
  );
  commitFile(repoDir, 'other.txt', 'alpha\nbeta\n', 'add other');

  // feat/clean: adds new.txt and edits shared.txt line 5 (disjoint from main).
  git(repoDir, ['checkout', '-q', '-b', 'feat/clean', baseOid]);
  writeFileSync(path.join(repoDir, 'new.txt'), 'new file\n');
  writeFileSync(
    path.join(repoDir, 'shared.txt'),
    'line1\nline2\nline3\nline4\nline5-clean\n',
  );
  git(repoDir, ['add', '-A']);
  git(repoDir, ['commit', '-q', '-m', 'clean feature']);
  cleanOid = git(repoDir, ['rev-parse', 'HEAD']);

  // feat/conflict: edits shared.txt line 1 differently from main.
  git(repoDir, ['checkout', '-q', '-b', 'feat/conflict', baseOid]);
  commitFile(
    repoDir,
    'shared.txt',
    'line1-feat\nline2\nline3\nline4\nline5\n',
    'conflict feature',
  );

  // feat/dirty: non-conflicting file for the dirty-target-worktree case.
  git(repoDir, ['checkout', '-q', '-b', 'feat/dirty', baseOid]);
  commitFile(repoDir, 'dirty-feature.txt', 'dirty feature\n', 'dirty-feature change');

  // main: edits shared.txt line 1, conflicting with feat/conflict.
  git(repoDir, ['checkout', '-q', 'main']);
  mainConflictOid = commitFile(
    repoDir,
    'shared.txt',
    'line1-main\nline2\nline3\nline4\nline5\n',
    'main conflict change',
  );

  // feat/stale: non-conflicting change from the current main tip.
  git(repoDir, ['checkout', '-q', '-b', 'feat/stale', mainConflictOid]);
  commitFile(repoDir, 'stale.txt', 'stale\n', 'stale feature');
  git(repoDir, ['checkout', '-q', 'main']);

  const tokenFile = path.join(tempDir, 'engine.token');
  engine = await startEngine({ repoDir, tokenFile });
  collected = createCollector();
  bridge = new HttpBridge(engine.connection);
  bridge.connect(handlersFor(collected));
  await waitFor('bridge connected', 10000, () => collected.states.includes('connected'));
  await waitFor('hello frame', 10000, () => collected.hellos.length > 0);
  const opened = await openRepo(bridge, repoDir);
  bridge.subscribeEvents(opened.latest_seq);
});

afterAll(async () => {
  try {
    bridge.disconnect();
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

describe('Phase 4 real-engine merge gate integration', () => {
  it('Scenario 1: clean merge preflights ready, approves, executes and advances main', async () => {
    const beforeSeq = maxSeq(collected.events);
    const gate = await mergePreflightNew(bridge, {
      source_ref: 'refs/heads/feat/clean',
      target_ref: 'refs/heads/main',
      strategy: 'merge_commit',
    });
    expect(gate.state).toBe('ready');
    expect(gate.source_ref).toBe('refs/heads/feat/clean');
    expect(gate.target_ref).toBe('refs/heads/main');
    expect(gate.source_oid).toBe(cleanOid);
    expect(gate.target_oid).toBe(mainConflictOid);
    expect(gate.snapshot?.merge_tree.clean).toBe(true);
    expect(gate.snapshot?.merge_tree.conflicts).toEqual([]);
    expect(gate.failure).toBeNull();

    // Events arrive over the WebSocket in order.
    const preflighted = await waitFor(
      'merge_gate.preflighted event',
      5000,
      () => findGateEvent(beforeSeq, 'merge_gate.preflighted', gate.id),
    );
    expect(preflighted.payload.clean).toBe(true);
    expect(preflighted.payload.conflicts).toEqual([]);
    const ready = await waitFor('merge_gate.ready event', 5000, () =>
      findGateEvent(beforeSeq, 'merge_gate.ready', gate.id),
    );
    expect(ready.payload.failure_code ?? null).toBeNull();

    // Branch diff is merge-base relative: only the feat/clean side changes.
    const diff = await diffBranch(bridge, {
      branch: 'refs/heads/feat/clean',
      base: 'refs/heads/main',
    });
    expect(diff.map((file) => file.path).sort()).toEqual(['new.txt', 'shared.txt']);
    const added = diff.find((file) => file.path === 'new.txt')!;
    expect(added.binary).toBe(false);
    expect(addedLines(added)).toBe(1);
    expect(deletedLines(added)).toBe(0);
    const modified = diff.find((file) => file.path === 'shared.txt')!;
    expect(addedLines(modified)).toBe(1);
    expect(deletedLines(modified)).toBe(1);

    const approved = await mergeApprove(bridge, gate.id);
    expect(approved.state).toBe('approved');
    expect(approved.approved_by).toBe('human');
    await waitFor('merge_gate.approved event', 5000, () =>
      findGateEvent(beforeSeq, 'merge_gate.approved', gate.id),
    );

    const merged = await mergeExecute(bridge, gate.id);
    expect(merged.state).toBe('merged');
    expect(merged.result_oid).toBeTruthy();
    expect(merged.failure).toBeNull();
    const resultOid = merged.result_oid!;
    const mergedEvent = await waitFor('merge_gate.merged event', 5000, () =>
      findGateEvent(beforeSeq, 'merge_gate.merged', gate.id),
    );
    expect(mergedEvent.payload.result_oid).toBe(resultOid);

    // main now points at the merge commit with two parents: target then source.
    expect(git(repoDir, ['rev-parse', 'refs/heads/main'])).toBe(resultOid);
    const parents = git(repoDir, ['show', '-s', '--format=%P', resultOid]).split(/\s+/);
    expect(parents).toEqual([mainConflictOid, cleanOid]);
    expect(git(repoDir, ['show', `${resultOid}:new.txt`])).toBe('new file');
    expect(git(repoDir, ['show', `${resultOid}:shared.txt`])).toContain('line5-clean');
  });

  it('Scenario 2: conflict preflight reports shared.txt, blocks execute and leaves main unchanged', async () => {
    const mainBefore = git(repoDir, ['rev-parse', 'refs/heads/main']);
    const beforeSeq = maxSeq(collected.events);
    const gate = await mergePreflightNew(bridge, {
      source_ref: 'refs/heads/feat/conflict',
      target_ref: 'refs/heads/main',
      strategy: 'merge_commit',
    });
    expect(gate.state).toBe('conflict');
    expect(gate.snapshot?.merge_tree.clean).toBe(false);
    const conflictPaths = (gate.snapshot?.merge_tree.conflicts ?? []).map(
      (conflict) => conflict.path,
    );
    expect(conflictPaths).toContain('shared.txt');
    expect(gate.approved_by).toBeNull();

    const conflictEvent = await waitFor('merge_gate.conflict event', 5000, () =>
      findGateEvent(beforeSeq, 'merge_gate.conflict', gate.id),
    );
    expect(conflictEvent.payload.files.map((file) => file.path)).toContain('shared.txt');
    expect(findGateEvent(beforeSeq, 'merge_gate.ready', gate.id)).toBeUndefined();

    // A conflict gate can be neither approved nor executed.
    await expectRpcError(mergeApprove(bridge, gate.id), 'MERGE_CONFLICT');
    await expectRpcError(mergeExecute(bridge, gate.id), 'MERGE_CONFLICT');
    expect(git(repoDir, ['rev-parse', 'refs/heads/main'])).toBe(mainBefore);
    expect((await mergeGet(bridge, gate.id))?.state).toBe('conflict');

    const cancelled = await mergeCancel(bridge, gate.id);
    expect(cancelled.state).toBe('cancelled');
    expect(git(repoDir, ['rev-parse', 'refs/heads/main'])).toBe(mainBefore);
  });

  it('Scenario 3: external main commit makes approve return stale and execute fail', async () => {
    const mainBefore = git(repoDir, ['rev-parse', 'refs/heads/main']);
    const beforeSeq = maxSeq(collected.events);
    const gate = await mergePreflightNew(bridge, {
      source_ref: 'refs/heads/feat/stale',
      target_ref: 'refs/heads/main',
      strategy: 'merge_commit',
    });
    expect(gate.state).toBe('ready');
    expect(gate.snapshot?.merge_tree.clean).toBe(true);

    // External commit advances main (a different file, no textual conflict).
    const externalOid = commitFile(
      repoDir,
      'external-main.txt',
      'external\n',
      'external main commit',
    );
    expect(externalOid).not.toBe(mainBefore);

    // Approve revalidates and transitions the gate to `stale` (no RPC error).
    const approved = await mergeApprove(bridge, gate.id);
    expect(approved.state).toBe('stale');
    expect(approved.approved_by).toBeNull();
    expect(git(repoDir, ['rev-parse', 'refs/heads/main'])).toBe(externalOid);
    const staleEvent = await waitFor('merge_gate.stale event', 5000, () =>
      findGateEvent(beforeSeq, 'merge_gate.stale', gate.id),
    );
    expect(staleEvent.payload.reasons.length).toBeGreaterThan(0);

    // Executing a stale gate is rejected by the state machine.
    await expectRpcError(mergeExecute(bridge, gate.id), 'CONFLICT_STATE_CHANGED');
    const stored = await mergeGet(bridge, gate.id);
    expect(stored?.state).toBe('stale');
    expect(stored?.result_oid).toBeNull();
    expect(stored?.approved_by).toBeNull();
    expect(git(repoDir, ['rev-parse', 'refs/heads/main'])).toBe(externalOid);
  });

  it('Scenario 4: dirty target worktree fails execute with WORKTREE_DIRTY and leaves main unchanged', async () => {
    const mainBefore = git(repoDir, ['rev-parse', 'refs/heads/main']);
    // Uncommitted modification in the main worktree (target branch checkout).
    writeFileSync(
      path.join(repoDir, 'shared.txt'),
      'line1-main\nline2\nline3\nline4\nline5-dirty\n',
    );

    const beforeSeq = maxSeq(collected.events);
    const gate = await mergePreflightNew(bridge, {
      source_ref: 'refs/heads/feat/dirty',
      target_ref: 'refs/heads/main',
      strategy: 'merge_commit',
    });
    expect(gate.state).toBe('ready');
    expect(gate.snapshot?.merge_tree.clean).toBe(true);

    const approved = await mergeApprove(bridge, gate.id);
    expect(approved.state).toBe('approved');

    // Engine refuses the worktree merge: gate returns to `ready` with a
    // WORKTREE_DIRTY failure note (not an RPC error).
    const executed = await mergeExecute(bridge, gate.id);
    expect(executed.state).toBe('ready');
    expect(executed.failure?.error_code).toBe('WORKTREE_DIRTY');
    expect(executed.failure?.message ?? '').toContain('uncommitted changes');
    expect(executed.approved_by).toBeNull();
    expect(executed.result_oid).toBeNull();
    expect(git(repoDir, ['rev-parse', 'refs/heads/main'])).toBe(mainBefore);
    expect(findGateEvent(beforeSeq, 'merge_gate.merged', gate.id)).toBeUndefined();

    const readyEvent = await waitFor(
      'merge_gate.ready event with failure_code',
      5000,
      () =>
        collected.events.find(
          (event) =>
            event.seq > beforeSeq &&
            event.type === 'merge_gate.ready' &&
            (event.payload as { gate_id?: string }).gate_id === gate.id &&
            (event.payload as { failure_code?: string | null }).failure_code ===
              'WORKTREE_DIRTY',
        ) as Extract<EventEnvelope, { type: 'merge_gate.ready' }> | undefined,
    );
    expect(readyEvent.payload.failure_code).toBe('WORKTREE_DIRTY');

    const stored = await mergeGet(bridge, gate.id);
    expect(stored?.state).toBe('ready');
    expect(stored?.failure?.error_code).toBe('WORKTREE_DIRTY');

    // Restore the worktree so the temp dir cleanup is clean.
    git(repoDir, ['checkout', '--', 'shared.txt']);
    expect(git(repoDir, ['rev-parse', 'refs/heads/main'])).toBe(mainBefore);
  });
});
