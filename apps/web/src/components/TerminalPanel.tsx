import { useEffect, useRef, useState } from 'react';
import '@xterm/xterm/css/xterm.css';
import { useRunsStore } from '../store/runsStore';
import { subscribeRunStream } from '../store/uiStore';
import { TerminalController } from '../terminal/TerminalController';
import { attachRun } from '../engine/rpc';
import type { Terminal } from '@xterm/xterm';
import type { FitAddon } from '@xterm/addon-fit';

export function TerminalPanel() {
  const activeRunId = useRunsStore((state) => state.activeRunId);
  const runs = useRunsStore((state) => state.runs);
  const bridge = useRunsStore((state) => state.bridge);

  const containerRef = useRef<HTMLDivElement | null>(null);
  const [status, setStatus] = useState<'loading' | 'ready' | 'error'>('loading');
  const [error, setError] = useState<string | null>(null);

  const run = runs.find((item) => item.id === activeRunId);

  useEffect(() => {
    if (!activeRunId || !bridge) {
      return;
    }
    let disposed = false;
    let term: Terminal | null = null;
    let fitAddon: FitAddon | null = null;
    let observer: ResizeObserver | null = null;
    let unsubscribe: (() => void) | null = null;
    let controller: TerminalController | null = null;

    const onResync = async () => {
      try {
        const snapshot = await attachRun(bridge, activeRunId);
        if (!disposed) {
          controller?.onSnapshot(snapshot);
        }
      } catch (err) {
        if (!disposed) {
          setError(err instanceof Error ? err.message : String(err));
        }
      }
    };

    const setup = async () => {
      try {
        setStatus('loading');
        setError(null);
        const [{ Terminal: XTerm }, { FitAddon: XFitAddon }] = await Promise.all([
          import('@xterm/xterm'),
          import('@xterm/addon-fit'),
        ]);
        const container = containerRef.current;
        if (disposed || !container) {
          return;
        }
        term = new XTerm({ cursorBlink: true, fontSize: 13 });
        fitAddon = new XFitAddon();
        term.loadAddon(fitAddon);
        term.open(container);
        fitAddon.fit();

        controller = new TerminalController(
          (data) => {
            term?.write(data);
          },
          (cols, rows) => {
            bridge.resize(activeRunId, cols, rows);
          },
        );
        controller.onResize(term.cols, term.rows);

        term.onData((data) => {
          bridge.sendInput(activeRunId, data, false);
        });

        unsubscribe = subscribeRunStream((event) => {
          if (event.type === 'snapshot') {
            if (event.snapshot.run_id === activeRunId) {
              controller?.onSnapshot(event.snapshot);
            }
          } else if (event.type === 'output') {
            if (event.chunk.run_id === activeRunId) {
              controller?.onOutput(event.chunk);
            }
          } else if (event.type === 'resync' && event.runId === activeRunId) {
            controller?.onResyncRequired(event.runId);
            void onResync();
          }
        });

        if (typeof ResizeObserver !== 'undefined') {
          observer = new ResizeObserver(() => {
            fitAddon?.fit();
            if (term) {
              controller?.onResize(term.cols, term.rows);
            }
          });
          observer.observe(container);
        }

        setStatus('ready');
        bridge.followRun(activeRunId);
        await onResync();
      } catch (err) {
        if (!disposed) {
          setStatus('error');
          setError(err instanceof Error ? err.message : String(err));
        }
      }
    };

    void setup();

    return () => {
      disposed = true;
      unsubscribe?.();
      observer?.disconnect();
      bridge.unfollowRun(activeRunId);
      try {
        term?.dispose();
      } catch {
        // ignore dispose errors after unmount
      }
    };
  }, [activeRunId, bridge]);

  if (!activeRunId) {
    return null;
  }

  return (
    <section className="panel terminal-panel" aria-label="Terminal">
      <h3 className="panel__title">
        Run {activeRunId}
        {run ? (
          <span className="panel__muted">
            {' '}
            {run.state} · {run.observation}
          </span>
        ) : null}
      </h3>
      <div className="terminal-panel__body" ref={containerRef} />
      {status === 'loading' ? <p className="panel__hint">Loading terminal…</p> : null}
      {error ? (
        <p className="panel__error" role="alert">
          {error}
        </p>
      ) : null}
    </section>
  );
}
