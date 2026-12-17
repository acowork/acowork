/**
 * fileEditorStore — document-preview tabs skip the base64 JSON read.
 *
 * The preview plan's frontend half stands or falls on this: opening a
 * pdf/docx/xlsx/pptx tab must NOT fetch the `/workspaces/file` JSON
 * endpoint (base64 body through the LLM-visible read path) — the viewer
 * pulls raw bytes from the blob route on its own. What the store still
 * owes the tab: instant `loading:false` and an inferred `mimeType` so
 * FileEditorPanel can branch on it.
 *
 * `refreshFile` closes the other half of the loop: any disk reload must
 * invalidate the blob LRU (otherwise every cached preview goes stale) and
 * bump `previewSeq` so mounted viewers re-fetch.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";

const h = vi.hoisted(() => ({
  invalidate: vi.fn(),
}));

vi.mock("../lib/workspaceFileBlob", () => ({
  invalidateWorkspaceFileBlob: h.invalidate,
  primeWorkspaceFileBlob: vi.fn(),
  fetchWorkspaceFileBlob: vi.fn(),
  fetchWorkspaceFileBlobUrl: vi.fn(),
  saveWorkspaceFileToDisk: vi.fn(),
  openWorkspaceFileExternally: vi.fn(),
}));
vi.mock("../lib/config", () => ({
  getGatewayUrl: () => "http://gw.test",
  DEFAULT_GATEWAY_URL: "http://gw.test",
}));

import { useFileEditorStore, isDocPreviewFile } from "./fileEditorStore";

const fetchSpy = vi.fn();

beforeEach(() => {
  useFileEditorStore.setState({ openFiles: [], activeFileId: null });
  h.invalidate.mockClear();
  fetchSpy.mockReset();
  vi.stubGlobal("fetch", fetchSpy);
});

function tab(relPath: string) {
  const id = `a1:ws1:${relPath}`;
  return useFileEditorStore.getState().openFiles.find((f) => f.id === id)!;
}

describe("isDocPreviewFile", () => {
  it("covers the no-base64 extensions but not csv", () => {
    for (const n of [
      "a.PDF",
      "a.docx",
      "a.doc",
      "a.xlsx",
      "a.xls",
      "a.pptx",
      "a.ppt",
      "a.figcraft",
      "a.deckcraft",
      "a.vectorcraft",
      "a.dng",
      "a.cr3",
      "a.heic",
      "a.psd",
      "a.ai",
      "a.eps",
    ]) {
      expect(isDocPreviewFile(n)).toBe(true);
    }
    // csv and the formats with a built-in viewer keep their read path.
    for (const n of ["a.csv", "a.md", "a.png", "a.svg", "notes.txt"]) {
      expect(isDocPreviewFile(n)).toBe(false);
    }
  });
});

describe("a fresh tab invalidates the blob LRU", () => {
  it("openPreview / openFile both drop the cached bytes; a tab switch does not", async () => {
    fetchSpy.mockResolvedValue({
      ok: true,
      json: async () => ({ content: "", size: 0, mimeType: "image/svg+xml" }),
    });
    await useFileEditorStore.getState().openPreview("a1", "ws1", "assets/app-icon.svg");
    await useFileEditorStore.getState().openFile("a1", "ws1", "assets/logo.svg");
    expect(h.invalidate.mock.calls).toEqual([
      ["a1", "ws1", "assets/app-icon.svg"],
      ["a1", "ws1", "assets/logo.svg"],
    ]);
    // Already open → switching tabs is a cache hit, not a disk read.
    h.invalidate.mockClear();
    await useFileEditorStore.getState().openPreview("a1", "ws1", "assets/app-icon.svg");
    await useFileEditorStore.getState().openFile("a1", "ws1", "assets/logo.svg");
    expect(h.invalidate).not.toHaveBeenCalled();
  });
});

describe("document tabs skip the base64 content load", () => {
  it("openPreview on a pdf produces a ready, contentless tab with an inferred MIME — no fetch", async () => {
    await useFileEditorStore.getState().openPreview("a1", "ws1", "docs/report.pdf");
    expect(fetchSpy).not.toHaveBeenCalled();
    const f = tab("docs/report.pdf");
    expect(f.loading).toBe(false);
    expect(f.content).toBe("");
    expect(f.mimeType).toBe("application/pdf");
  });

  it("openFile on an xlsx (edit intent) takes the same skip — no Monaco path exists", async () => {
    await useFileEditorStore.getState().openFile("a1", "ws1", "docs/budget.xlsx");
    expect(fetchSpy).not.toHaveBeenCalled();
    const f = tab("docs/budget.xlsx");
    expect(f.loading).toBe(false);
    expect(f.mimeType).toBe(
      "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    );
  });

  it("csv still loads text content through the JSON endpoint", async () => {
    fetchSpy.mockResolvedValue({
      ok: true,
      json: async () => ({ content: "a,b\n1,2", size: 8, mimeType: "text/csv" }),
    } as unknown as Response);
    await useFileEditorStore.getState().openFile("a1", "ws1", "docs/data.csv");
    expect(fetchSpy).toHaveBeenCalledTimes(1);
    const f = tab("docs/data.csv");
    expect(f.content).toBe("a,b\n1,2");
  });

  it("openPreview on a figcraft file skips the JSON read", async () => {
    await useFileEditorStore.getState().openPreview("a1", "ws1", "designs/home.figcraft");
    expect(fetchSpy).not.toHaveBeenCalled();
    const f = tab("designs/home.figcraft");
    expect(f.loading).toBe(false);
    expect(f.content).toBe("");
    expect(f.mimeType).toBe("application/x-figcraft");
    expect(f.mode).toBe("preview");
  });

  it("unknown document extensions still skip (empty MIME, viewer branches on name)", async () => {
    await useFileEditorStore.getState().openFile("a1", "ws1", "old.doc");
    expect(fetchSpy).not.toHaveBeenCalled();
    expect(tab("old.doc").mimeType).toBe("application/msword");
  });
});

describe("refreshFile invalidates the blob feed", () => {
  it("a doc tab refresh bumps previewSeq without touching the JSON endpoint", async () => {
    await useFileEditorStore.getState().openPreview("a1", "ws1", "docs/report.pdf");
    h.invalidate.mockClear();
    await useFileEditorStore.getState().refreshFile("a1:ws1:docs/report.pdf");
    expect(h.invalidate).toHaveBeenCalledWith("a1", "ws1", "docs/report.pdf");
    expect(fetchSpy).not.toHaveBeenCalled();
    expect(tab("docs/report.pdf").previewSeq).toBe(1);
  });

  it("a text tab refresh ALSO invalidates the blob cache (image previews share it)", async () => {
    await useFileEditorStore.getState().openFile("a1", "ws1", "docs/logo.png");
    // openFile for a non-doc file DID fetch; clear the noise and re-stub.
    fetchSpy.mockClear();
    fetchSpy.mockResolvedValue({
      ok: true,
      json: async () => ({ content: "QUJD", size: 3, mimeType: "image/png" }),
    } as unknown as Response);
    h.invalidate.mockClear();
    await useFileEditorStore.getState().refreshFile("a1:ws1:docs/logo.png");
    expect(h.invalidate).toHaveBeenCalledWith("a1", "ws1", "docs/logo.png");
    expect(fetchSpy).toHaveBeenCalledTimes(1);
    // Text/image tabs bump the same seq so preview consumers re-read.
    expect(tab("docs/logo.png").previewSeq).toBe(1);
  });
});

/**
 * `refreshDoc` — the doc-preview tab's right-click Refresh. Mirrors the two
 * load paths `openDocEntry` established: a Markdown body re-reads through the
 * doc proxy (`GET /api/doc/docs/{id}`); an imported entry has no body read at
 * all — its bytes live in the blob LRU under the `__doc__` sentinel, so the
 * refresh drops that cache entry and bumps `previewSeq` for the mounted viewer.
 */
