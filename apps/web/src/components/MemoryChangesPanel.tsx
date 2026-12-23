import { useEffect, useState } from 'react';
import { useRunsStore } from '../store/runsStore';
import type { MemoryApplyResult, MemoryChange } from '../engine/types';

const EMPTY_CHANGES: MemoryChange[] = [];

export interface MemoryChangesPanelProps {
  conversationId: string;
}

export function MemoryChangesPanel({ conversationId }: MemoryChangesPanelProps) {
  const changes = useRunsStore((state) => state.memoryChanges[conversationId] ?? EMPTY_CHANGES);
  const refreshMemory = useRunsStore((state) => state.refreshMemory);
  const applyMemory = useRunsStore((state) => state.applyMemory);

  const [unchecked, setUnchecked] = useState<Record<string, boolean>>({});
  const [plan, setPlan] = useState<MemoryApplyResult | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    setUnchecked({});
    setPlan(null);
    setError(null);
    void refreshMemory(conversationId);
  }, [conversationId, refreshMemory]);

  const selectedPaths = changes
    .filter((change) => !unchecked[change.path])
    .map((change) => change.path);

  const toggle = (path: string, checked: boolean) => {
    setUnchecked((previous) => ({ ...previous, [path]: !checked }));
  };

  const onDryRun = async () => {
    if (selectedPaths.length === 0) {
      return;
    }
    setError(null);
    try {
      const result = await applyMemory(conversationId, selectedPaths, false);
      setPlan(result);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const onConfirm = async () => {
    if (selectedPaths.length === 0) {
      return;
    }
    setError(null);
    try {
      await applyMemory(conversationId, selectedPaths, true);
      setPlan(null);
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  return (
    <section className="panel" aria-label="Memory changes">
      <h3 className="panel__title">Memory changes</h3>
      {changes.length === 0 ? (
        <p className="panel__hint">No pending memory changes.</p>
      ) : (
        <ul className="panel__list">
          {changes.map((change) => (
            <li key={change.path}>
              <label>
                <input
                  type="checkbox"
                  checked={!unchecked[change.path]}
                  onChange={(event) => toggle(change.path, event.target.checked)}
                />
                {change.path}
              </label>
              <span className="panel__muted">
                {' '}
                ({change.kind}, {change.bytes} bytes)
              </span>
            </li>
          ))}
        </ul>
      )}
      <div className="panel__actions">
        <button
          type="button"
          disabled={selectedPaths.length === 0}
          onClick={() => void onDryRun()}
        >
          Apply selected (dry-run)
        </button>
        <button
          type="button"
          disabled={plan === null || selectedPaths.length === 0}
          onClick={() => void onConfirm()}
        >
          Confirm apply
        </button>
      </div>
      {plan ? (
        <div className="panel__plan">
          <h4>Planned copies ({plan.files.length})</h4>
          <ul>
            {plan.files.map((file) => (
              <li key={file.path}>
                {file.path} ({file.action}, {file.bytes} bytes) → {file.destination}
              </li>
            ))}
          </ul>
        </div>
      ) : null}
      {error ? (
        <p className="panel__error" role="alert">
          {error}
        </p>
      ) : null}
    </section>
  );
}
