import { useEffect, useState } from 'react';
import type { FormEvent } from 'react';
import { useGraphStore } from '../store/graphStore';
import { useMergeStore } from '../store/mergeStore';
import { summarizeDiff } from '../diff/model';
import type { MergeGate, MergeGateState, MergeStrategy } from '../engine/types';

function shortRef(ref: string): string {
  if (ref.startsWith('refs/heads/')) {
    return ref.slice('refs/heads/'.length);
  }
  if (ref.startsWith('refs/tags/')) {
    return `tag:${ref.slice('refs/tags/'.length)}`;
  }
  if (ref.startsWith('refs/remotes/')) {
    return ref.slice('refs/remotes/'.length);
  }
  return ref;
}

function shortOid(oid: string | null): string {
  return oid ? oid.slice(0, 7) : '\u2014';
}

function canCancel(state: MergeGateState): boolean {
  return (
    state === 'draft' ||
    state === 'preflight' ||
    state === 'conflict' ||
    state === 'stale' ||
    state === 'ready' ||
    state === 'approved'
  );
}

function canRepreflight(state: MergeGateState): boolean {
  return state === 'conflict' || state === 'stale' || state === 'failed';
}

interface GateCardProps {
  gate: MergeGate;
  diffSummary: ReturnType<typeof summarizeDiff>;
}

function GateCard({ gate, diffSummary }: GateCardProps) {
  const approve = useMergeStore((state) => state.approve);
  const execute = useMergeStore((state) => state.execute);
  const cancel = useMergeStore((state) => state.cancel);
  const reject = useMergeStore((state) => state.reject);
  const repreflight = useMergeStore((state) => state.repreflight);
  const select = useGraphStore((state) => state.select);
  const [rejectReason, setRejectReason] = useState('');

  const conflicts = gate.snapshot?.merge_tree.conflicts ?? [];
  const clean = gate.snapshot?.merge_tree.clean;

  return (
    <div className="merge-gate-card" data-gate-id={gate.id}>
      <div className="merge-gate-card__head">
        <span className="badge merge-gate-state" data-state={gate.state}>
          {gate.state}
        </span>
        <span className="merge-gate-card__refs">
          {shortRef(gate.source_ref)} {'\u2192'} {shortRef(gate.target_ref)}
        </span>
      </div>
      <div className="merge-gate-card__oids">
        <code title={gate.source_oid ?? undefined}>{shortOid(gate.source_oid)}</code>
        {' \u2192 '}
        <code title={gate.target_oid ?? undefined}>{shortOid(gate.target_oid)}</code>
        <span className="panel__muted"> ({gate.strategy})</span>
      </div>

      {gate.snapshot ? (
        <p className="merge-gate-card__preflight">
          {clean ? 'Clean merge preflight' : `Conflicts: ${conflicts.length}`}
        </p>
      ) : null}

      {conflicts.length > 0 ? (
        <ul className="panel__list merge-gate-card__conflicts" aria-label="Conflicts">
          {conflicts.map((conflict) => (
            <li key={conflict.path}>{conflict.path}</li>
          ))}
        </ul>
      ) : null}

      {gate.failure ? (
        <p className="panel__error">{`${gate.failure.error_code}: ${gate.failure.message}`}</p>
      ) : null}
      {gate.state === 'stale' && !gate.failure ? (
        <p className="panel__hint">Stale: target or source changed; re-run preflight.</p>
      ) : null}
      {gate.state === 'merging' ? (
        <p className="panel__hint">{'Merge in progress\u2026'}</p>
      ) : null}

      <p className="panel__hint">
        Diff: {diffSummary.files} files, +{diffSummary.additions} -{diffSummary.deletions}
        {diffSummary.binary > 0 ? `, ${diffSummary.binary} binary` : ''}
      </p>

      {gate.state === 'merged' && gate.result_oid ? (
        <div className="merge-gate-card__merged">
          <span>Merged: {gate.result_oid.slice(0, 7)}</span>
          <button type="button" onClick={() => select(gate.result_oid)}>
            Show in graph
          </button>
        </div>
      ) : null}

      <div className="panel__actions">
        {gate.state === 'ready' ? (
          <button type="button" onClick={() => void approve(gate.id)}>
            Approve
          </button>
        ) : null}
        {gate.state === 'approved' ? (
          <button type="button" onClick={() => void execute(gate.id)}>
            Execute merge
          </button>
        ) : null}
        {canRepreflight(gate.state) ? (
          <button type="button" onClick={() => void repreflight(gate.id)}>
            Re-preflight
          </button>
        ) : null}
        {canCancel(gate.state) ? (
          <button type="button" onClick={() => void cancel(gate.id)}>
            Cancel
          </button>
        ) : null}
      </div>

      {canRepreflight(gate.state) ? (
        <div className="merge-gate-card__reject">
          <input
            type="text"
            aria-label="Rejection reason"
            placeholder="Reason (optional)"
            value={rejectReason}
            onChange={(event) => setRejectReason(event.target.value)}
          />
          <button
            type="button"
            onClick={() =>
              void reject(gate.id, rejectReason.trim() ? rejectReason.trim() : undefined)
            }
          >
            Reject
          </button>
        </div>
      ) : null}
    </div>
  );
}

