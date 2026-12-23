import { describe, expect, it } from 'vitest';
import { fileDisplayPath, fileStats, summarizeDiff } from './model';
import type { DiffLine, FileDiff, Hunk } from '../engine/types';

function line(
  kind: DiffLine['kind'],
  oldNo: number | null,
  newNo: number | null,
  text: string,
): DiffLine {
  return { kind, old_no: oldNo, new_no: newNo, text };
}

function hunk(lines: DiffLine[]): Hunk {
  return {
    header: '@@ -1,3 +1,3 @@',
    old_start: 1,
    old_lines: 3,
    new_start: 1,
    new_lines: 3,
    lines,
  };
}

function file(path: string, overrides: Partial<FileDiff> = {}): FileDiff {
  return { path, binary: false, hunks: [], ...overrides };
}

describe('fileStats', () => {
  it('counts additions and deletions across hunks and ignores context lines', () => {
    const diff = file('a.txt', {
      hunks: [
        hunk([
          line('ctx', 1, 1, 'same'),
          line('del', 2, null, 'old'),
          line('add', null, 2, 'new'),
          line('add', null, 3, 'newer'),
        ]),
        hunk([
          line('del', 3, null, 'gone'),
          line('ctx', 4, 4, 'same'),
        ]),
      ],
    });

    expect(fileStats(diff)).toEqual({ additions: 2, deletions: 2 });
  });

  it('returns zeros for binary files and files with no hunks', () => {
    expect(fileStats(file('logo.png', { binary: true }))).toEqual({
      additions: 0,
      deletions: 0,
    });
    expect(fileStats(file('empty.txt'))).toEqual({ additions: 0, deletions: 0 });
  });
});

describe('fileDisplayPath', () => {
  it('renders rename arrows as old -> new', () => {
    expect(fileDisplayPath(file('new.txt', { old_path: 'old.txt' }))).toBe(
      'old.txt \u2192 new.txt',
    );
  });

  it('returns the plain path when not renamed', () => {
    expect(fileDisplayPath(file('src/main.ts'))).toBe('src/main.ts');
    expect(fileDisplayPath(file('src/main.ts', { old_path: null }))).toBe('src/main.ts');
  });
});

describe('summarizeDiff', () => {
  it('returns zeros for an empty diff', () => {
    expect(summarizeDiff([])).toEqual({
      files: 0,
      additions: 0,
      deletions: 0,
      binary: 0,
    });
  });

  it('aggregates counts across files and binary files', () => {
    const files: FileDiff[] = [
      file('a.txt', {
        hunks: [
          hunk([
            line('add', null, 1, 'one'),
            line('del', 1, null, 'zero'),
          ]),
        ],
      }),
      file('b.txt', {
        hunks: [
          hunk([
            line('add', null, 1, 'x'),
            line('add', null, 2, 'y'),
          ]),
        ],
      }),
      file('img.png', { binary: true }),
    ];

    expect(summarizeDiff(files)).toEqual({
      files: 3,
      additions: 3,
      deletions: 1,
      binary: 1,
    });
  });

  it('counts binary files without contributing lines', () => {
    const files = [file('a.bin', { binary: true }), file('b.bin', { binary: true })];
    expect(summarizeDiff(files)).toEqual({
      files: 2,
      additions: 0,
      deletions: 0,
      binary: 2,
    });
  });
});
