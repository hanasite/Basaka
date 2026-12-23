import { afterEach, beforeEach, describe, expect, it } from 'vitest';
import { cleanup, fireEvent, render, screen } from '@testing-library/react';
import { DiffView } from './DiffView';
import { resetMergeStore, useMergeStore } from '../store/mergeStore';
import type { FileDiff } from '../engine/types';

const diffs: FileDiff[] = [
  {
    path: 'src/a.txt',
    binary: false,
    hunks: [
      {
        header: '@@ -1,2 +1,2 @@',
        old_start: 1,
        old_lines: 2,
        new_start: 1,
        new_lines: 2,
        lines: [
          { kind: 'ctx', old_no: 1, new_no: 1, text: 'same line' },
          { kind: 'del', old_no: 2, new_no: null, text: 'old line' },
          { kind: 'add', old_no: null, new_no: 2, text: 'new line' },
        ],
      },
    ],
  },
  {
    path: 'src/new-name.txt',
    old_path: 'src/old-name.txt',
    binary: false,
    hunks: [
      {
        header: '@@ -1,0 +1,1 @@',
        old_start: 1,
        old_lines: 0,
        new_start: 1,
        new_lines: 1,
        lines: [{ kind: 'add', old_no: null, new_no: 1, text: 'renamed content' }],
      },
    ],
  },
  {
    path: 'assets/img.png',
    binary: true,
    hunks: [],
  },
];

beforeEach(() => {
  resetMergeStore();
});

afterEach(() => {
  cleanup();
  resetMergeStore();
});

describe('DiffView', () => {
  it('shows an empty state when there is no diff', () => {
    render(<DiffView />);
    expect(screen.getByLabelText('Diff review')).toBeTruthy();
    expect(screen.getByText('No changes to review')).toBeTruthy();
  });

  it('renders files with stats and rename display paths', () => {
    useMergeStore.setState({ diff: diffs, selectedFilePath: diffs[0].path });
    render(<DiffView />);

    expect(screen.getAllByText('src/a.txt').length).toBeGreaterThanOrEqual(1);
    expect(screen.getByText('+1 -1')).toBeTruthy();
    expect(screen.getByText('binary')).toBeTruthy();
    expect(screen.getByText('src/old-name.txt \u2192 src/new-name.txt')).toBeTruthy();

    const review = screen.getByLabelText('Diff review');
    expect(review.textContent).toContain('@@ -1,2 +1,2 @@');
    expect(review.textContent).toContain('same line');
    expect(review.textContent).toContain('old line');
    expect(review.textContent).toContain('new line');
  });

  it('renders lines with kinds, classes and old/new line numbers', () => {
    useMergeStore.setState({ diff: diffs, selectedFilePath: diffs[0].path });
    const { container } = render(<DiffView />);

    const addLine = container.querySelector('[data-kind="add"]');
    expect(addLine).toBeTruthy();
    expect(addLine?.className).toContain('diff-line');
    expect(addLine?.className).toContain('diff-add');
    expect(addLine?.textContent).toContain('new line');
    expect(addLine?.textContent).toContain('2');

    const delLine = container.querySelector('[data-kind="del"]');
    expect(delLine?.className).toContain('diff-del');
    expect(delLine?.textContent).toContain('old line');

    const ctxLine = container.querySelector('[data-kind="ctx"]');
    expect(ctxLine?.className).toContain('diff-ctx');
    expect(ctxLine?.textContent).toContain('same line');
  });

  it('selects a file and shows the binary notice for binary files', () => {
    useMergeStore.setState({ diff: diffs, selectedFilePath: diffs[0].path });
    render(<DiffView />);

    fireEvent.click(screen.getByText('src/old-name.txt \u2192 src/new-name.txt'));
    expect(useMergeStore.getState().selectedFilePath).toBe(diffs[1].path);
    expect(screen.getByText('renamed content')).toBeTruthy();

    fireEvent.click(screen.getByText('assets/img.png'));
    expect(useMergeStore.getState().selectedFilePath).toBe(diffs[2].path);
    expect(screen.getByText('Binary file')).toBeTruthy();
    expect(screen.queryByText('renamed content')).toBeNull();
  });

  it('marks the selected file as read and shows a check mark', () => {
    useMergeStore.setState({ diff: diffs, selectedFilePath: diffs[0].path });
    render(<DiffView />);

    expect(screen.queryByText('\u2713')).toBeNull();
    fireEvent.click(screen.getByRole('button', { name: 'Mark read' }));

    expect(useMergeStore.getState().readFiles).toEqual({ 'src/a.txt': true });
    expect(screen.getByText('\u2713')).toBeTruthy();
  });
});
