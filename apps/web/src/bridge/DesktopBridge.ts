import { invoke } from '@tauri-apps/api/core';
import { HttpBridge } from './HttpBridge';
import type { EngineConnection, PlatformBridge, StreamHandlers } from './types';

export interface DesktopBridgeOptions {
  invokeImpl?: (command: string, args?: Record<string, unknown>) => Promise<unknown>;
}

type InvokeFn = (command: string, args?: Record<string, unknown>) => Promise<unknown>;

/**
 * Desktop platform bridge: resolves the loopback engine connection through
 * Tauri IPC (`engine_connection`) on first use, then delegates the whole data
 * plane to {@link HttpBridge}. The native folder picker is a direct IPC call.
 */
export class DesktopBridge implements PlatformBridge {
  readonly kind = 'desktop' as const;

  private readonly invokeImpl: InvokeFn;
  private bridge: HttpBridge | null = null;
  private bridgePromise: Promise<HttpBridge> | null = null;
  private queue: Array<(bridge: HttpBridge) => void> = [];
  private handlers: StreamHandlers | null = null;

  constructor(options: DesktopBridgeOptions = {}) {
    this.invokeImpl = options.invokeImpl ?? ((command, args) => invoke(command, args));
  }

  async rpc<T = unknown>(method: string, params?: Record<string, unknown>): Promise<T> {
    const bridge = await this.ensureBridge();
    return bridge.rpc<T>(method, params);
  }

  connect(handlers: StreamHandlers): void {
    this.handlers = handlers;
    this.enqueue((bridge) => bridge.connect(handlers));
  }

  disconnect(): void {
    this.enqueue((bridge) => bridge.disconnect());
  }

  subscribeEvents(sinceSeq: number): void {
    this.enqueue((bridge) => bridge.subscribeEvents(sinceSeq));
  }

  followRun(runId: string): void {
    this.enqueue((bridge) => bridge.followRun(runId));
  }

  unfollowRun(runId: string): void {
    this.enqueue((bridge) => bridge.unfollowRun(runId));
  }

  sendInput(runId: string, text: string, submit: boolean): void {
    this.enqueue((bridge) => bridge.sendInput(runId, text, submit));
  }

  resize(runId: string, cols: number, rows: number): void {
    this.enqueue((bridge) => bridge.resize(runId, cols, rows));
  }

  async pickRepoDirectory(): Promise<string | null> {
    const selected = await this.invokeImpl('pick_repo_directory');
    return typeof selected === 'string' ? selected : null;
  }

  private enqueue(op: (bridge: HttpBridge) => void): void {
    if (this.bridge) {
      op(this.bridge);
      return;
    }
    this.queue.push(op);
    void this.ensureBridge().catch(() => {
      // Failure is reported through the stream handlers by ensureBridge; any
      // subsequent rpc call retries the connection lookup.
    });
  }

  private ensureBridge(): Promise<HttpBridge> {
    if (this.bridgePromise) {
      return this.bridgePromise;
    }
    this.bridgePromise = this.loadBridge();
    void this.bridgePromise.catch(() => {});
    return this.bridgePromise;
  }

  private async loadBridge(): Promise<HttpBridge> {
    let connection: EngineConnection;
    try {
      connection = await this.loadConnection();
    } catch (error) {
      this.bridgePromise = null;
      const message = error instanceof Error ? error.message : String(error);
      this.handlers?.onConnectionState('disconnected');
      this.handlers?.onProtocolError('connection', 'CONNECTION_FAILED', message);
      throw error;
    }
    const bridge = new HttpBridge(connection);
    this.bridge = bridge;
    const queued = this.queue;
    this.queue = [];
    for (const op of queued) {
      op(bridge);
    }
    return bridge;
  }

  private async loadConnection(): Promise<EngineConnection> {
    const raw = await this.invokeImpl('engine_connection');
    if (!raw || typeof raw !== 'object') {
      throw new Error('engine_connection returned an invalid response');
    }
    const { baseUrl, token } = raw as { baseUrl?: unknown; token?: unknown };
    if (typeof baseUrl !== 'string' || typeof token !== 'string') {
      throw new Error('engine_connection response is missing baseUrl or token');
    }
    return { baseUrl, token };
  }
}
