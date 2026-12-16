/**
 * useDocEditorStore — open-document editor + multi-tab workbench state.
 *
 * Tabs mirror Apps: permanent Explorer + one tab per open doc (singleton).
 * Switching tabs stashes the live buffer so dirty text survives; closing a
 * dirty tab still asks before discard.
 *
 * Optimistic concurrency: save carries `meta.version` as base_version;
 * 409 `version_conflict` → `conflict=true` (refresh, never silent overwrite).
 */

import { create } from "zustand";
import * as docApi from "../../lib/doc-api";
import { log } from "../../lib/logger";
import type { DocRead } from "../../lib/doc-types";

/** edit = Tiptap; preview = read-only. Open defaults to preview. */
type EditorMode = "edit" | "preview";

/** Per-tab stash — live buffer parked when another tab (or Explorer) is focused. */
export interface DocTabStash {
  doc: DocRead;
  content: string;
  dirty: boolean;
  mode: EditorMode;
  conflict: boolean;
  saveError: string | null;
  lastSavedAt: string | null;
}

interface DocEditorState {
  doc: DocRead | null;
  content: string;
  dirty: boolean;
  saving: boolean;
  loading: boolean;
  mode: EditorMode;
  conflict: boolean;
  saveError: string | null;
  lastSavedAt: string | null;
  pendingOpenDocId: string | null;
  pendingNav:
    | { kind: "home" }
    | { kind: "library"; libraryId: string; name: string }
    | { kind: "folder"; dirId: string; name: string }
    | null;
  openingDocId: string | null;

  /** Open file tabs in mount order (Explorer is not in this list). */
  openTabIds: string[];
  /** Display names for tabs (updated when a doc loads). */
  tabLabels: Record<string, string>;
  /** Stashed buffers for background tabs. */
  tabStash: Record<string, DocTabStash>;
  /**
   * Focused workbench surface. `null` = Explorer (file browser home).
   * A doc id = that file tab is focused and owns the live editor fields.
   */
  activeTabId: string | null;
  /** Close-tab confirm when the target tab is dirty. */
  pendingCloseTabId: string | null;

  /** Pending search-hit jump applied once the rich editor mounts. */
  pendingSearchHit: { line?: number; matchText?: string } | null;
  requestOpen: (
    docId: string,
    opts?: { line?: number; matchText?: string },
  ) => Promise<"opened" | "blocked" | "failed">;
  openDoc: (docId: string) => Promise<boolean>;
  consumePendingSearchHit: () => { line?: number; matchText?: string } | null;
  confirmPendingOpen: () => Promise<void>;
  cancelPendingOpen: () => void;
  setPendingNav: (
    nav:
      | { kind: "home" }
      | { kind: "library"; libraryId: string; name: string }
      | { kind: "folder"; dirId: string; name: string }
      | null,
  ) => void;
  clearPendingNav: () => void;
  /** Focus Explorer; stash the live doc if any. */
  focusExplorer: () => void;
  /** Focus an already-open file tab (restore stash). */
  focusTab: (docId: string) => void;
  /** Close a file tab (confirm if dirty). */
  closeTab: (docId: string) => void;
  confirmPendingCloseTab: () => void;
  cancelPendingCloseTab: () => void;
  /** Close the focused doc and show Explorer (legacy; prefers closeTab). */
  closeDoc: () => void;
  setMode: (mode: EditorMode) => void;
  setContent: (content: string) => void;
  save: () => Promise<boolean>;
  reload: () => Promise<void>;
  applyMergedUpdate: (docId: string, content: string, newVersion: number) => void;
  clearSaveError: () => void;
}

function liveStash(s: DocEditorState): DocTabStash | null {
  if (!s.doc) return null;
  return {
    doc: s.doc,
    content: s.content,
    dirty: s.dirty,
    mode: s.mode,
    conflict: s.conflict,
    saveError: s.saveError,
    lastSavedAt: s.lastSavedAt,
  };
}