export function MergeGatePanel() {
  const refs = useGraphStore((state) => state.refs);
  const gates = useMergeStore((state) => state.gates);
  const activeGateId = useMergeStore((state) => state.activeGateId);
  const diff = useMergeStore((state) => state.diff);
  const error = useMergeStore((state) => state.error);
  const loadGates = useMergeStore((state) => state.loadGates);
  const preflightNew = useMergeStore((state) => state.preflightNew);
  const openBranchDiff = useMergeStore((state) => state.openBranchDiff);

  const branchNames = refs
    .filter((ref) => ref.kind === 'branch')
    .map((ref) => ref.name);
  const branchKey = branchNames.join('|');

  const [sourceRef, setSourceRef] = useState('');
  const [targetRef, setTargetRef] = useState('');
  const [strategy, setStrategy] = useState<MergeStrategy>('merge_commit');

  useEffect(() => {
    void loadGates();
  }, [loadGates]);

  useEffect(() => {
    if (branchNames.length === 0) {
      return;
    }
    setSourceRef((previous) =>
      previous && branchNames.includes(previous)
        ? previous
        : (branchNames.find((name) => name !== 'refs/heads/main') ?? branchNames[0]),
    );
    setTargetRef((previous) =>
      previous && branchNames.includes(previous)
        ? previous
        : branchNames.includes('refs/heads/main')
          ? 'refs/heads/main'
          : branchNames[0],
    );
  }, [branchKey]);

  const activeGate = gates.find((gate) => gate.id === activeGateId) ?? null;
  const diffSummary = summarizeDiff(diff);

  const onPreflight = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!sourceRef || !targetRef) {
      return;
    }
    const gate = await preflightNew(sourceRef, targetRef, strategy);
    if (gate) {
      await openBranchDiff(gate.source_ref, gate.target_ref);
    }
  };

  const onSelectGate = (gate: MergeGate) => {
    useMergeStore.setState({ activeGateId: gate.id });
    void openBranchDiff(gate.source_ref, gate.target_ref);
  };

  return (
    <section className="panel merge-gate-panel" aria-label="Merge gate">
      <form className="merge-gate-form" onSubmit={onPreflight}>
        <label>
          Source
          <select
            aria-label="Source branch"
            value={sourceRef}
            onChange={(event) => setSourceRef(event.target.value)}
          >
            {branchNames.map((name) => (
              <option key={name} value={name}>
                {shortRef(name)}
              </option>
            ))}
          </select>
        </label>
        <label>
          Target
          <select
            aria-label="Target branch"
            value={targetRef}
            onChange={(event) => setTargetRef(event.target.value)}
          >
            {branchNames.map((name) => (
              <option key={name} value={name}>
                {shortRef(name)}
              </option>
            ))}
          </select>
        </label>
        <label>
          Strategy
          <select
            aria-label="Strategy"
            value={strategy}
            onChange={(event) => setStrategy(event.target.value as MergeStrategy)}
          >
            <option value="merge_commit">merge_commit</option>
            <option value="fast_forward">fast_forward</option>
            <option value="squash">squash</option>
          </select>
        </label>
        <button type="submit">Preflight</button>
      </form>

      {error ? (
        <p className="panel__error" role="alert">
          {error}
        </p>
      ) : null}

      {gates.length > 0 ? (
        <ul className="panel__list merge-gate-list">
          {gates.map((gate) => (
            <li key={gate.id}>
              <button
                type="button"
                className={`merge-gate-row ${
                  gate.id === activeGateId ? 'merge-gate-row--active' : ''
                }`}
                aria-current={gate.id === activeGateId ? 'true' : undefined}
                onClick={() => onSelectGate(gate)}
              >
                {shortRef(gate.source_ref)} {'\u2192'} {shortRef(gate.target_ref)} ·{' '}
                {gate.state}
              </button>
            </li>
          ))}
        </ul>
      ) : null}

      {activeGate ? <GateCard gate={activeGate} diffSummary={diffSummary} /> : null}
    </section>
  );
}
