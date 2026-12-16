/**
 * Opening a document in the Docs view — the middleware entry point business
 * code uses to hand a `doc_id` to the doc editor.
 *
 * `docEditorStore` is doc business: the tab strip, the dirty guard and
 * "which doc owns the center pane" all live there. A PM dashboard row, a
 * workflow run panel or a preview panel rebinding itself knows only a
 * `doc_id`, so it goes through here instead of reaching into the store
 * (ADR-2 doc layering, P2 R2).
 *
 * The caller still owns navigation — `requestNavView("docs")` and any
 * "remember this library" bookkeeping — because that is the caller's shelf
 * (`layoutStore`), not the doc's.
 */

import { useDocEditorStore } from "../stores/doc/editorStore";
import { useDocTreeStore } from "../stores/doc/treeStore";

/** Mirrors `docEditorStore.requestOpen`: `blocked` means a dirty editor or a
 *  pending discard dialog held the open back; the user decides, not the caller. */
export type DocOpenResult = "opened" | "blocked" | "failed";

/**
 * Focus `docId` in the Docs view.
 *
 * An already-open tab is restored rather than re-fetched — opening a doc the
 * user has scrolled and typed into must not throw that away.
 */
export function openDocInDocsView(docId: string): Promise<DocOpenResult> {
    return useDocEditorStore.getState().requestOpen(docId);
}

/**
 * Focus the Docs home (the all-libraries grid) in the Docs view.
 *
 * Same shape as `openDocInDocsView`: business code outside the doc module
 * asks for the doc home here, instead of reaching into the doc stores.
 */
export function goDocHomeInDocsView(): void {
    useDocEditorStore.getState().focusExplorer();
    const tree = useDocTreeStore.getState();
    tree.setFocusedLibrary(null);
    tree.setFocusedDir(null);
}
