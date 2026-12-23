import { useState } from 'react';
import type { FormEvent } from 'react';
import { useGraphStore } from '../store/graphStore';
import { createWorktree, removeWorktree } from '../engine/rpc';
import type { WorktreeBranch, WorktreeInfo } from '../engine/types';

type BranchMode = 'new' | 'existing' | 'detached';

function branchLabel(worktree: WorktreeInfo): string {
  if (worktree.head.kind === 'detached') {
    return 'detached';
  }
  const ref = worktree.branch_checked_out ?? worktree.head.ref_name;
  return ref.startsWith('refs/heads/') ? ref.slice('refs/heads/'.length) : ref;
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

export function WorktreePanel() {
  const worktrees = useGraphStore((state) => state.worktrees);
  const bridge = useGraphStore((state) => state.bridge);
  const refreshSnapshot = useGraphStore((state) => state.refreshSnapshot);

  const [path, setPath] = useState('');
  const [mode, setMode] = useState<BranchMode>('new');
  const [branchName, setBranchName] = useState('');
  const [startRef, setStartRef] = useState('');
  const [createError, setCreateError] = useState<string | null>(null);
  const [removeError, setRemoveError] = useState<{ id: string; message: string } | null>(null);

  const onCreate = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (!bridge) {
      setCreateError('no bridge attached');
      return;
    }
    const trimmedPath = path.trim();
    if (!trimmedPath) {
      setCreateError('path is required');
      return;
    }
    let branch: WorktreeBranch;
    if (mode === 'detached') {
      branch = 'detached';
    } else {
      const name = branchName.trim();
      if (!name) {
        setCreateError('branch name is required');
        return;
      }
      branch = mode === 'new' ? { new: name } : { existing: name };
    }
    setCreateError(null);
    try {
      await createWorktree(bridge, {
        path: trimmedPath,
        branch,
        start_ref: startRef.trim() ? startRef.trim() : undefined,
      });
      setPath('');
      setBranchName('');
      setStartRef('');
      await refreshSnapshot();
    } catch (error) {
      setCreateError(errorMessage(error));
    }
  };

  const onPick = async () => {
    if (!bridge) {
      return;
    }
    try {
      const picked = await bridge.pickRepoDirectory();
      if (picked) {
        setPath(picked);
      }
    } catch (error) {
      setCreateError(errorMessage(error));
    }
  };

  const onRemove = async (worktree: WorktreeInfo, force: boolean) => {
    if (!bridge) {
      return;
    }
    setRemoveError(null);
    try {
      await removeWorktree(bridge, { path: worktree.path, force });
      await refreshSnapshot();
    } catch (error) {
      setRemoveError({ id: worktree.id, message: errorMessage(error) });
    }
  };

  return (
    <section className="panel" aria-label="Worktrees">
      <ul className="panel__list">
        {worktrees.map((worktree) => (
          <li key={worktree.id} className="worktree-row">
            <div className="worktree-row__head">
              <span className="worktree-row__branch">{branchLabel(worktree)}</span>
              <span className={`badge ${worktree.working_state.dirty ? 'badge--dirty' : ''}`}>
                {worktree.working_state.dirty ? 'dirty' : 'clean'}
              </span>
              {worktree.is_main ? <span className="badge">main worktree</span> : null}
            </div>
            <div className="worktree-row__path">{worktree.path}</div>
            <div className="worktree-row__actions">
              <button
                type="button"
                aria-label={`Remove worktree ${worktree.path}`}
                onClick={() => void onRemove(worktree, false)}
              >
                Remove
              </button>
              {removeError?.id === worktree.id ? (
                <button type="button" onClick={() => void onRemove(worktree, true)}>
                  Force remove
                </button>
              ) : null}
            </div>
            {removeError?.id === worktree.id ? (
              <p className="panel__error" role="alert">
                {removeError.message}
              </p>
            ) : null}
          </li>
        ))}
      </ul>

      <form className="worktree-form" onSubmit={onCreate}>
        <h3 className="panel__title">New worktree</h3>
        <label>
          Path
          <input
            type="text"
            aria-label="New worktree path"
            value={path}
            onChange={(event) => setPath(event.target.value)}
          />
        </label>
        <button type="button" onClick={() => void onPick()}>
          Pick folder
        </button>
        <label>
          Branch mode
          <select
            aria-label="Branch mode"
            value={mode}
            onChange={(event) => setMode(event.target.value as BranchMode)}
          >
            <option value="new">New branch</option>
            <option value="existing">Existing branch</option>
            <option value="detached">Detached</option>
          </select>
        </label>
        {mode !== 'detached' ? (
          <label>
            Branch name
            <input
              type="text"
              aria-label="Branch name"
              value={branchName}
              onChange={(event) => setBranchName(event.target.value)}
            />
          </label>
        ) : null}
        <label>
          Start ref (optional)
          <input
            type="text"
            aria-label="Start ref"
            value={startRef}
            onChange={(event) => setStartRef(event.target.value)}
          />
        </label>
        <button type="submit">Create worktree</button>
        {createError ? (
          <p className="panel__error" role="alert">
            {createError}
          </p>
        ) : null}
      </form>
    </section>
  );
}
