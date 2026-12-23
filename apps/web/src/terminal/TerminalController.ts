// Applies run stream snapshots/chunks to a terminal with offset tracking.

import type { AttachResult } from '../engine/types';
import type { RunOutputChunk } from '../bridge/types';

const TERMINAL_RESET = '\x1bc';
const TERMINAL_CLEAR = '\x1b[2J\x1b[H';

export type TerminalWrite = (data: Uint8Array | string) => void;
export type TerminalResize = (cols: number, rows: number) => void;

export class TerminalController {
  lastOffset = 0;
  needsResync = false;
  cols = 80;
  rows = 24;

  private hasSnapshot = false;

  constructor(
    private readonly write: TerminalWrite,
    private readonly resize: TerminalResize,
  ) {}

  onSnapshot(r: AttachResult): void {
    if (r.output_total_bytes < this.lastOffset || !r.live) {
      this.write(TERMINAL_RESET);
      this.lastOffset = 0;
      this.hasSnapshot = false;
    } else if (this.hasSnapshot && r.output_total_bytes === this.lastOffset) {
      // Duplicate of the snapshot we already have (e.g. RPC attach + WS follow).
      this.applyDimensions(r);
      return;
    } else if (!this.hasSnapshot) {
      this.write(TERMINAL_CLEAR);
    }

    this.hasSnapshot = true;
    if (r.output) {
      this.write(r.output);
    }
    this.lastOffset = r.output_total_bytes;
    this.applyDimensions(r);
  }

  onOutput(chunk: RunOutputChunk): boolean {
    if (chunk.end_offset <= this.lastOffset) {
      return false;
    }
    this.write(chunk.data);
    this.lastOffset = chunk.end_offset;
    return true;
  }

  onResyncRequired(_runId: string): void {
    this.needsResync = true;
  }

  onResize(cols: number, rows: number): void {
    this.cols = cols;
    this.rows = rows;
    this.resize(cols, rows);
  }

  private applyDimensions(r: AttachResult): void {
    if (r.cols > 0 && r.rows > 0 && (r.cols !== this.cols || r.rows !== this.rows)) {
      this.onResize(r.cols, r.rows);
    }
  }
}
