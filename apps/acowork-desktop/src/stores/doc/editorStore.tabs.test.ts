/**
 * Multi-tab workbench: Explorer + open file tabs with stash/restore.
 */
import { beforeEach, describe, expect, it, vi } from "vitest";

const getDoc = vi.fn();

vi.mock("../../lib/doc-api", () => ({
  getDoc: (...args: unknown[]) => getDoc(...args),
  updateDoc: vi.fn(),
}));

vi.mock("../../lib/logger", () => ({
  log: { warn: vi.fn(), error: vi.fn(), info: vi.fn(), debug: vi.fn() },
}));

import { useDocEditorStore } from "./editorStore";

function read(docId: string, name = docId) {
  return {
    meta: {
      doc_id: docId,
      name,
      version: 1,
      updated_at: "2026-01-01T00:00:00Z",
      created_at: "2026-01-01T00:00:00Z",
      path: `${name}.md`,
      ext: null,
      import: null,
    },
    content: `body-${docId}`,
  };
}

beforeEach(() => {
  getDoc.mockReset();
  useDocEditorStore.setState({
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
    openingDocId: null,
    openTabIds: [],
    tabLabels: {},
    tabStash: {},
    activeTabId: null,
    pendingCloseTabId: null,
  });
});

describe("doc editor tabs", () => {
  it("opens a file as a new tab and focuses it", async () => {
    getDoc.mockResolvedValueOnce(read("doc-a", "Alpha"));
    await useDocEditorStore.getState().openDoc("doc-a");
    const s = useDocEditorStore.getState();
    expect(s.openTabIds).toEqual(["doc-a"]);
    expect(s.activeTabId).toBe("doc-a");
    expect(s.doc?.meta.name).toBe("Alpha");
    expect(s.tabLabels["doc-a"]).toBe("Alpha");
  });

  it("stashes the live buffer when focusing Explorer", async () => {
    getDoc.mockResolvedValueOnce(read("doc-a", "Alpha"));
    await useDocEditorStore.getState().openDoc("doc-a");
    useDocEditorStore.getState().setContent("edited");
    useDocEditorStore.getState().focusExplorer();
    const s = useDocEditorStore.getState();
    expect(s.activeTabId).toBeNull();
    expect(s.doc).toBeNull();
    expect(s.openTabIds).toEqual(["doc-a"]);
    expect(s.tabStash["doc-a"]?.content).toBe("edited");
    expect(s.tabStash["doc-a"]?.dirty).toBe(true);
  });

  it("restores a stashed tab without re-fetch", async () => {
    getDoc.mockResolvedValueOnce(read("doc-a", "Alpha"));
    await useDocEditorStore.getState().openDoc("doc-a");
    useDocEditorStore.getState().setContent("edited");
    useDocEditorStore.getState().focusExplorer();
    useDocEditorStore.getState().focusTab("doc-a");
    const s = useDocEditorStore.getState();
    expect(s.activeTabId).toBe("doc-a");
    expect(s.content).toBe("edited");
    expect(s.dirty).toBe(true);
    expect(getDoc).toHaveBeenCalledTimes(1);
  });

  it("opens a second file without closing the first", async () => {
    getDoc
      .mockResolvedValueOnce(read("doc-a", "Alpha"))
      .mockResolvedValueOnce(read("doc-b", "Beta"));
    await useDocEditorStore.getState().openDoc("doc-a");
    useDocEditorStore.getState().setContent("a-edit");
    await useDocEditorStore.getState().openDoc("doc-b");
    const s = useDocEditorStore.getState();
    expect(s.openTabIds).toEqual(["doc-a", "doc-b"]);
    expect(s.activeTabId).toBe("doc-b");
    expect(s.tabStash["doc-a"]?.content).toBe("a-edit");
  });

  it("parks dirty close behind pendingCloseTabId", async () => {
    getDoc.mockResolvedValueOnce(read("doc-a", "Alpha"));
    await useDocEditorStore.getState().openDoc("doc-a");
    useDocEditorStore.getState().setContent("edited");
    useDocEditorStore.getState().closeTab("doc-a");
    expect(useDocEditorStore.getState().pendingCloseTabId).toBe("doc-a");
    expect(useDocEditorStore.getState().openTabIds).toEqual(["doc-a"]);
    useDocEditorStore.getState().confirmPendingCloseTab();
    expect(useDocEditorStore.getState().openTabIds).toEqual([]);
    expect(useDocEditorStore.getState().activeTabId).toBeNull();
  });
});
