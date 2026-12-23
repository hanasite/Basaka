import { useGraphStore } from '../store/graphStore';
import { useMergeStore } from '../store/mergeStore';
import type { CommitInfo, WorktreeInfo } from '../engine/types';

function formatTimestamp(ts: number): string {
  if (!Number.isFinite(ts) || ts <= 0) {
    return 'unknown';
  }
  return new Date(ts * 1000).toISOString().replace('T', ' ').slice(0, 19);
}

function headOid(worktree: WorktreeInfo): string | null {
  return worktree.head.kind === 'unborn' ? null : worktree.head.oid;
}

export function CommitDetails() {
  const selectedOid = useGraphStore((state) => state.selectedOid);
  const commits = useGraphStore((state) => state.commits);
  const worktrees = useGraphStore((state) => state.worktrees);

  const commit: CommitInfo | undefined = selectedOid
    ? commits.find((item) => item.oid === selectedOid)
    : undefined;

  if (!commit) {
    return (
      <section className="panel" aria-label="Commit details">
        <p className="panel__hint">Select a commit to inspect it.</p>
      </section>
    );
  }

  const headWorktrees = worktrees.filter((worktree) => headOid(worktree) === commit.oid);
  const shortOid = commit.oid.slice(0, 7);

  const copyOid = () => {
    void navigator.clipboard?.writeText(commit.oid);
  };

  return (
    <section className="panel" aria-label="Commit details">
      <h3 className="panel__title">{commit.subject}</h3>
      <dl className="panel__facts">
        <dt>Commit</dt>
        <dd>
          <code title={commit.oid}>{shortOid}</code>
          <button type="button" onClick={copyOid}>
            Copy
          </button>
        </dd>
        <dt>Author</dt>
        <dd>{formatTimestamp(commit.author_ts)}</dd>
        <dt>Committer</dt>
        <dd>{formatTimestamp(commit.committer_ts)}</dd>
        <dt>Parents</dt>
        <dd>
          {commit.parents.length === 0
            ? 'none'
            : commit.parents.map((oid) => (
                <code key={oid} title={oid}>
                  {oid.slice(0, 7)}{' '}
                </code>
              ))}
        </dd>
        <dt>Refs</dt>
        <dd>{commit.refs.length === 0 ? 'none' : commit.refs.join(', ')}</dd>
        <dt>Worktrees</dt>
        <dd>
          {headWorktrees.length === 0
            ? 'none'
            : headWorktrees.map((worktree) => worktree.path).join(', ')}
        </dd>
      </dl>
      <button
        type="button"
        onClick={() => void useMergeStore.getState().openCommitDiff(commit.oid)}
      >
        Show diff
      </button>
    </section>
  );
}
