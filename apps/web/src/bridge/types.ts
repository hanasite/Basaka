import type { AttachResult, EventEnvelope } from '../engine/types';

export interface EngineConnection {
  baseUrl: string;
  token: string;
}

export type ConnectionState = 'disconnected' | 'connecting' | 'connected' | 'reconnecting';

export interface RunOutputChunk {
  run_id: string;
  end_offset: number;
  data: Uint8Array;
}

export interface StreamHandlers {
  onHello(latestSeq: number): void;
  onEvent(e: EventEnvelope): void;
  onRunSnapshot(r: AttachResult): void;
  onRunOutput(c: RunOutputChunk): void;
  onResyncRequired(latestSeq: number, reason: string): void;
  onRunResyncRequired(runId: string): void;
  onConnectionState(s: ConnectionState): void;
  onProtocolError(op: string, code: string, message: string): void;
}

export interface PlatformBridge {
  readonly kind: 'web' | 'desktop';
  rpc<T = unknown>(method: string, params?: Record<string, unknown>): Promise<T>;
  connect(handlers: StreamHandlers): void;
  disconnect(): void;
  subscribeEvents(sinceSeq: number): void;
  followRun(runId: string): void;
  unfollowRun(runId: string): void;
  sendInput(runId: string, text: string, submit: boolean): void;
  resize(runId: string, cols: number, rows: number): void;
  pickRepoDirectory(): Promise<string | null>;
}

export class RpcError extends Error {
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.name = 'RpcError';
    this.code = code;
  }
}
