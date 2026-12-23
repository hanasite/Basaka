import type { CommitInfo, Lane, RefEntry, WorktreeInfo } from '../engine/types';

export type GraphCommit = CommitInfo;

export interface LayoutInput {
  commits: GraphCommit[];
  refs: RefEntry[];
  worktrees: WorktreeInfo[];
  lanes: Lane[];
  selectedOid?: string | null;
}

export interface LayoutLane {
  key: string;
  column: number;
  refName?: string;
  worktreeId?: string;
  colorIndex: number;
  hidden: boolean;
  title?: string;
}

export interface GraphEdge {
  fromOid: string;
  toOid: string;
  fromRow: number;
  toRow: number;
  fromCol: number;
  toCol: number;
}

export interface LayoutNode {
  oid: string;
  row: number;
  col: number;
  commit: GraphCommit;
  refs: string[];
  headWorktreeIds: string[];
}

export interface GraphLayout {
  nodes: LayoutNode[];
  nodesByOid: Record<string, LayoutNode>;
  lanes: LayoutLane[];
  edges: GraphEdge[];
  maxColumn: number;
  rowCount: number;
}
