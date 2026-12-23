import { useState } from 'react';
import type { FormEvent } from 'react';
import { useGraphStore } from '../store/graphStore';
import { useUiStore } from '../store/uiStore';
import type { EngineController } from '../store/engineController';

export interface StatusBarProps {
  controller?: EngineController;
}

export function StatusBar({ controller }: StatusBarProps) {
  const repoPath = useGraphStore((state) => state.repoPath);
  const graphError = useGraphStore((state) => state.error);
  const loading = useGraphStore((state) => state.loading);
  const connection = useUiStore((state) => state.connection);
  const resyncCount = useUiStore((state) => state.resyncCount);
  const lastError = useUiStore((state) => state.lastError);
  const [path, setPath] = useState('');

  const onOpenRepo = async (event: FormEvent<HTMLFormElement>) => {
    event.preventDefault();
    const target = path.trim();
    if (!target) {
      return;
    }
    await useGraphStore.getState().openRepo(target);
    controller?.ensureSubscribed();
  };

  const error = lastError ?? graphError;

  return (
    <header className="status-bar">
      <div className="status-bar__repo" title={repoPath ?? undefined}>
        {repoPath ?? 'No repository open'}
        {loading ? <span className="status-bar__loading"> (loading…)</span> : null}
      </div>
      <form className="status-bar__open" onSubmit={onOpenRepo}>
        <input
          type="text"
          aria-label="Repository path"
          placeholder="/path/to/repo"
          value={path}
          onChange={(event) => setPath(event.target.value)}
        />
        <button type="submit" disabled={!path.trim()}>
          Open repo
        </button>
      </form>
      <div className="status-bar__meta">
        <span className={`status-bar__connection status-bar__connection--${connection}`}>
          {connection}
        </span>
        <span className="status-bar__resyncs">resyncs: {resyncCount}</span>
      </div>
      {error ? (
        <div className="status-bar__error" role="alert">
          {error}
        </div>
      ) : null}
    </header>
  );
}