describe("refreshDoc (doc-service preview tabs)", () => {
  const docTab = (id: string) =>
    useFileEditorStore.getState().openFiles.find((f) => f.id === id)!;

  const mdRead = (content: string, version: number) =>
    ({
      ok: true,
      json: async () => ({
        meta: {
          doc_id: "doc-1",
          name: "纪要",
          version,
          created_at: "2026-01-01T00:00:00Z",
          updated_at: "2026-01-01T00:00:00Z",
          deleted: false,
          ext: null,
        },
        content,
        path: "研发/纪要.md",
      }),
    }) as unknown as Response;

  it("re-fetches the Markdown body and replaces content + baseline + version", async () => {
    fetchSpy.mockResolvedValue(mdRead("v1", 1));
    useFileEditorStore.getState().openDocEntry({
      docId: "doc-1",
      path: "研发/纪要.md",
      name: "纪要",
    });
    await vi.waitFor(() => expect(docTab("doc:doc-1").loading).toBe(false));
    expect(docTab("doc:doc-1").content).toBe("v1");

    fetchSpy.mockClear();
    fetchSpy.mockResolvedValue(mdRead("v2", 2));
    await useFileEditorStore.getState().refreshDoc("doc:doc-1");

    expect(fetchSpy).toHaveBeenCalledTimes(1);
    const f = docTab("doc:doc-1");
    expect(f.content).toBe("v2");
    expect(f.originalContent).toBe("v2");
    expect(f.docVersion).toBe(2);
    expect(f.loading).toBe(false);
  });

  it("an imported entry refresh drops the doc blob cache and bumps previewSeq — no fetch", async () => {
    useFileEditorStore.getState().openDocEntry({
      docId: "doc-2",
      path: "研发/report.pdf",
      name: "report",
      ext: "pdf",
    });
    expect(docTab("doc:doc-2").loading).toBe(false);

    h.invalidate.mockClear();
    fetchSpy.mockClear();
    await useFileEditorStore.getState().refreshDoc("doc:doc-2");

    // The byte cache key is the sentinel triple (docFileRef), not the tab id.
    expect(h.invalidate).toHaveBeenCalledWith("__doc__", "doc-2", "report.pdf");
    expect(fetchSpy).not.toHaveBeenCalled();
    expect(docTab("doc:doc-2").previewSeq).toBe(1);
  });

  it("is a no-op while the initial load is still in flight", async () => {
    let release: (r: Response) => void = () => {};
    fetchSpy.mockReturnValue(
      new Promise<Response>((res) => {
        release = res;
      }),
    );
    useFileEditorStore.getState().openDocEntry({
      docId: "doc-3",
      path: "研发/待完成.md",
      name: "待完成",
    });
    expect(docTab("doc:doc-3").loading).toBe(true);

    fetchSpy.mockClear();
    await useFileEditorStore.getState().refreshDoc("doc:doc-3");
    expect(fetchSpy).not.toHaveBeenCalled();

    // Let the pending open-load settle so the shared store state stays clean.
    release(mdRead("v1", 1));
    await vi.waitFor(() => expect(docTab("doc:doc-3").loading).toBe(false));
  });
});