function applyStash(stash: DocTabStash) {
  return {
    doc: stash.doc,
    content: stash.content,
    dirty: stash.dirty,
    mode: stash.mode,
    conflict: stash.conflict,
    saveError: stash.saveError,
    lastSavedAt: stash.lastSavedAt,
    loading: false,
    openingDocId: null,
  };
}

function clearLive() {
  return {
    doc: null as DocRead | null,
    content: "",
    dirty: false,
    loading: false,
    openingDocId: null as string | null,
    mode: "preview" as EditorMode,
    conflict: false,
    saveError: null as string | null,
    lastSavedAt: null as string | null,
  };
}

export const useDocEditorStore = create<DocEditorState>((set, get) => ({
  doc: null,
  content: "",
  dirty: false,
  saving: false,
  loading: false,
  mode: "preview",
  conflict: false,
  saveError: null,
  lastSavedAt: null,
  pendingOpenDocId: null,
  pendingNav: null,
  pendingSearchHit: null,
  openingDocId: null,
  openTabIds: [],
  tabLabels: {},
  tabStash: {},
  activeTabId: null,
  pendingCloseTabId: null,

  consumePendingSearchHit: () => {
    const hit = get().pendingSearchHit;
    if (hit) set({ pendingSearchHit: null });
    return hit;
  },

  requestOpen: async (docId, opts) => {
    const hit =
      opts?.line !== undefined || opts?.matchText
        ? { line: opts.line, matchText: opts.matchText }
        : null;
    if (hit) set({ pendingSearchHit: hit });
    const s = get();
    // Already focused on this tab with live doc.
    if (s.activeTabId === docId && s.doc?.meta.doc_id === docId) {
      if (hit) set({ mode: "edit" });
      return "opened";
    }
    // Tab already open in background — restore without re-fetch.
    if (s.openTabIds.includes(docId) && s.tabStash[docId]) {
      get().focusTab(docId);
      if (hit) set({ mode: "edit" });
      return "opened";
    }
    if (s.openTabIds.includes(docId) && s.activeTabId === docId) {
      if (hit) set({ mode: "edit" });
      return "opened";
    }
    const ok = await get().openDoc(docId);
    if (ok && hit) set({ mode: "edit" });
    return ok ? "opened" : "failed";
  },

  openDoc: async (docId) => {
    const prev = get();
    // Park the live tab before replacing the editor fields.
    let tabStash = { ...prev.tabStash };
    let openTabIds = prev.openTabIds.slice();
    if (prev.doc && prev.activeTabId && prev.activeTabId !== docId) {
      const snap = liveStash(prev);
      if (snap) tabStash[prev.activeTabId] = snap;
    }
    if (!openTabIds.includes(docId)) openTabIds = [...openTabIds, docId];

    set({
      loading: true,
      openingDocId: docId,
      activeTabId: docId,
      openTabIds,
      tabStash,
      saveError: null,
      conflict: false,
      pendingOpenDocId: null,
      pendingNav: null,
      pendingCloseTabId: null,
    });
    try {
      const read = await docApi.getDoc(docId);
      if (get().openingDocId !== docId) return false;
      set((state) => {
        const nextStash = { ...state.tabStash };
        delete nextStash[docId];
        return {
          doc: read,
          content: read.content,
          dirty: false,
          loading: false,
          openingDocId: null,
          mode: "preview",
          conflict: false,
          saveError: null,
          lastSavedAt: null,
          pendingOpenDocId: null,
          pendingNav: null,
          activeTabId: docId,
          openTabIds: state.openTabIds.includes(docId)
            ? state.openTabIds
            : [...state.openTabIds, docId],
          tabLabels: { ...state.tabLabels, [docId]: read.meta.name },
          tabStash: nextStash,
        };
      });
      return true;
    } catch (e) {
      if (get().openingDocId !== docId) return false;
      log.warn(`[doc:editor] openDoc ${docId} failed:`, e);
      set({
        loading: false,
        openingDocId: null,
        saveError: e instanceof Error ? e.message : String(e),
      });
      return false;
    }
  },

  confirmPendingOpen: async () => {
    const target = get().pendingOpenDocId;
    if (!target) return;
    await get().openDoc(target);
  },

  cancelPendingOpen: () => set({ pendingOpenDocId: null }),

  setPendingNav: (nav) => set({ pendingNav: nav, pendingOpenDocId: null }),
  clearPendingNav: () => set({ pendingNav: null }),

  focusExplorer: () => {
    const s = get();
    let tabStash = { ...s.tabStash };
    if (s.doc && s.activeTabId) {
      const snap = liveStash(s);
      if (snap) tabStash[s.activeTabId] = snap;
    }
    set({
      ...clearLive(),
      activeTabId: null,
      tabStash,
      pendingOpenDocId: null,
      pendingNav: null,
      pendingCloseTabId: null,
    });
  },

  focusTab: (docId) => {
    const s = get();
    if (!s.openTabIds.includes(docId)) return;
    if (s.activeTabId === docId && s.doc?.meta.doc_id === docId) return;

    let tabStash = { ...s.tabStash };
    if (s.doc && s.activeTabId && s.activeTabId !== docId) {
      const snap = liveStash(s);
      if (snap) tabStash[s.activeTabId] = snap;
    }

    const restored = tabStash[docId];
    if (restored) {
      const nextStash = { ...tabStash };
      delete nextStash[docId];
      set({
        ...applyStash(restored),
        activeTabId: docId,
        tabStash: nextStash,
        tabLabels: {
          ...s.tabLabels,
          [docId]: restored.doc.meta.name,
        },
        pendingOpenDocId: null,
        pendingNav: null,
        pendingCloseTabId: null,
      });
      return;
    }

    // Tab listed but no stash (e.g. still opening) — just focus and fetch.
    void get().openDoc(docId);
  },

  closeTab: (docId) => {
    const s = get();
    if (!s.openTabIds.includes(docId)) return;
    const dirty =
      (s.activeTabId === docId && s.dirty) ||
      Boolean(s.tabStash[docId]?.dirty);
    if (dirty) {
      set({ pendingCloseTabId: docId, pendingOpenDocId: null, pendingNav: null });
      return;
    }
    // Drop without confirm.
    const openTabIds = s.openTabIds.filter((id) => id !== docId);
    const tabStash = { ...s.tabStash };
    delete tabStash[docId];
    const tabLabels = { ...s.tabLabels };
    delete tabLabels[docId];

    if (s.activeTabId !== docId) {
      set({ openTabIds, tabStash, tabLabels, pendingCloseTabId: null });
      return;
    }

    // Closing focused tab → prefer previous sibling, else Explorer.
    const idx = s.openTabIds.indexOf(docId);
    const nextId =
      openTabIds[Math.min(idx, openTabIds.length - 1)] ??
      openTabIds[openTabIds.length - 1] ??
      null;
    if (!nextId) {
      set({
        ...clearLive(),
        openTabIds,
        tabStash,
        tabLabels,
        activeTabId: null,
        pendingCloseTabId: null,
      });
      return;
    }
    set({ openTabIds, tabStash, tabLabels, pendingCloseTabId: null });
    get().focusTab(nextId);
  },

  confirmPendingCloseTab: () => {
    const docId = get().pendingCloseTabId;
    if (!docId) return;
    const s = get();
    const openTabIds = s.openTabIds.filter((id) => id !== docId);
    const tabStash = { ...s.tabStash };
    delete tabStash[docId];
    const tabLabels = { ...s.tabLabels };
    delete tabLabels[docId];
    const wasFocused = s.activeTabId === docId;
    const idx = s.openTabIds.indexOf(docId);
    set({
      openTabIds,
      tabStash,
      tabLabels,
      pendingCloseTabId: null,
      ...(wasFocused ? clearLive() : {}),
      ...(wasFocused ? { activeTabId: null as string | null } : {}),
    });
    if (!wasFocused) return;
    const nextId =
      openTabIds[Math.min(idx, openTabIds.length - 1)] ??
      openTabIds[openTabIds.length - 1] ??
      null;
    if (nextId) get().focusTab(nextId);
  },

  cancelPendingCloseTab: () => set({ pendingCloseTabId: null }),

  closeDoc: () => {
    const id = get().activeTabId ?? get().doc?.meta.doc_id ?? get().openingDocId;
    if (id) {
      // Force-drop even while a fetch is in flight (cancel open).
      const s = get();
      const openTabIds = s.openTabIds.filter((x) => x !== id);
      const tabStash = { ...s.tabStash };
      delete tabStash[id];
      const tabLabels = { ...s.tabLabels };
      delete tabLabels[id];
      set({
        ...clearLive(),
        openTabIds,
        tabStash,
        tabLabels,
        activeTabId: null,
        pendingCloseTabId: null,
        pendingOpenDocId: null,
        pendingNav: null,
      });
      return;
    }
    get().focusExplorer();
  },

  setMode: (mode) => set({ mode }),
  setContent: (content) => set({ content, dirty: true, conflict: false }),

  save: async () => {
    const { doc, content } = get();
    if (!doc || get().saving) return false;
    const baseVersion = doc.meta.version;
    set({ saving: true, saveError: null });
    try {
      const meta = await docApi.updateDoc(doc.meta.doc_id, {
        base_version: baseVersion,
        content,
      });
      set((s) => ({
        saving: false,
        dirty: false,
        conflict: false,
        lastSavedAt: new Date().toISOString(),
        doc: s.doc ? { ...s.doc, meta, content } : s.doc,
        tabLabels: s.doc
          ? { ...s.tabLabels, [s.doc.meta.doc_id]: meta.name ?? s.doc.meta.name }
          : s.tabLabels,
      }));
      return true;
    } catch (e) {
      const err = e as { code?: string; status?: number; message?: string };
      const isConflict = err?.status === 409 || err?.code === "version_conflict";
      set({
        saving: false,
        conflict: isConflict,
        saveError: e instanceof Error ? e.message : String(e),
      });
      log.warn("[doc:editor] save failed:", e);
      return false;
    }
  },

  reload: async () => {
    const { doc } = get();
    if (!doc) return;
    try {
      const read = await docApi.getDoc(doc.meta.doc_id);
      set({
        doc: read,
        content: read.content,
        dirty: false,
        conflict: false,
        saveError: null,
        tabLabels: { ...get().tabLabels, [read.meta.doc_id]: read.meta.name },
      });
    } catch (e) {
      log.warn("[doc:editor] reload failed:", e);
      set({ saveError: e instanceof Error ? e.message : String(e) });
    }
  },

  applyMergedUpdate: (docId, content, newVersion) => {
    const { doc, dirty, activeTabId, tabStash } = get();
    if (doc?.meta.doc_id === docId) {
      if (dirty) {
        set({ conflict: true, saveError: null });
        return;
      }
      set((s) => ({
        doc: s.doc
          ? {
              ...s.doc,
              content,
              meta: {
                ...s.doc.meta,
                version: newVersion,
                updated_at: new Date().toISOString(),
              },
            }
          : s.doc,
        content,
        dirty: false,
        conflict: false,
        saveError: null,
      }));
      return;
    }
    // Background tab stash.
    const stash = tabStash[docId];
    if (!stash) return;
    if (stash.dirty) {
      set({
        tabStash: {
          ...tabStash,
          [docId]: { ...stash, conflict: true, saveError: null },
        },
      });
      return;
    }
    set({
      tabStash: {
        ...tabStash,
        [docId]: {
          ...stash,
          content,
          dirty: false,
          conflict: false,
          saveError: null,
          doc: {
            ...stash.doc,
            content,
            meta: {
              ...stash.doc.meta,
              version: newVersion,
              updated_at: new Date().toISOString(),
            },
          },
        },
      },
    });
    void activeTabId;
  },

  clearSaveError: () => set({ saveError: null }),
}));
