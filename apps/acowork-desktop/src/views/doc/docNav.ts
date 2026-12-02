/**
 * Doc center-pane navigation — home ↔ library/folder overview ↔ open document.
 *
 * `editorStore.doc` decides editor vs empty. When empty:
 * - `focusedLibraryId == null` → All-libraries home
 * - `focusedDirId` set → that folder's overview
 * - else → library root overview
 *
 * Dirty editors block navigation the same way `requestOpen` does — the
 * pending target is stored on `editorStore.pendingNav` and confirmed by
 * the existing discard dialog.
 */

import { DOC_ROOT_DIR_ID } from "../../lib/doc-types";
import type { DocTreeNode } from "../../lib/doc-types";
import { useDocEditorStore } from "../../stores/doc/editorStore";
import { useDocTreeStore } from "../../stores/doc/treeStore";
import { dirLabel } from "../../lib/userDocs";

export type DocPendingNav =
  | { kind: "home" }
  | { kind: "library"; libraryId: string; name: string }
  | { kind: "folder"; dirId: string; name: string };

export type DocNavResult = "ok" | "blocked";

export type DirCrumb = { id: string; name: string };

/** Walk the loaded tree: which library (root child) owns `dirId`? */
export function libraryIdOwningDir(
  dirId: string,
  nodes: Record<string, DocTreeNode>,
): string | null {
  if (dirId === DOC_ROOT_DIR_ID) return null;
  const root = nodes[DOC_ROOT_DIR_ID];
  if (root?.dirs.some((d) => d.dir_id === dirId)) return dirId;
  for (const [parentId, node] of Object.entries(nodes)) {
    if (node.dirs.some((d) => d.dir_id === dirId)) {
      return libraryIdOwningDir(parentId, nodes);
    }
  }
  return null;
}

/** Which library contains this document in the loaded tree? */
export function libraryIdOwningDoc(
  docId: string,
  nodes: Record<string, DocTreeNode>,
): string | null {
  for (const [parentId, node] of Object.entries(nodes)) {
    if (node.files.some((f) => f.doc_id === docId && !f.deleted)) {
      if (parentId === DOC_ROOT_DIR_ID) return null;
      return libraryIdOwningDir(parentId, nodes);
    }
  }
  return null;
}

/** Parent dir of `dirId` in the loaded tree (`null` if unknown / root). */
export function parentDirIdOf(
  dirId: string,
  nodes: Record<string, DocTreeNode>,
): string | null {
  for (const [parentId, node] of Object.entries(nodes)) {
    if (node.dirs.some((d) => d.dir_id === dirId)) return parentId;
  }
  return null;
}

/**
 * Breadcrumb crumbs from the library down to `dirId` (inclusive).
 * Uses loaded DirMeta names; skips `root`.
 */
export function dirBreadcrumbPath(
  dirId: string,
  nodes: Record<string, DocTreeNode>,
): DirCrumb[] {
  const chain: string[] = [];
  let cursor: string | null = dirId;
  const seen = new Set<string>();
  while (cursor && cursor !== DOC_ROOT_DIR_ID && !seen.has(cursor)) {
    seen.add(cursor);
    chain.push(cursor);
    cursor = parentDirIdOf(cursor, nodes);
  }
  chain.reverse();
  return chain.map((id) => {
    const parent = parentDirIdOf(id, nodes);
    const entry =
      (parent ? nodes[parent]?.dirs.find((d) => d.dir_id === id) : null) ??
      nodes[DOC_ROOT_DIR_ID]?.dirs.find((d) => d.dir_id === id);
    // 只影响显示：面包屑的 `name` 从不参与拼路径（路径靠 `id`）。
    return { id, name: entry ? dirLabel(entry) : id };
  });
}

function libraryName(libraryId: string): string {
  const root = useDocTreeStore.getState().nodes[DOC_ROOT_DIR_ID];
  return root?.dirs.find((d) => d.dir_id === libraryId)?.name ?? libraryId;
}

