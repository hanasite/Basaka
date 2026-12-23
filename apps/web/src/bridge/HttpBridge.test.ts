import { afterEach, describe, expect, it, vi } from 'vitest';
import { HttpBridge, RpcError } from './HttpBridge';
import type { EngineConnection, StreamHandlers } from './types';
import type { AttachResult, EventEnvelope } from '../engine/types';

class FakeWebSocket {
  static instances: FakeWebSocket[] = [];

  readonly url: string;
  readyState = 0;
  sent: string[] = [];
  closed = false;
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onclose: (() => void) | null = null;
  onerror: (() => void) | null = null;

  constructor(url: string) {
    this.url = url;
    FakeWebSocket.instances.push(this);
  }

  send(data: string): void {
    this.sent.push(data);
  }

  close(): void {
    this.readyState = 3;
    this.closed = true;
  }

  open(): void {
    this.readyState = 1;
    this.onopen?.();
  }

  message(frame: unknown): void {
    this.onmessage?.({ data: JSON.stringify(frame) });
  }

  serverClose(): void {
    this.readyState = 3;
    this.onclose?.();
  }

  sentFrames(): unknown[] {
    return this.sent.map((raw) => JSON.parse(raw));
  }
}

function fakeResponse(status: number, text: string): Response {
  return {
    ok: status >= 200 && status < 300,
    status,
    text: async () => text,
  } as unknown as Response;
}

function jsonResponse(body: unknown, status = 200): Response {
  return fakeResponse(status, JSON.stringify(body));
}

interface MakeHandlersResult {
  handlers: StreamHandlers;
  calls: {
    onHello: ReturnType<typeof vi.fn>;
    onEvent: ReturnType<typeof vi.fn>;
    onRunSnapshot: ReturnType<typeof vi.fn>;
    onRunOutput: ReturnType<typeof vi.fn>;
    onResyncRequired: ReturnType<typeof vi.fn>;
    onRunResyncRequired: ReturnType<typeof vi.fn>;
    onConnectionState: ReturnType<typeof vi.fn>;
    onProtocolError: ReturnType<typeof vi.fn>;
  };
}

function makeHandlers(): MakeHandlersResult {
  const calls = {
    onHello: vi.fn(),
    onEvent: vi.fn(),
    onRunSnapshot: vi.fn(),
    onRunOutput: vi.fn(),
    onResyncRequired: vi.fn(),
    onRunResyncRequired: vi.fn(),
    onConnectionState: vi.fn(),
    onProtocolError: vi.fn(),
  };
  return { handlers: calls, calls };
}

function makeBridge(
  fetchImpl?: typeof fetch,
  options: { reconnectBaseMs?: number; reconnectMaxMs?: number } = {},
): HttpBridge {
  const connection: EngineConnection = {
    baseUrl: 'http://127.0.0.1:19876',
    token: 'tok-123',
  };
  return new HttpBridge(connection, {
    fetchImpl,
    WebSocketImpl: FakeWebSocket as unknown as typeof WebSocket,
    ...options,
  });
}

function makeEnvelope(seq: number): EventEnvelope {
  return {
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
    type: 'repo.scan_completed',
    payload: { trigger: 'manual', changed_count: 1 },
  };
}

afterEach(() => {
  FakeWebSocket.instances = [];
  vi.useRealTimers();
});

