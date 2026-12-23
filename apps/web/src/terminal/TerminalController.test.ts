import { describe, expect, it, vi } from 'vitest';
import { TerminalController } from './TerminalController';
import type { AttachResult } from '../engine/types';

function snapshot(overrides: Partial<AttachResult> = {}): AttachResult {
  return {
    run_id: 'run1',
    live: true,
    state: 'running',
    observation: 'launch_only',
    pid: 1234,
    cols: 100,
    rows: 30,
    output: 'hello',
    truncated: false,
    output_total_bytes: 5,
    ...overrides,
  };
}

function makeController() {
  const write = vi.fn();
  const resize = vi.fn();
  const controller = new TerminalController(write, resize);
  return { controller, write, resize };
}

describe('TerminalController', () => {
  it('writes snapshot output, records lastOffset and applies dimensions', () => {
    const { controller, write, resize } = makeController();

    controller.onSnapshot(snapshot());

    const writtenText = write.mock.calls.map((call) => call[0]);
    expect(writtenText).toContain('hello');
    expect(controller.lastOffset).toBe(5);
    expect(resize).toHaveBeenCalledWith(100, 30);
    expect(controller.cols).toBe(100);
    expect(controller.rows).toBe(30);
  });

  it('clears once on the first snapshot but not on later snapshots', () => {
    const { controller, write } = makeController();

    controller.onSnapshot(snapshot({ output_total_bytes: 5, output: 'hello' }));
    const firstCalls = write.mock.calls.length;
    expect(firstCalls).toBe(2);

    write.mockClear();
    controller.onSnapshot(snapshot({ output_total_bytes: 8, output: 'helloabc' }));
    expect(write).toHaveBeenCalledTimes(1);
    expect(write).toHaveBeenCalledWith('helloabc');
    expect(controller.lastOffset).toBe(8);
  });

  it('rejects stale or duplicate chunks without writing them', () => {
    const { controller, write } = makeController();
    controller.onSnapshot(snapshot({ output_total_bytes: 5 }));
    write.mockClear();

    expect(controller.onOutput({ run_id: 'run1', end_offset: 5, data: new Uint8Array([1]) })).toBe(
      false,
    );
    expect(controller.onOutput({ run_id: 'run1', end_offset: 3, data: new Uint8Array([1]) })).toBe(
      false,
    );
    expect(write).not.toHaveBeenCalled();
    expect(controller.lastOffset).toBe(5);
  });

  it('writes in-order chunks as exact bytes, including bytes above 0xFF', () => {
    const { controller, write } = makeController();
    controller.onSnapshot(snapshot({ output_total_bytes: 5, output: '' }));
    write.mockClear();

    const binary = new Uint8Array([0, 0xff, 0x80]);
    expect(controller.onOutput({ run_id: 'run1', end_offset: 8, data: binary })).toBe(true);
    expect(write).toHaveBeenCalledTimes(1);
    const written = write.mock.calls[0][0] as Uint8Array;
    expect(written).toBeInstanceOf(Uint8Array);
    expect(Array.from(written)).toEqual([0, 0xff, 0x80]);
    expect(controller.lastOffset).toBe(8);

    expect(
      controller.onOutput({ run_id: 'run1', end_offset: 10, data: new Uint8Array([0x41]) }),
    ).toBe(true);
    expect(controller.lastOffset).toBe(10);
    expect(Array.from(write.mock.calls[1][0] as Uint8Array)).toEqual([0x41]);

    expect(
      controller.onOutput({ run_id: 'run1', end_offset: 9, data: new Uint8Array([0x42]) }),
    ).toBe(false);
    expect(write).toHaveBeenCalledTimes(2);
  });

  it('resets the terminal and writes when a snapshot has a lower offset after resync', () => {
    const { controller, write } = makeController();
    controller.onSnapshot(snapshot({ output_total_bytes: 10, output: 'ten bytes!' }));
    write.mockClear();

    controller.onSnapshot(snapshot({ output_total_bytes: 2, output: 'ok' }));

    const calls = write.mock.calls.map((call) => call[0]);
    expect(calls[0]).toBe('\x1bc');
    expect(calls).toContain('ok');
    expect(controller.lastOffset).toBe(2);
  });

  it('resets the terminal for a finished (non-live) snapshot', () => {
    const { controller, write } = makeController();
    controller.onSnapshot(snapshot({ output_total_bytes: 5, output: 'hello' }));
    write.mockClear();

    controller.onSnapshot(
      snapshot({ live: false, state: 'completed', output_total_bytes: 5, output: 'hello' }),
    );

    expect(write.mock.calls[0][0]).toBe('\x1bc');
    expect(write.mock.calls.map((call) => call[0])).toContain('hello');
    expect(controller.lastOffset).toBe(5);
  });

  it('forwards resizes and tracks cols/rows', () => {
    const { controller, resize } = makeController();

    controller.onResize(120, 40);

    expect(resize).toHaveBeenCalledWith(120, 40);
    expect(controller.cols).toBe(120);
    expect(controller.rows).toBe(40);
  });

  it('flags needsResync on run resync', () => {
    const { controller } = makeController();
    expect(controller.needsResync).toBe(false);

    controller.onResyncRequired('run1');

    expect(controller.needsResync).toBe(true);
  });
});
