import { useState } from 'react';
import { useGraphStore } from '../store/graphStore';
import { clearLaneDisplay, setLaneDisplay } from '../engine/rpc';
import type { LaneDisplayInput } from '../engine/rpc';
import type { Lane, LaneDisplayConfig } from '../engine/types';

export function LaneSettings() {
  const lanes = useGraphStore((state) => state.lanes);
  const bridge = useGraphStore((state) => state.bridge);
  const refreshSnapshot = useGraphStore((state) => state.refreshSnapshot);
  const [error, setError] = useState<string | null>(null);

  const save = async (input: LaneDisplayInput) => {
    if (!bridge) {
      return;
    }
    setError(null);
    try {
      await setLaneDisplay(bridge, input);
      await refreshSnapshot();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const reset = async (lane: Lane) => {
    if (!bridge) {
      return;
    }
    setError(null);
    try {
      await clearLaneDisplay(bridge, lane.key);
      await refreshSnapshot();
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    }
  };

  const update = (
    lane: Lane,
    patch: Partial<Omit<LaneDisplayConfig, 'key'>>,
  ) => {
    const display = lane.display;
    void save({
      key: lane.key,
      title: patch.title !== undefined ? patch.title : display.title,
      color: patch.color !== undefined ? patch.color : display.color,
      order: patch.order !== undefined ? patch.order : display.order,
      hidden: patch.hidden !== undefined ? patch.hidden : display.hidden,
    });
  };

  return (
    <section className="panel" aria-label="Lane settings">
      {lanes.length === 0 ? (
        <p className="panel__hint">No lanes yet. Open a repository first.</p>
      ) : (
        <ul className="panel__list">
          {lanes.map((lane) => (
            <li key={lane.key} className="lane-row">
              <div className="lane-row__key">{lane.key}</div>
              <div className="lane-row__fields">
                <label>
                  Title
                  <input
                    type="text"
                    aria-label={`Title for ${lane.key}`}
                    value={lane.display.title ?? ''}
                    onChange={(event) => update(lane, { title: event.target.value || null })}
                  />
                </label>
                <label>
                  Color
                  <input
                    type="color"
                    aria-label={`Color for ${lane.key}`}
                    value={lane.display.color ?? '#4f8cff'}
                    onChange={(event) => update(lane, { color: event.target.value })}
                  />
                </label>
                <label>
                  Order
                  <input
                    type="number"
                    aria-label={`Order for ${lane.key}`}
                    value={lane.display.order ?? ''}
                    onChange={(event) =>
                      update(lane, {
                        order: event.target.value === '' ? null : Number(event.target.value),
                      })
                    }
                  />
                </label>
                <label>
                  <input
                    type="checkbox"
                    aria-label={`Hide lane ${lane.key}`}
                    checked={lane.display.hidden}
                    onChange={(event) => update(lane, { hidden: event.target.checked })}
                  />
                  Hidden
                </label>
                <button
                  type="button"
                  aria-label={`Reset lane ${lane.key}`}
                  onClick={() => void reset(lane)}
                >
                  Reset
                </button>
              </div>
            </li>
          ))}
        </ul>
      )}
      {error ? (
        <p className="panel__error" role="alert">
          {error}
        </p>
      ) : null}
    </section>
  );
}
