import type { AttachResult, EventEnvelope } from '../engine/types';
import {
  RpcError,
  type ConnectionState,
  type EngineConnection,
  type PlatformBridge,
  type StreamHandlers,
} from './types';

export { RpcError } from './types';

export interface HttpBridgeOptions {
  fetchImpl?: typeof fetch;
  WebSocketImpl?: typeof WebSocket;
  reconnectBaseMs?: number;
  reconnectMaxMs?: number;
}

interface Frame {
  type: string;
  [key: string]: unknown;
}

const WS_OPEN = 1;

function stripTrailingSlash(url: string): string {
  return url.replace(/\/+$/, '');
}

function websocketUrl(baseUrl: string, token: string): string {
  const wsBase = stripTrailingSlash(baseUrl).replace(/^http/, 'ws');
  return `${wsBase}/ws?token=${encodeURIComponent(token)}`;
}

function decodeBase64(data: string): Uint8Array {
  const binary = atob(data);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return bytes;
}

// Engine RPC errors arrive as `{ok:false, error:{code,message}}`; some
// transports/tests use the flat `{ok:false, code, message}` shape. Accept both.
function rpcErrorFromBody(method: string, body: unknown): RpcError | null {
  if (!body || typeof body !== 'object') {
    return null;
  }
  const envelope = body as {
    code?: unknown;
    message?: unknown;
    error?: { code?: unknown; message?: unknown } | null;
  };
  const nested =
    envelope.error && typeof envelope.error === 'object' ? envelope.error : null;
  const code =
    typeof envelope.code === 'string'
      ? envelope.code
      : typeof nested?.code === 'string'
        ? nested.code
        : null;
  if (code === null) {
    return null;
  }
  const message =
    typeof envelope.message === 'string'
      ? envelope.message
      : typeof nested?.message === 'string'
        ? nested.message
        : `RPC ${method} failed with code ${code}`;
  return new RpcError(code, message);
}

export class HttpBridge implements PlatformBridge {
  readonly kind = 'web' as const;

  private readonly baseUrl: string;
  private readonly token: string;
  private readonly fetchImpl: typeof fetch;
  private readonly WebSocketImpl: typeof WebSocket | undefined;
  private readonly reconnectBaseMs: number;
  private readonly reconnectMaxMs: number;

  private handlers: StreamHandlers | null = null;
  private ws: WebSocket | null = null;
  private state: ConnectionState = 'disconnected';
  private manualClose = false;
  private reconnectAttempt = 0;
  private reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  private pendingFrames: Frame[] = [];

  constructor(connection: EngineConnection, options: HttpBridgeOptions = {}) {
    this.baseUrl = stripTrailingSlash(connection.baseUrl);
    this.token = connection.token;
    this.fetchImpl = options.fetchImpl ?? ((input, init) => fetch(input, init));
    this.WebSocketImpl = options.WebSocketImpl;
    this.reconnectBaseMs = options.reconnectBaseMs ?? 250;
    this.reconnectMaxMs = options.reconnectMaxMs ?? 5000;
  }

  async rpc<T = unknown>(method: string, params?: Record<string, unknown>): Promise<T> {
    const response = await this.fetchImpl(`${this.baseUrl}/rpc`, {
      method: 'POST',
      headers: {
        Authorization: `Bearer ${this.token}`,
        'Content-Type': 'application/json',
      },
      body: JSON.stringify({ method, params: params ?? {} }),
    });
    const text = await response.text();
    let body: unknown = null;
    if (text) {
      try {
        body = JSON.parse(text);
      } catch {
        body = null;
      }
    }
    if (response.ok && body && typeof body === 'object') {
      const envelope = body as { ok?: unknown; result?: unknown };
      if (envelope.ok === true) {
        return envelope.result as T;
      }
      const error = rpcErrorFromBody(method, body);
      if (error) {
        throw error;
      }
    } else if (body && typeof body === 'object') {
      const error = rpcErrorFromBody(method, body);
      if (error) {
        throw error;
      }
    }
    throw new RpcError(
      `HTTP_${response.status}`,
      `HTTP ${response.status}${text ? `: ${text}` : ''}`,
    );
  }

  connect(handlers: StreamHandlers): void {
    this.handlers = handlers;
    this.manualClose = false;
    this.reconnectAttempt = 0;
    this.clearReconnectTimer();
    if (this.ws) {
      const previous = this.ws;
      this.ws = null;
      previous.close();
    }
    this.emitState('connecting');
    this.openSocket();
  }

  disconnect(): void {
    this.manualClose = true;
    this.clearReconnectTimer();
    const socket = this.ws;
    this.ws = null;
    if (socket) {
      socket.close();
    }
    this.pendingFrames = [];
    this.emitState('disconnected');
  }

  subscribeEvents(sinceSeq: number): void {
    this.sendOrQueue({ type: 'subscribe', since_seq: sinceSeq }, true);
  }

  followRun(runId: string): void {
    if (this.isOpen()) {
      this.sendRaw({ type: 'run.follow', run_id: runId });
      return;
    }
    const exists = this.pendingFrames.some(
      (frame) => frame.type === 'run.follow' && frame.run_id === runId,
    );
    if (!exists) {
      this.pendingFrames.push({ type: 'run.follow', run_id: runId });
    }
  }

  unfollowRun(runId: string): void {
    this.pendingFrames = this.pendingFrames.filter(
      (frame) => !(frame.type === 'run.follow' && frame.run_id === runId),
    );
    if (this.isOpen()) {
      this.sendRaw({ type: 'run.unfollow', run_id: runId });
    }
  }