function dirName(dirId: string): string {
  const nodes = useDocTreeStore.getState().nodes;
  const parent = parentDirIdOf(dirId, nodes);
  if (parent) {
    const hit = nodes[parent]?.dirs.find((d) => d.dir_id === dirId);
    if (hit) return hit.name;
  }
  return libraryName(dirId);
}

/** Expand every ancestor from the library down so the left tree matches. */
async function expandAncestors(dirId: string): Promise<void> {
  const store = useDocTreeStore.getState();
  const path = dirBreadcrumbPath(dirId, store.nodes);
  for (const crumb of path) {
    await store.expandDir(crumb.id);
  }
}

function applyGoHome() {
  useDocEditorStore.getState().closeDoc();
  const tree = useDocTreeStore.getState();
  tree.setFocusedLibrary(null);
  tree.setFocusedDir(null);
}

function applyEnterLibrary(libraryId: string, name: string) {
  useDocEditorStore.getState().closeDoc();
  const tree = useDocTreeStore.getState();
  tree.selectNode({ kind: "dir", id: libraryId, name });
  tree.setFocusedLibrary(libraryId);
  tree.setFocusedDir(null);
  void tree.expandDir(libraryId);
}

function applyEnterFolder(dirId: string, name: string) {
  useDocEditorStore.getState().closeDoc();
  const tree = useDocTreeStore.getState();
  const libId = libraryIdOwningDir(dirId, tree.nodes);
  tree.selectNode({ kind: "dir", id: dirId, name });
  if (libId) tree.setFocusedLibrary(libId);
  tree.setFocusedDir(dirId === libId ? null : dirId);
  void expandAncestors(dirId);
}

/** Close the editor and show the All-libraries grid. */
export function goDocHome(): DocNavResult {
  const ed = useDocEditorStore.getState();
  if (ed.doc && ed.dirty) {
    ed.setPendingNav({ kind: "home" });
    return "blocked";
  }
  applyGoHome();
  return "ok";
}

/** Close the editor (if any) and show a library overview in the center. */
export function enterLibrary(libraryId: string, name?: string): DocNavResult {
  const label = name ?? libraryName(libraryId);
  const ed = useDocEditorStore.getState();
  if (ed.doc && ed.dirty) {
    ed.setPendingNav({ kind: "library", libraryId, name: label });
    return "blocked";
  }
  applyEnterLibrary(libraryId, label);
  return "ok";
}

/** Open a folder overview in the center pane (and expand it in the tree). */
export function enterFolder(dirId: string, name?: string): DocNavResult {
  const label = name ?? dirName(dirId);
  const ed = useDocEditorStore.getState();
  if (ed.doc && ed.dirty) {
    ed.setPendingNav({ kind: "folder", dirId, name: label });
    return "blocked";
  }
  applyEnterFolder(dirId, label);
  return "ok";
}

/** Apply a confirmed pending nav after the user discards unsaved edits. */
export function confirmPendingNav(): void {
  const pending = useDocEditorStore.getState().pendingNav;
  if (!pending) return;
  useDocEditorStore.getState().clearPendingNav();
  if (pending.kind === "home") applyGoHome();
  else if (pending.kind === "library") applyEnterLibrary(pending.libraryId, pending.name);
  else applyEnterFolder(pending.dirId, pending.name);
}

/**
 * Remember library (+ folder) that owns an opened doc so breadcrumb "up"
 * returns to the folder overview when the doc lived in a subfolder.
 */
export function rememberLibraryForDoc(docId: string): void {
  const tree = useDocTreeStore.getState();
  const nodes = tree.nodes;
  for (const [parentId, node] of Object.entries(nodes)) {
    if (!node.files.some((f) => f.doc_id === docId && !f.deleted)) continue;
    if (parentId === DOC_ROOT_DIR_ID) return;
    const libId = libraryIdOwningDir(parentId, nodes);
    if (libId) tree.setFocusedLibrary(libId);
    tree.setFocusedDir(parentId === libId ? null : parentId);
    return;
  }
}