describe('HttpBridge.rpc', () => {
  it('posts JSON-RPC with bearer auth and returns result', async () => {
    const calls: Array<{ url: string; init: RequestInit }> = [];
    const fetchImpl = vi.fn(async (url: string | URL | Request, init?: RequestInit) => {
      calls.push({ url: String(url), init: init ?? {} });
      return jsonResponse({ ok: true, result: { repo_id: 'r1', latest_seq: 7 } });
    });
    const bridge = makeBridge(fetchImpl as unknown as typeof fetch);

    const result = await bridge.rpc('repo.open', { path: '/tmp/repo' });

    expect(result).toEqual({ repo_id: 'r1', latest_seq: 7 });
    expect(calls).toHaveLength(1);
    expect(calls[0]!.url).toBe('http://127.0.0.1:19876/rpc');
    expect(calls[0]!.init.method).toBe('POST');
    expect(calls[0]!.init.headers).toMatchObject({
      Authorization: 'Bearer tok-123',
      'Content-Type': 'application/json',
    });
    expect(JSON.parse(String(calls[0]!.init.body))).toEqual({
      method: 'repo.open',
      params: { path: '/tmp/repo' },
    });
  });

  it('defaults params to an empty object', async () => {
    const bodies: unknown[] = [];
    const fetchImpl = vi.fn(async (_url: string | URL | Request, init?: RequestInit) => {
      bodies.push(JSON.parse(String(init?.body)));
      return jsonResponse({ ok: true, result: [] });
    });
    const bridge = makeBridge(fetchImpl as unknown as typeof fetch);

    await bridge.rpc('refs.list');

    expect(bodies[0]).toEqual({ method: 'refs.list', params: {} });
  });

  it('maps an error envelope to RpcError code and message', async () => {
    const fetchImpl = vi.fn(async () =>
      jsonResponse({ ok: false, code: 'INVALID_PARAMS', message: 'key must not be empty' }, 400),
    );
    const bridge = makeBridge(fetchImpl as unknown as typeof fetch);

    const error = await bridge.rpc('lane.display_set', { key: '' }).catch((e: unknown) => e);

    expect(error).toBeInstanceOf(RpcError);
    expect((error as RpcError).code).toBe('INVALID_PARAMS');
    expect((error as RpcError).message).toBe('key must not be empty');
  });

  it('maps the engine nested error envelope {ok:false,error:{code,message}}', async () => {
    const fetchImpl = vi.fn(async () =>
      jsonResponse(
        { ok: false, error: { code: 'MERGE_CONFLICT', message: 'merge conflict' } },
        200,
      ),
    );
    const bridge = makeBridge(fetchImpl as unknown as typeof fetch);

    const error = await bridge.rpc('merge.execute', { gate_id: 'mg_1' }).catch((e: unknown) => e);

    expect(error).toBeInstanceOf(RpcError);
    expect((error as RpcError).code).toBe('MERGE_CONFLICT');
    expect((error as RpcError).message).toBe('merge conflict');
  });

  it('falls back to HTTP status when the body is not an RPC error envelope', async () => {
    const fetchImpl = vi.fn(async () => fakeResponse(502, 'bad gateway'));
    const bridge = makeBridge(fetchImpl as unknown as typeof fetch);

    const error = await bridge.rpc('repo.open', { path: '/x' }).catch((e: unknown) => e);

    expect(error).toBeInstanceOf(RpcError);
    expect((error as RpcError).code).toBe('HTTP_502');
    expect((error as RpcError).message).toContain('HTTP 502');
  });

  it('rejects when fetch throws a network error', async () => {
    const fetchImpl = vi.fn(async () => {
      throw new Error('connection refused');
    });
    const bridge = makeBridge(fetchImpl as unknown as typeof fetch);

    await expect(bridge.rpc('repo.open', { path: '/x' })).rejects.toThrow(/connection refused/);
  });

  it('returns null for pickRepoDirectory on web', async () => {
    const bridge = makeBridge();
    expect(bridge.kind).toBe('web');
    await expect(bridge.pickRepoDirectory()).resolves.toBeNull();
  });
});

