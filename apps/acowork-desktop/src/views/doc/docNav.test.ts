/**
 * Self-check for doc center-pane navigation helpers.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { DOC_ROOT_DIR_ID } from "../../lib/doc-types";

const mocks = vi.hoisted(() => ({
  closeDoc: vi.fn(),
  setPendingNav: vi.fn(),
  clearPendingNav: vi.fn(),
  dirty: false,
  doc: null as { meta: { doc_id: string } } | null,
  pendingNav: null as unknown,
  selectNode: vi.fn(),
  setFocusedLibrary: vi.fn(),
  setFocusedDir: vi.fn(),
  expandDir: vi.fn(),
  focusedLibraryId: null as string | null,
  focusedDirId: null as string | null,
  nodes: {} as Record<string, { dirs: Array<{ dir_id: string; name: string }>; files: Array<{ doc_id: string; deleted: boolean }> }>,
}));

vi.mock("../../stores/doc/editorStore", () => ({
  useDocEditorStore: {
    getState: () => ({
      doc: mocks.doc,
      dirty: mocks.dirty,
      pendingNav: mocks.pendingNav,
      closeDoc: mocks.closeDoc,
      setPendingNav: mocks.setPendingNav,
      clearPendingNav: mocks.clearPendingNav,
    }),
  },
}));

vi.mock("../../stores/doc/treeStore", () => ({
  useDocTreeStore: {
    getState: () => ({
      nodes: mocks.nodes,
      focusedLibraryId: mocks.focusedLibraryId,
      focusedDirId: mocks.focusedDirId,
      selectNode: mocks.selectNode,
      setFocusedLibrary: mocks.setFocusedLibrary,
      setFocusedDir: mocks.setFocusedDir,
      expandDir: mocks.expandDir,
    }),
  },
}));

import {
  confirmPendingNav,
  enterFolder,
  enterLibrary,
  goDocHome,
  libraryIdOwningDir,
  libraryIdOwningDoc,
} from "./docNav";

beforeEach(() => {
  vi.clearAllMocks();
  mocks.dirty = false;
  mocks.doc = null;
  mocks.pendingNav = null;
  mocks.focusedLibraryId = null;
  mocks.focusedDirId = null;
  mocks.nodes = {
    [DOC_ROOT_DIR_ID]: {
      dirs: [{ dir_id: "lib-1", name: "研发" }],
      files: [],
    },
    "lib-1": {
      dirs: [{ dir_id: "dir-nested", name: "算法" }],
      files: [{ doc_id: "doc-root", deleted: false }],
    },
    "dir-nested": {
      dirs: [],
      files: [{ doc_id: "doc-nested", deleted: false }],
    },
  };
});

describe("library ownership resolution", () => {
  it("resolves a root child as itself", () => {
    expect(libraryIdOwningDir("lib-1", mocks.nodes)).toBe("lib-1");
  });

  it("walks nested folders up to the library", () => {
    expect(libraryIdOwningDir("dir-nested", mocks.nodes)).toBe("lib-1");
  });

  it("finds the library for a nested document", () => {
    expect(libraryIdOwningDoc("doc-nested", mocks.nodes)).toBe("lib-1");
  });
});

describe("goDocHome / enterLibrary", () => {
  it("clears focus and closes the editor when clean", () => {
    expect(goDocHome()).toBe("ok");
    expect(mocks.closeDoc).toHaveBeenCalled();
    expect(mocks.setFocusedLibrary).toHaveBeenCalledWith(null);
    expect(mocks.setFocusedDir).toHaveBeenCalledWith(null);
  });

  it("blocks and parks pendingNav when dirty", () => {
    mocks.doc = { meta: { doc_id: "doc-root" } };
    mocks.dirty = true;
    expect(goDocHome()).toBe("blocked");
    expect(mocks.setPendingNav).toHaveBeenCalledWith({ kind: "home" });
    expect(mocks.closeDoc).not.toHaveBeenCalled();
  });

  it("enters a library overview when clean", () => {
    expect(enterLibrary("lib-1", "研发")).toBe("ok");
    expect(mocks.closeDoc).toHaveBeenCalled();
    expect(mocks.setFocusedLibrary).toHaveBeenCalledWith("lib-1");
    expect(mocks.setFocusedDir).toHaveBeenCalledWith(null);
    expect(mocks.selectNode).toHaveBeenCalledWith({
      kind: "dir",
      id: "lib-1",
      name: "研发",
    });
    expect(mocks.expandDir).toHaveBeenCalledWith("lib-1");
  });

  it("enters a folder overview inside its library", () => {
    expect(enterFolder("dir-nested", "算法")).toBe("ok");
    expect(mocks.setFocusedLibrary).toHaveBeenCalledWith("lib-1");
    expect(mocks.setFocusedDir).toHaveBeenCalledWith("dir-nested");
    expect(mocks.selectNode).toHaveBeenCalledWith({
      kind: "dir",
      id: "dir-nested",
      name: "算法",
    });
  });

  it("applies pending library nav after confirm", () => {
    mocks.pendingNav = { kind: "library", libraryId: "lib-1", name: "研发" };
    confirmPendingNav();
    expect(mocks.clearPendingNav).toHaveBeenCalled();
    expect(mocks.setFocusedLibrary).toHaveBeenCalledWith("lib-1");
    expect(mocks.setFocusedDir).toHaveBeenCalledWith(null);
  });
});
