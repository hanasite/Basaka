// Pure diff summary helpers for the diff review UI.

import type { FileDiff } from '../engine/types';

export interface DiffSummary {
  files: number;
  additions: number;
  deletions: number;
  binary: number;
}

export function fileStats(file: FileDiff): { additions: number; deletions: number } {
  let additions = 0;
  let deletions = 0;
  for (const hunk of file.hunks) {
    for (const line of hunk.lines) {
      if (line.kind === 'add') {
        additions += 1;
      } else if (line.kind === 'del') {
        deletions += 1;
      }
    }
  }
  return { additions, deletions };
}

export function fileDisplayPath(file: FileDiff): string {
  return file.old_path ? `${file.old_path} \u2192 ${file.path}` : file.path;
}

export function summarizeDiff(files: FileDiff[]): DiffSummary {
  let additions = 0;
  let deletions = 0;
  let binary = 0;
  for (const file of files) {
    if (file.binary) {
      binary += 1;
    }
    const stats = fileStats(file);
    additions += stats.additions;
    deletions += stats.deletions;
  }
  return { files: files.length, additions, deletions, binary };
}