describe('HttpBridge.connect', () => {
  it('opens the WS endpoint with the token and queues subscribe until open', () => {
    const bridge = makeBridge();
    const { handlers, calls } = makeHandlers();

    bridge.connect(handlers);
    expect(FakeWebSocket.instances).toHaveLength(1);
    const ws = FakeWebSocket.instances[0]!;
    expect(ws.url).toBe('ws://127.0.0.1:19876/ws?token=tok-123');
    expect(calls.onConnectionState).toHaveBeenCalledWith('connecting');

    bridge.subscribeEvents(5);
    expect(ws.sent).toHaveLength(0);

    ws.open();
    expect(calls.onConnectionState).toHaveBeenLastCalledWith('connected');
    expect(ws.sentFrames()).toEqual([{ type: 'subscribe', since_seq: 5 }]);

    bridge.followRun('run-1');
    expect(ws.sentFrames()).toContainEqual({ type: 'run.follow', run_id: 'run-1' });
  });

  it('queues followRun before open and sends frames in call order', () => {
    const bridge = makeBridge();
    const { handlers } = makeHandlers();
    bridge.connect(handlers);
    const ws = FakeWebSocket.instances[0]!;

    bridge.followRun('run-1');
    bridge.subscribeEvents(9);
    expect(ws.sent).toHaveLength(0);

    ws.open();
    expect(ws.sentFrames()).toEqual([
      { type: 'run.follow', run_id: 'run-1' },
      { type: 'subscribe', since_seq: 9 },
    ]);
  });

  it('replaces a pending subscribe instead of stacking it', () => {
    const bridge = makeBridge();
    const { handlers } = makeHandlers();
    bridge.connect(handlers);
    const ws = FakeWebSocket.instances[0]!;

    bridge.subscribeEvents(2);
    bridge.subscribeEvents(11);
    ws.open();

    expect(ws.sentFrames()).toEqual([{ type: 'subscribe', since_seq: 11 }]);
  });

  it('encodes the token in the query string and upgrades https to wss', () => {
    const bridge = new HttpBridge(
      { baseUrl: 'https://127.0.0.1:19876/', token: 'a/b c' },
      { WebSocketImpl: FakeWebSocket as unknown as typeof WebSocket },
    );
    const { handlers } = makeHandlers();
    bridge.connect(handlers);

    expect(FakeWebSocket.instances[0]!.url).toBe(
      'wss://127.0.0.1:19876/ws?token=a%2Fb%20c',
    );
  });

  it('sends run.input and run.resize frames when open', () => {
    const bridge = makeBridge();
    const { handlers } = makeHandlers();
    bridge.connect(handlers);
    const ws = FakeWebSocket.instances[0]!;
    ws.open();

    bridge.sendInput('run-1', 'ping', true);
    bridge.resize('run-1', 120, 40);
    bridge.unfollowRun('run-1');

    expect(ws.sentFrames()).toEqual([
      { type: 'run.input', run_id: 'run-1', text: 'ping', submit: true },
      { type: 'run.resize', run_id: 'run-1', cols: 120, rows: 40 },
      { type: 'run.unfollow', run_id: 'run-1' },
    ]);
  });

  it('ignores input/resize before the socket is open', () => {
    const bridge = makeBridge();
    const { handlers } = makeHandlers();
    bridge.connect(handlers);
    const ws = FakeWebSocket.instances[0]!;

    bridge.sendInput('run-1', 'ping', true);
    bridge.resize('run-1', 80, 24);
    expect(ws.sent).toHaveLength(0);
  });

  it('dispatches hello, events, snapshots and ignores pong', () => {
    const bridge = makeBridge();
    const { handlers, calls } = makeHandlers();
    bridge.connect(handlers);
    const ws = FakeWebSocket.instances[0]!;
    ws.open();

    ws.message({ type: 'hello', latest_seq: 12 });
    const envelope = makeEnvelope(13);
    ws.message({ type: 'event', event: envelope });
    const snapshot: Partial<AttachResult> = { run_id: 'run-1', live: true };
    ws.message({ type: 'run.snapshot', run: snapshot });
    ws.message({ type: 'pong' });

    expect(calls.onHello).toHaveBeenCalledWith(12);
    expect(calls.onEvent).toHaveBeenCalledWith(envelope);
    expect(calls.onRunSnapshot).toHaveBeenCalledWith(snapshot);
    expect(calls.onProtocolError).not.toHaveBeenCalled();
  });

  it('base64-decodes run.output bytes above 0xFF without corruption', () => {
    const bridge = makeBridge();
    const { handlers, calls } = makeHandlers();
    bridge.connect(handlers);
    const ws = FakeWebSocket.instances[0]!;
    ws.open();

    const encoded = btoa(String.fromCharCode(0, 255, 128));
    ws.message({ type: 'run.output', run_id: 'run-1', end_offset: 3, data: encoded });

    expect(calls.onRunOutput).toHaveBeenCalledTimes(1);
    const chunk = calls.onRunOutput.mock.calls[0]![0] as {
      run_id: string;
      end_offset: number;
      data: Uint8Array;
    };
    expect(chunk.run_id).toBe('run-1');
    expect(chunk.end_offset).toBe(3);
    expect(chunk.data).toBeInstanceOf(Uint8Array);
    expect(Array.from(chunk.data)).toEqual([0, 255, 128]);
  });

  it('routes RESYNC_REQUIRED to onResyncRequired, not onProtocolError', () => {
    const bridge = makeBridge();
    const { handlers, calls } = makeHandlers();
    bridge.connect(handlers);
    const ws = FakeWebSocket.instances[0]!;
    ws.open();

    ws.message({
      type: 'error',
      code: 'RESYNC_REQUIRED',
      message: 'events were pruned',
      latest_seq: 42,
    });

    expect(calls.onResyncRequired).toHaveBeenCalledWith(42, 'events were pruned');
    expect(calls.onProtocolError).not.toHaveBeenCalled();
    expect(calls.onRunResyncRequired).not.toHaveBeenCalled();
  });

  it('routes RUN_RESYNC_REQUIRED to onRunResyncRequired', () => {
    const bridge = makeBridge();
    const { handlers, calls } = makeHandlers();
    bridge.connect(handlers);
    const ws = FakeWebSocket.instances[0]!;
    ws.open();

    ws.message({
      type: 'error',
      code: 'RUN_RESYNC_REQUIRED',
      message: 'output lagged',
      run_id: 'run-9',
    });

    expect(calls.onRunResyncRequired).toHaveBeenCalledWith('run-9');
    expect(calls.onProtocolError).not.toHaveBeenCalled();
  });

  it('routes other error frames and malformed frames to onProtocolError', () => {
    const bridge = makeBridge();
    const { handlers, calls } = makeHandlers();
    bridge.connect(handlers);
    const ws = FakeWebSocket.instances[0]!;
    ws.open();

    ws.message({ type: 'error', code: 'UNKNOWN_RUN', message: 'no such run' });
    ws.onmessage?.({ data: 'not json' });

    expect(calls.onProtocolError).toHaveBeenCalledWith('ws', 'UNKNOWN_RUN', 'no such run');
    expect(calls.onProtocolError).toHaveBeenCalledWith(
      'ws',
      'INVALID_MESSAGE',
      expect.stringContaining('invalid'),
    );
  });

  it('reconnects with exponential backoff after close', () => {
    vi.useFakeTimers();
    const bridge = makeBridge(undefined, { reconnectBaseMs: 250, reconnectMaxMs: 5000 });
    const { handlers, calls } = makeHandlers();

    bridge.connect(handlers);
    const states = calls.onConnectionState.mock.calls.map((call) => call[0]);
    expect(states).toEqual(['connecting']);

    const first = FakeWebSocket.instances[0]!;
    first.open();
    expect(calls.onConnectionState).toHaveBeenLastCalledWith('connected');

    first.serverClose();
    expect(calls.onConnectionState).toHaveBeenLastCalledWith('reconnecting');
    expect(FakeWebSocket.instances).toHaveLength(1);

    vi.advanceTimersByTime(249);
    expect(FakeWebSocket.instances).toHaveLength(1);
    vi.advanceTimersByTime(1);
    expect(FakeWebSocket.instances).toHaveLength(2);

    const second = FakeWebSocket.instances[1]!;
    second.open();
    expect(calls.onConnectionState).toHaveBeenLastCalledWith('connected');
    expect(
      calls.onConnectionState.mock.calls.map((call) => call[0]),
    ).toEqual(['connecting', 'connected', 'reconnecting', 'connected']);

    // A successful open resets the backoff to the base delay.
    second.serverClose();
    vi.advanceTimersByTime(249);
    expect(FakeWebSocket.instances).toHaveLength(2);
    vi.advanceTimersByTime(1);
    expect(FakeWebSocket.instances).toHaveLength(3);
  });

  it('resets backoff after a successful reconnect and resends queued subscriptions', () => {
    vi.useFakeTimers();
    const bridge = makeBridge(undefined, { reconnectBaseMs: 250, reconnectMaxMs: 5000 });
    const { handlers } = makeHandlers();

    bridge.connect(handlers);
    const first = FakeWebSocket.instances[0]!;
    first.open();
    first.serverClose();

    bridge.subscribeEvents(20);
    vi.advanceTimersByTime(250);
    const second = FakeWebSocket.instances[1]!;
    second.open();
    expect(second.sentFrames()).toEqual([{ type: 'subscribe', since_seq: 20 }]);

    second.serverClose();
    vi.advanceTimersByTime(250);
    expect(FakeWebSocket.instances).toHaveLength(3);
  });

  it('caps the backoff at reconnectMaxMs', () => {
    vi.useFakeTimers();
    const bridge = makeBridge(undefined, { reconnectBaseMs: 250, reconnectMaxMs: 600 });
    const { handlers } = makeHandlers();
    bridge.connect(handlers);

    FakeWebSocket.instances[0]!.serverClose();
    vi.advanceTimersByTime(250);
    FakeWebSocket.instances[1]!.serverClose();
    vi.advanceTimersByTime(500);
    FakeWebSocket.instances[2]!.serverClose();
    vi.advanceTimersByTime(599);
    expect(FakeWebSocket.instances).toHaveLength(3);
    vi.advanceTimersByTime(1);
    expect(FakeWebSocket.instances).toHaveLength(4);
  });

  it('disconnect stops reconnects permanently and emits disconnected', () => {
    vi.useFakeTimers();
    const bridge = makeBridge();
    const { handlers, calls } = makeHandlers();

    bridge.connect(handlers);
    const ws = FakeWebSocket.instances[0]!;
    ws.open();

    bridge.disconnect();
    expect(calls.onConnectionState).toHaveBeenLastCalledWith('disconnected');
    expect(ws.closed).toBe(true);

    // A late close event from the socket must not schedule a reconnect.
    ws.serverClose();
    vi.advanceTimersByTime(60_000);
    expect(FakeWebSocket.instances).toHaveLength(1);
    expect(calls.onConnectionState).toHaveBeenLastCalledWith('disconnected');
  });

  it('disconnect cancels a pending reconnect timer', () => {
    vi.useFakeTimers();
    const bridge = makeBridge();
    const { handlers, calls } = makeHandlers();

    bridge.connect(handlers);
    const ws = FakeWebSocket.instances[0]!;
    ws.open();
    ws.serverClose();
    expect(calls.onConnectionState).toHaveBeenLastCalledWith('reconnecting');

    bridge.disconnect();
    vi.advanceTimersByTime(60_000);
    expect(FakeWebSocket.instances).toHaveLength(1);
    expect(calls.onConnectionState).toHaveBeenLastCalledWith('disconnected');
  });

  it('does not reconnect after disconnect while frames stay queued', () => {
    vi.useFakeTimers();
    const bridge = makeBridge();
    const { handlers } = makeHandlers();
    bridge.connect(handlers);
    bridge.disconnect();
    bridge.subscribeEvents(1);
    vi.advanceTimersByTime(10_000);
    expect(FakeWebSocket.instances).toHaveLength(1);
    expect(FakeWebSocket.instances[0]!.sent).toHaveLength(0);
  });
});
