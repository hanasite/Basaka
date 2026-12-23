import { describe, expect, it } from 'vitest';
import { applyEvents, eventType, payloadOf } from './events';
import type {
  EventEnvelope,
  EventEnvelopeBase,
  EventEnvelopeOf,
  EventPayloadMap,
  EventType,
} from '../engine/types';

function event<K extends EventType>(
  seq: number,
  type: K,
  payload: EventPayloadMap[K],
): EventEnvelopeOf<K> {
  const base: EventEnvelopeBase = {
    id: `evt-${seq}`,
    seq,
    version: 1,
    ts: '2026-12-24T00:00:00.000Z',
    source: 'engine',
    source_event_id: null,
    repo_id: 'r1',
    worktree_id: null,
    lane_key: null,
    conversation_id: null,
    run_id: null,
    session_id: null,
    correlation_id: null,
    causation_id: null,
    dedup: 'none',
  };
  return { ...base, type, payload };
}

function commitCreated(seq: number, oid: string): EventEnvelope {
  return event(seq, 'commit.created', {
    oid,
    parents: [],
    author_ts: seq,
    committer_ts: seq,
    subject: `commit ${oid}`,
    refs: [],
  });
}

function refUpdated(seq: number, oid: string | null): EventEnvelope {
  return event(seq, 'ref.updated', {
    ref: 'refs/heads/main',
    old_oid: null,
    new_oid: oid,
    kind: 'branch',
  });
}

describe('applyEvents', () => {
  it('returns the same cursor for an empty batch', () => {
    const cursor = { lastSeq: 4 };
    const result = applyEvents(cursor, []);

    expect(result.applied).toEqual([]);
    expect(result.gap).toBe(false);
    expect(result.cursor).toEqual({ lastSeq: 4 });
    expect(result.cursor).not.toBe(cursor);
  });

  it('applies an in-order contiguous batch', () => {
    const batch = [commitCreated(1, 'a'), commitCreated(2, 'b'), commitCreated(3, 'c')];
    const result = applyEvents({ lastSeq: 0 }, batch);

    expect(result.applied.map((e) => e.seq)).toEqual([1, 2, 3]);
    expect(result.gap).toBe(false);
    expect(result.cursor.lastSeq).toBe(3);
  });

  it('drops events at or below lastSeq', () => {
    const result = applyEvents({ lastSeq: 3 }, [
      commitCreated(2, 'old'),
      commitCreated(3, 'dup'),
    ]);

    expect(result.applied).toEqual([]);
    expect(result.gap).toBe(false);
    expect(result.cursor.lastSeq).toBe(3);
  });

  it('drops duplicate seqs inside the same batch', () => {
    const result = applyEvents({ lastSeq: 0 }, [
      commitCreated(1, 'a'),
      commitCreated(1, 'a-again'),
      commitCreated(2, 'b'),
    ]);

    expect(result.applied.map((e) => e.seq)).toEqual([1, 2]);
    expect(result.applied[0].payload).toMatchObject({ oid: 'a' });
    expect(result.gap).toBe(false);
    expect(result.cursor.lastSeq).toBe(2);
  });

  it('sorts out-of-order input ascending by seq', () => {
    const result = applyEvents({ lastSeq: 0 }, [
      commitCreated(3, 'c'),
      commitCreated(1, 'a'),
      commitCreated(2, 'b'),
    ]);

    expect(result.applied.map((e) => e.seq)).toEqual([1, 2, 3]);
    expect(result.gap).toBe(false);
    expect(result.cursor.lastSeq).toBe(3);
  });

  it('applies only the contiguous prefix when there is a gap in the middle', () => {
    const result = applyEvents({ lastSeq: 0 }, [
      commitCreated(1, 'a'),
      commitCreated(2, 'b'),
      commitCreated(4, 'd'),
      commitCreated(5, 'e'),
    ]);

    expect(result.applied.map((e) => e.seq)).toEqual([1, 2]);
    expect(result.gap).toBe(true);
    expect(result.cursor.lastSeq).toBe(2);
  });

  it('applies nothing when the gap is at the start', () => {
    const result = applyEvents({ lastSeq: 0 }, [
      commitCreated(2, 'b'),
      commitCreated(3, 'c'),
    ]);

    expect(result.applied).toEqual([]);
    expect(result.gap).toBe(true);
    expect(result.cursor.lastSeq).toBe(0);
  });

  it('advances lastSeq only over applied events', () => {
    const result = applyEvents({ lastSeq: 2 }, [refUpdated(3, 'a'), refUpdated(5, 'b')]);

    expect(result.applied.map((e) => e.seq)).toEqual([3]);
    expect(result.gap).toBe(true);
    expect(result.cursor.lastSeq).toBe(3);
  });

  it('never mutates the cursor or the batch', () => {
    const cursor = { lastSeq: 0 };
    const batch = [commitCreated(3, 'c'), commitCreated(1, 'a'), commitCreated(2, 'b')];
    const batchSnapshot = batch.slice();

    const result = applyEvents(cursor, batch);

    expect(cursor).toEqual({ lastSeq: 0 });
    expect(batch).toEqual(batchSnapshot);
    expect(batch.map((e) => e.seq)).toEqual([3, 1, 2]);
    expect(result.applied).not.toBe(batch);
  });
});

describe('eventType and payloadOf', () => {
  it('returns the event type string', () => {
    expect(eventType(commitCreated(1, 'a'))).toBe('commit.created');
  });

  it('returns the payload only for the matching type', () => {
    const e = refUpdated(1, 'abc');
    expect(payloadOf(e, 'ref.updated')).toEqual({
      ref: 'refs/heads/main',
      old_oid: null,
      new_oid: 'abc',
      kind: 'branch',
    });
    expect(payloadOf(e, 'commit.created')).toBeNull();
  });
});
