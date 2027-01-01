/**
 * Pure top-down layout for chat workspace flow trees.
 *
 * Each tree hangs vertically from its root; sibling subtrees sit side by side.
 * Forest packing is a wrapping matrix: trees flow left→right and wrap to the
 * next row once a soft row budget is hit, so dozens of roots use the vertical
 * plane instead of one endless horizontal strip.
 */
import type { FlowNode, FlowTree, LaidOutNode } from "./flowTypes";

export const ROOT_W = 260;
export const MID_W = 220;
export const LEAF_W = 168;
/** Capsule height ≈ avatar + 2× inset so the ends read as true semicircles. */
export const ROOT_H = 64;
export const MID_H = 56;
export const LEAF_H = 40;
export const V_GAP = 48;
export const H_GAP = 20;
export const TREE_GAP = 72;
/** Vertical gap between wrapped forest rows. */
export const ROW_GAP = 96;
export const PAD = 48;
/** Fallback cell width when estimating columns without a viewport. */
const EST_CELL = ROOT_W + TREE_GAP;

function sizeOf(kind: FlowNode["kind"]): { w: number; h: number } {
  if (kind === "agent" || kind === "group") return { w: ROOT_W, h: ROOT_H };
  if (kind === "member") return { w: MID_W, h: MID_H };
  return { w: LEAF_W, h: LEAF_H };
}

interface Measured {
  node: FlowNode;
  w: number;
  h: number;
  children: Measured[];
  /** Subtree width including gaps between children. */
  span: number;
}

function childrenOf(nodes: FlowNode[], parentId: string): FlowNode[] {
  return nodes.filter((n) => n.parentId === parentId);
}

function measure(node: FlowNode, all: FlowNode[]): Measured {
  const { w, h } = sizeOf(node.kind);
  const kids = childrenOf(all, node.id).map((c) => measure(c, all));
  const span =
    kids.length === 0
      ? w
      : Math.max(
          w,
          kids.reduce((sum, k, i) => sum + k.span + (i > 0 ? H_GAP : 0), 0),
        );
  return { node, w, h, children: kids, span };
}

/** Depth of a measured tree in px (root through deepest leaf). */
export function treeHeight(measured: Measured): number {
  if (measured.children.length === 0) return measured.h;
  const childH = Math.max(...measured.children.map(treeHeight));
  return measured.h + V_GAP + childH;
}

function place(
  measured: Measured,
  left: number,
  top: number,
  out: LaidOutNode[],
): void {
  const x = left + (measured.span - measured.w) / 2;
  out.push({
    ...measured.node,
    x,
    y: top,
    w: measured.w,
    h: measured.h,
  });
  if (measured.children.length === 0) return;
  const kidsWidth = measured.children.reduce(
    (sum, k, i) => sum + k.span + (i > 0 ? H_GAP : 0),
    0,
  );
  let cursor = left + (measured.span - kidsWidth) / 2;
  const childTop = top + measured.h + V_GAP;
  for (const child of measured.children) {
    place(child, cursor, childTop, out);
    cursor += child.span + H_GAP;
  }
}

/**
 * Column count for a near-square matrix. Small counts stay short and wide;
 * large counts grow toward ~sqrt(n), capped so a single row never becomes a
 * filmstrip again.
 */
export function chooseForestColumns(count: number): number {
  if (count <= 1) return 1;
  if (count <= 2) return 2;
  if (count <= 4) return 2;
  if (count <= 6) return 3;
  if (count <= 12) return 4;
  if (count <= 20) return 5;
  return Math.min(6, Math.ceil(Math.sqrt(count)));
}

/**
 * Soft max width of one forest row. Prefers the live viewport when known so
 * a wide monitor uses more columns; otherwise derives from the column choice.
 */
export function rowBudgetPx(
  count: number,
  avgSpan: number,
  viewportWidth?: number,
): number {
  const cols = chooseForestColumns(count);
  const fromCols = cols * Math.max(avgSpan, ROOT_W) + (cols - 1) * TREE_GAP;
  if (viewportWidth && viewportWidth > 0) {
    // Leave pad; never force fewer than two average cells when there are
    // enough trees — otherwise a narrow pane collapses back to a filmstrip.
    const fromVp = Math.max(viewportWidth - PAD * 2, avgSpan * 2 + TREE_GAP);
    // Blend: viewport wins when it can fit the target columns; otherwise keep
    // the column-derived budget so wrapping still happens.
    return Math.max(fromVp, Math.min(fromCols, fromVp * 1.35));
  }
  return fromCols;
}

interface PackedTree {
  measured: Measured;
  height: number;
}

function packRows(
  items: PackedTree[],
  maxRowWidth: number,
): PackedTree[][] {
  const rows: PackedTree[][] = [];
  let row: PackedTree[] = [];
  let rowW = 0;

  for (const item of items) {
    const need = item.measured.span + (row.length > 0 ? TREE_GAP : 0);
    if (row.length > 0 && rowW + need > maxRowWidth) {
      rows.push(row);
      row = [item];
      rowW = item.measured.span;
    } else {
      row.push(item);
      rowW += need;
    }
  }
  if (row.length > 0) rows.push(row);
  return rows;
}

export function layoutFlowTrees(
  trees: FlowTree[],
  opts?: { viewportWidth?: number },
): {
  nodes: LaidOutNode[];
  width: number;
  height: number;
  columns: number;
} {
  const packed: PackedTree[] = [];
  for (const tree of trees) {
    const root = tree.nodes.find((n) => n.id === tree.rootId);
    if (!root) continue;
    const measured = measure(root, tree.nodes);
    packed.push({ measured, height: treeHeight(measured) });
  }

  if (packed.length === 0) {
    return { nodes: [], width: 640, height: 420, columns: 1 };
  }

  const avgSpan =
    packed.reduce((sum, p) => sum + p.measured.span, 0) / packed.length;
  const columns = chooseForestColumns(packed.length);
  const budget = rowBudgetPx(packed.length, avgSpan, opts?.viewportWidth);
  const rows = packRows(packed, Math.max(budget, EST_CELL));

  const nodes: LaidOutNode[] = [];
  let cursorY = PAD;
  let maxRight = PAD;

  for (const row of rows) {
    let cursorX = PAD;
    const rowH = Math.max(...row.map((p) => p.height));
    for (const item of row) {
      place(item.measured, cursorX, cursorY, nodes);
      cursorX += item.measured.span + TREE_GAP;
    }
    maxRight = Math.max(maxRight, cursorX - TREE_GAP);
    cursorY += rowH + ROW_GAP;
  }

  return {
    nodes,
    width: Math.max(maxRight + PAD, 640),
    height: Math.max(cursorY - ROW_GAP + PAD, 420),
    columns,
  };
}
