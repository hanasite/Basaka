// Pure event application helpers. Events are applied strictly by seq.

import type { EventEnvelope, EventPayloadMap, EventType } from '../engine/types';

export interface EventCursor {
  lastSeq: number;
}

export interface ApplyEventsResult {
  cursor: EventCursor;
  applied: EventEnvelope[];
  gap: boolean;
}

export function applyEvents(cursor: EventCursor, batch: EventEnvelope[]): ApplyEventsResult {
  const sorted = [...batch].sort((a, b) => a.seq - b.seq);
  let lastSeq = cursor.lastSeq;
  const applied: EventEnvelope[] = [];
  let gap = false;

  for (const event of sorted) {
    if (event.seq <= lastSeq) {
      continue;
    }
    if (event.seq !== lastSeq + 1) {
      gap = true;
      break;
    }
    applied.push(event);
    lastSeq = event.seq;
  }

  return { cursor: { lastSeq }, applied, gap };
}

export function eventType(e: EventEnvelope): EventType {
  return e.type;
}

export function payloadOf<K extends EventType>(
  e: EventEnvelope,
  type: K,
): EventPayloadMap[K] | null {
  if (e.type !== type) {
    return null;
  }
  return (e as unknown as { type: K; payload: EventPayloadMap[K] }).payload;
}