  sendInput(runId: string, text: string, submit: boolean): void {
    if (this.isOpen()) {
      this.sendRaw({ type: 'run.input', run_id: runId, text, submit });
    }
  }

  resize(runId: string, cols: number, rows: number): void {
    if (this.isOpen()) {
      this.sendRaw({ type: 'run.resize', run_id: runId, cols, rows });
    }
  }

  async pickRepoDirectory(): Promise<string | null> {
    return null;
  }

  private isOpen(): boolean {
    return this.ws !== null && this.ws.readyState === WS_OPEN;
  }

  private emitState(state: ConnectionState): void {
    if (this.state === state) {
      return;
    }
    this.state = state;
    this.handlers?.onConnectionState(state);
  }

  private openSocket(): void {
    const WebSocketCtor = this.WebSocketImpl ?? globalThis.WebSocket;
    if (!WebSocketCtor) {
      this.scheduleReconnect();
      return;
    }
    let socket: WebSocket;
    try {
      socket = new WebSocketCtor(websocketUrl(this.baseUrl, this.token));
    } catch (error) {
      this.handlers?.onProtocolError(
        'ws',
        'CONNECT_FAILED',
        error instanceof Error ? error.message : String(error),
      );
      this.scheduleReconnect();
      return;
    }
    this.ws = socket;

    socket.onopen = () => {
      if (this.ws !== socket) {
        return;
      }
      this.reconnectAttempt = 0;
      this.emitState('connected');
      this.flushPendingFrames();
    };

    socket.onmessage = (event) => {
      if (this.ws !== socket) {
        return;
      }
      this.handleMessage(event.data);
    };

    socket.onclose = () => {
      if (this.ws !== socket) {
        return;
      }
      this.ws = null;
      if (this.manualClose) {
        return;
      }
      this.emitState('reconnecting');
      this.scheduleReconnect();
    };

    socket.onerror = () => {
      // The close event that follows drives reconnection.
    };
  }

  private scheduleReconnect(): void {
    if (this.manualClose || this.reconnectTimer !== null) {
      return;
    }
    const delay = Math.min(
      this.reconnectBaseMs * 2 ** this.reconnectAttempt,
      this.reconnectMaxMs,
    );
    this.reconnectAttempt += 1;
    this.reconnectTimer = setTimeout(() => {
      this.reconnectTimer = null;
      if (this.manualClose) {
        return;
      }
      this.openSocket();
    }, delay);
  }

  private clearReconnectTimer(): void {
    if (this.reconnectTimer !== null) {
      clearTimeout(this.reconnectTimer);
      this.reconnectTimer = null;
    }
  }

  private sendRaw(frame: Frame): void {
    this.ws?.send(JSON.stringify(frame));
  }

  private sendOrQueue(frame: Frame, replaceSameType: boolean): void {
    if (this.isOpen()) {
      this.sendRaw(frame);
      return;
    }
    if (replaceSameType) {
      this.pendingFrames = this.pendingFrames.filter((pending) => pending.type !== frame.type);
    }
    this.pendingFrames.push(frame);
  }

  private flushPendingFrames(): void {
    const frames = this.pendingFrames;
    this.pendingFrames = [];
    for (const frame of frames) {
      this.sendRaw(frame);
    }
  }

  private handleMessage(raw: unknown): void {
    const handlers = this.handlers;
    if (!handlers) {
      return;
    }
    if (typeof raw !== 'string') {
      handlers.onProtocolError('ws', 'INVALID_MESSAGE', 'invalid frame: expected text JSON');
      return;
    }
    let message: Record<string, unknown>;
    try {
      const parsed: unknown = JSON.parse(raw);
      if (!parsed || typeof parsed !== 'object' || Array.isArray(parsed)) {
        throw new Error('frame is not an object');
      }
      message = parsed as Record<string, unknown>;
    } catch {
      handlers.onProtocolError('ws', 'INVALID_MESSAGE', 'invalid JSON frame');
      return;
    }

    switch (message.type) {
      case 'hello':
        handlers.onHello(Number(message.latest_seq));
        break;
      case 'event':
        handlers.onEvent(message.event as EventEnvelope);
        break;
      case 'run.snapshot':
        handlers.onRunSnapshot(message.run as AttachResult);
        break;
      case 'run.output': {
        let data: Uint8Array;
        try {
          data = decodeBase64(String(message.data ?? ''));
        } catch {
          handlers.onProtocolError('ws', 'INVALID_MESSAGE', 'invalid base64 in run.output');
          return;
        }
        handlers.onRunOutput({
          run_id: String(message.run_id),
          end_offset: Number(message.end_offset),
          data,
        });
        break;
      }
      case 'error': {
        const code = String(message.code ?? 'INTERNAL');
        const text = String(message.message ?? '');
        if (code === 'RESYNC_REQUIRED') {
          handlers.onResyncRequired(Number(message.latest_seq), text);
        } else if (code === 'RUN_RESYNC_REQUIRED') {
          handlers.onRunResyncRequired(String(message.run_id));
        } else {
          handlers.onProtocolError('ws', code, text);
        }
        break;
      }
      case 'pong':
        break;
      default:
        handlers.onProtocolError(
          'ws',
          'INVALID_MESSAGE',
          `unknown frame type: ${String(message.type)}`,
        );
    }
  }
}
