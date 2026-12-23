import { useMergeStore } from '../store/mergeStore';
import { fileDisplayPath, fileStats } from '../diff/model';
import type { FileDiff } from '../engine/types';

function isFileSelected(file: FileDiff, selectedFilePath: string | null): boolean {
  return selectedFilePath === file.path;
}

export function DiffView() {
  const diff = useMergeStore((state) => state.diff);
  const selectedFilePath = useMergeStore((state) => state.selectedFilePath);
  const readFiles = useMergeStore((state) => state.readFiles);
  const selectFile = useMergeStore((state) => state.selectFile);
  const markFileRead = useMergeStore((state) => state.markFileRead);

  const activeFile =
    diff.find((file) => isFileSelected(file, selectedFilePath)) ?? diff[0] ?? null;

  return (
    <section className="panel diff-view" aria-label="Diff review">
      {diff.length === 0 ? (
        <p className="panel__hint">No changes to review</p>
      ) : (
        <div className="diff-view__body">
          <ul className="diff-view__files">
            {diff.map((file) => {
              const stats = fileStats(file);
              const isActive = activeFile?.path === file.path;
              return (
                <li key={file.path}>
                  <button
                    type="button"
                    className={`diff-view__file-row ${
                      isActive ? 'diff-view__file-row--active' : ''
                    }`}
                    aria-current={isActive ? 'true' : undefined}
                    onClick={() => selectFile(file.path)}
                  >
                    <span className="diff-view__path">{fileDisplayPath(file)}</span>
                    {file.binary ? (
                      <span className="diff-view__stat">binary</span>
                    ) : (
                      <span className="diff-view__stat">
                        +{stats.additions} -{stats.deletions}
                      </span>
                    )}
                    {readFiles[file.path] ? (
                      <span className="diff-view__read">{'\u2713'}</span>
                    ) : null}
                  </button>
                </li>
              );
            })}
          </ul>
          {activeFile ? (
            <div className="diff-view__file">
              <header className="diff-view__file-header">
                <h4 className="panel__title">{fileDisplayPath(activeFile)}</h4>
                <button type="button" onClick={() => markFileRead(activeFile.path)}>
                  Mark read
                </button>
              </header>
              {activeFile.binary ? (
                <p className="diff-view__binary-notice">Binary file</p>
              ) : (
                activeFile.hunks.map((hunk, hunkIndex) => (
                  <div key={`${activeFile.path}-hunk-${hunkIndex}`} className="diff-hunk">
                    <div className="diff-hunk__header">{hunk.header}</div>
                    {hunk.lines.map((line, lineIndex) => (
                      <div
                        key={lineIndex}
                        className={`diff-line diff-${line.kind}`}
                        data-kind={line.kind}
                      >
                        <span className="diff-line__no">{line.old_no ?? ''}</span>
                        <span className="diff-line__no">{line.new_no ?? ''}</span>
                        <span className="diff-line__text">{line.text}</span>
                      </div>
                    ))}
                  </div>
                ))
              )}
            </div>
          ) : null}
        </div>
      )}
    </section>
  );
}
