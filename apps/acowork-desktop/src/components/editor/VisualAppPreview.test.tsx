/**
 * Visual hosted-app preview in the editor pane (ADR-121).
 *
 * Pins that a `.figcraft` tab mounts AppFrame (not a chat bubble) with the
 * workspace file query, and that bytes from the workspace blob feed are
 * handed to the frame as openFile.
 */
import { describe, it, expect, vi, beforeEach } from "vitest";
import { act, render, waitFor } from "@testing-library/react";
import { VisualAppPreview } from "./VisualAppPreview";
import { useFileEditorStore } from "../../stores/fileEditorStore";
import { useDocEditorStore } from "../../stores/doc/editorStore";
import { SaveCancelled } from "../../lib/workspaceFileSave";
import type { OpenFile } from "../../stores/fileEditorStore";
import type { AppDto } from "../../lib/apps-api";

const h = vi.hoisted(() => ({
    frames: [] as Array<{
        app: AppDto;
        search?: string;
        openFile?: { name: string; getBytes: () => Uint8Array } | null;
        onSaveFile?: (f: { name: string; bytes: Uint8Array; saveAs: boolean }) => Promise<void>;
    }>,
    saveHostedAppFile: vi.fn(async () => undefined),
    saveDocFile: vi.fn(async () => ({})),
    getDoc: vi.fn(async () => ({ meta: { doc_id: "doc-7", ext: "docx", version: 1 }, content: "" })),
    updateDoc: vi.fn(async () => ({})),
    getTree: vi.fn(),
    importDoc: vi.fn(),
    getUserDocs: vi.fn(),
    pickDir: vi.fn(),
    primeBlob: vi.fn(),
    listApps: vi.fn(),
    blob: {
        blob: null as Blob | null,
        blobUrl: null as string | null,
        mime: null as string | null,
        loading: false,
        error: null as string | null,
        retry: vi.fn(),
    },
}));

vi.mock("../apps/AppFrame", () => ({
    AppFrame: (props: {
        app: AppDto;
        search?: string;
        openFile?: { name: string; getBytes: () => Uint8Array } | null;
        onSaveFile?: (f: { name: string; bytes: Uint8Array; saveAs: boolean }) => Promise<void>;
    }) => {
        h.frames.push(props);
        return <div data-testid="visual-app-frame" />;
    },
}));

vi.mock("../../lib/apps-api", () => ({
    listApps: () => h.listApps(),
}));

vi.mock("../../lib/ensureAppUi", () => ({
    ensureAppUiReady: vi.fn(async () => true),
}));

vi.mock("../../lib/workspaceFileSave", async () => {
    const actual = await vi.importActual<typeof import("../../lib/workspaceFileSave")>(
        "../../lib/workspaceFileSave",
    );
    return { ...actual, saveHostedAppFile: h.saveHostedAppFile };
});

// The picker is a promise the panel awaits; what matters here is the default it
// is handed and which directory its answer lands in. The dialog that shows it is
// mounted once in AppLayout, not here.
vi.mock("../../stores/docSaveAsStore", () => ({ openDocSaveAs: h.pickDir }));

// Only the write path is faked. The URL constructor and the `__doc__` source
// marker stay real: they are the doc domain's public contract (R1), and a
// hand-copied constant in a mock silently rots the day the real one changes.
vi.mock("../../lib/doc-api", async () => {
    const actual = await vi.importActual<typeof import("../../lib/doc-api")>(
        "../../lib/doc-api",
    );
    return {
        ...actual,
        saveDocFile: h.saveDocFile,
        getDoc: h.getDoc,
        updateDoc: h.updateDoc,
        getTree: h.getTree,
        importDoc: h.importDoc,
        getUserDocs: h.getUserDocs,
    };
});

// The doc branch primes the viewer cache; the cache itself is jsdom-hostile
// (object URLs), and what matters here is which endpoint got the bytes.
vi.mock("../../lib/workspaceFileBlob", async () => {
    const actual = await vi.importActual<typeof import("../../lib/workspaceFileBlob")>(
        "../../lib/workspaceFileBlob",
    );
    return { ...actual, primeWorkspaceFileBlob: h.primeBlob };
});

vi.mock("../../hooks/useWorkspaceFileBlob", () => ({
    useWorkspaceFileBlob: () => h.blob,
}));

vi.mock("../../i18n/useTranslation", () => ({
    useTranslation: () => ({ t: (k: string) => k }),
}));

const figcraftApp: AppDto = {
    id: "figcraft",
    name: "FigCraft (ACowork)",
    version: "0.18.2",
    description: "",
    icon: "figcraft",
    builtin: false,
    enabled: true,
    status: "running",
    port: 18090,
    runtime: "generic",
    mcp_path: "/mcp",
    mcp_gateway_path: "/api/apps/figcraft/mcp",
    mcp_url: null,
    ui_path: "/ui/",
    ui_mode: "webview",
    canvas_kind: "visual",
    canvas_preview_path: "/?file={workspace_file}",
    canvas_extensions: ["figcraft"],
    nav_label: "FigCraft",
    nav_icon: "figcraft",
    nav_order: 40,
    health_path: "/health",
    permissions: [],
};

function file(): OpenFile {
    return {
        id: "a1:ws1:designs/home.figcraft",
        agentId: "a1",
        workspaceId: "ws1",
        relPath: "designs/home.figcraft",
        fileName: "home.figcraft",
        content: "",
        originalContent: "",
        loading: false,
        saving: false,
        language: "plaintext",
        dirty: false,
        mode: "preview",
        kind: "file",
        mimeType: "application/x-figcraft",
        previewSeq: 0,
    };
}

beforeEach(() => {
    h.frames.length = 0;
    h.listApps.mockReset();
    h.listApps.mockResolvedValue([figcraftApp]);
    h.saveHostedAppFile.mockClear();
    h.saveDocFile.mockClear();
    h.getDoc.mockReset();
    h.getDoc.mockResolvedValue({
        meta: { doc_id: "doc-7", ext: "docx", version: 1, dir_id: "dir-home" },
        content: "",
    });
    h.updateDoc.mockClear();
    h.primeBlob.mockClear();
    h.getTree.mockReset();
    h.getTree.mockResolvedValue({ dir_id: "dir-home", name: "", path: "", files: [], dirs: [] });
    h.importDoc.mockReset();
    h.importDoc.mockResolvedValue({ doc_id: "doc-new", name: "home.figcraft", version: 1 });
    h.pickDir.mockReset();
    h.pickDir.mockResolvedValue(null);
    h.getUserDocs.mockReset();
    h.getUserDocs.mockResolvedValue({
        library: null,
        home: { dir_id: "dir-home", name: "u-alice" },
        home_path: "Documents/u-alice",
    });
    h.blob.blob = new Blob([new Uint8Array([1, 2, 3])]);
    h.blob.loading = false;
    h.blob.error = null;
});

describe("VisualAppPreview", () => {
    it("loads FigCraft AppFrame with the workspace file query", async () => {
        render(<VisualAppPreview file={file()} />);
        await waitFor(() => expect(h.frames.length).toBeGreaterThan(0));
        await waitFor(() => {
            const last = h.frames[h.frames.length - 1];
            expect(last?.app.id).toBe("figcraft");
            expect(last?.search).toContain("file=designs");
            expect(last?.search).toContain("control=1");
            expect(last?.openFile?.name).toBe("home.figcraft");
            expect(Array.from(last!.openFile!.getBytes())).toEqual([1, 2, 3]);
        });
    });
    it("keeps the document it handed over across an unrelated re-render", async () => {
        // The app reloads the document whenever `openFile` changes identity, so
        // a re-render of this pane must not hand it a fresh object.
        const { rerender } = render(<VisualAppPreview file={file()} />);
        await waitFor(() => expect(h.frames[h.frames.length - 1]?.openFile).toBeTruthy());
        const handed = h.frames[h.frames.length - 1].openFile;

        rerender(<VisualAppPreview file={{ ...file() }} />);

        const last = h.frames[h.frames.length - 1];
        expect(last.openFile).toBe(handed);
    });

    it("keeps AppFrame mounted across an fs-watch blob reload and applies new bytes", async () => {
        // MCP autosave → previewSeq bump → blob cache miss. Unmounting AppFrame
        // cold-boots the wasm package; skipping the new bytes leaves the canvas
        // stale. Keep the frame, feed the new document.
        const { rerender, queryByTestId } = render(<VisualAppPreview file={file()} />);
        await waitFor(() => expect(queryByTestId("visual-app-frame")).toBeTruthy());
        const handed = h.frames[h.frames.length - 1].openFile;

        h.blob.loading = true;
        h.blob.blob = null;
        rerender(<VisualAppPreview file={{ ...file(), previewSeq: 1 }} />);
        expect(queryByTestId("visual-app-frame")).toBeTruthy();
        expect(h.frames[h.frames.length - 1].openFile).toBe(handed);

        h.blob.loading = false;
        h.blob.blob = new Blob([new Uint8Array([9, 9, 9])]);
        rerender(<VisualAppPreview file={{ ...file(), previewSeq: 1 }} />);
        await waitFor(() =>
            expect(Array.from(h.frames[h.frames.length - 1].openFile!.getBytes())).toEqual([
                9, 9, 9,
            ]),
        );
        expect(queryByTestId("visual-app-frame")).toBeTruthy();
        expect(h.frames[h.frames.length - 1].openFile).not.toBe(handed);
    });
    it("saves a workspace file's Save into 我的文档, never into the agent workspace", async () => {
        const noted = vi.spyOn(useFileEditorStore.getState(), "noteHostedAppSave");
        const opened = vi
            .spyOn(useDocEditorStore.getState(), "openDoc")
            .mockResolvedValue(true);
        render(<VisualAppPreview file={file()} />);
        await waitFor(() => expect(h.frames[h.frames.length - 1]?.onSaveFile).toBeTruthy());

        const bytes = new Uint8Array([9]);
        await act(async () => {
            await h.frames[h.frames.length - 1].onSaveFile!({
                name: "home.figcraft",
                bytes,
                saveAs: false,
            });
        });

        expect(h.importDoc.mock.calls[0][0]).toBe("dir-home");
        expect(h.importDoc.mock.calls[0][1].name).toBe("home.figcraft");
        expect(h.saveHostedAppFile).not.toHaveBeenCalled();
        // No workspace write means no fs echo, so the bounce stamp must stay off:
        // stamping a tab nothing is reloading would swallow a real reload.
        expect(noted).not.toHaveBeenCalled();
        expect(opened).toHaveBeenCalledWith("doc-new");
    });
    it("overwrites the entry it created on the next Save instead of importing again", async () => {
        const opened = vi.spyOn(useDocEditorStore.getState(), "openDoc").mockResolvedValue(true);
        // 第一次 Save 建出来的条目就是这块面板现在拥有的文件。
        h.getDoc.mockResolvedValue({
            meta: { doc_id: "doc-new", ext: "figcraft", version: 1, dir_id: "dir-home" },
            content: "",
        });
        render(<VisualAppPreview file={file()} />);
        await waitFor(() => expect(h.frames[h.frames.length - 1]?.onSaveFile).toBeTruthy());

        const save = h.frames[h.frames.length - 1].onSaveFile!;
        await act(async () => {
            await save({ name: "home.figcraft", bytes: new Uint8Array([1]), saveAs: false });
        });
        await act(async () => {
            await save({ name: "home.figcraft", bytes: new Uint8Array([2]), saveAs: false });
        });

        // 第一次新建（`我的文档`），第二次原地覆盖 —— 不弹框、不重名、不产生
        // 第二个条目。这正是「save 却弹另存为 + 提示已存在」的回归点。
        expect(h.importDoc).toHaveBeenCalledTimes(1);
        expect(h.pickDir).not.toHaveBeenCalled();
        expect(h.saveDocFile).toHaveBeenCalledWith("doc-new", new Uint8Array([2]));
        expect(opened).toHaveBeenCalledTimes(1);
    });

    it("does not carry the binding over to a different file in the same pane", async () => {
        const opened = vi.spyOn(useDocEditorStore.getState(), "openDoc").mockResolvedValue(true);
        const { rerender } = render(<VisualAppPreview file={file()} />);
        await waitFor(() => expect(h.frames[h.frames.length - 1]?.onSaveFile).toBeTruthy());
        await act(async () => {
            await h.frames[h.frames.length - 1].onSaveFile!({
                name: "home.figcraft",
                bytes: new Uint8Array([1]),
                saveAs: false,
            });
        });

        rerender(
            <VisualAppPreview file={{ ...file(), relPath: "designs/other.figcraft", fileName: "other.figcraft" }} />,
        );
        await waitFor(() =>
            expect(h.frames[h.frames.length - 1]?.openFile?.name).toBe("other.figcraft"),
        );
        await act(async () => {
            await h.frames[h.frames.length - 1].onSaveFile!({
                name: "other.figcraft",
                bytes: new Uint8Array([2]),
                saveAs: false,
            });
        });

        // 换了文件就是另一个文档：它还没有条目，必须新建，不能写上一个。
        expect(h.importDoc).toHaveBeenCalledTimes(2);
        expect(h.saveDocFile).not.toHaveBeenCalled();
        expect(opened).toHaveBeenCalledTimes(2);
    });

    it("saves a doc-library entry back into the library, not into a workspace", async () => {
        h.listApps.mockResolvedValue([{ ...figcraftApp, canvas_extensions: ["docx"] }]);
        // The pane opened a library file — its Save must overwrite that entry.
        // Routing it through `saveHostedAppFile` would ask for a workspace the
        // file does not live in and answer "no workspace file to save into".
        render(
            <VisualAppPreview
                file={{ agentId: "__doc__", workspaceId: "doc-7", relPath: "季度报告.docx", fileName: "季度报告.docx" }}
            />,
        );
        await waitFor(() => expect(h.frames[h.frames.length - 1]?.onSaveFile).toBeTruthy());

        const bytes = new Uint8Array([7, 7]);
        await act(async () => {
            await h.frames[h.frames.length - 1].onSaveFile!({ name: "季度报告.docx", bytes, saveAs: false });
        });

        expect(h.saveDocFile).toHaveBeenCalledWith("doc-7", bytes);
        expect(h.saveHostedAppFile).not.toHaveBeenCalled();
        expect(h.primeBlob).toHaveBeenCalledWith("__doc__", "doc-7", "季度报告.docx", bytes);
    });
    it("asks the doc target picker for Save As, defaulting to 我的文档", async () => {
        h.listApps.mockResolvedValue([{ ...figcraftApp, canvas_extensions: ["docx"] }]);
        h.pickDir.mockResolvedValue({ dirId: "dir-other", fileName: "导出.docx" });
        render(
            <VisualAppPreview
                file={{ agentId: "__doc__", workspaceId: "doc-7", relPath: "季度报告.docx", fileName: "季度报告.docx" }}
            />,
        );
        await waitFor(() => expect(h.frames[h.frames.length - 1]?.onSaveFile).toBeTruthy());

        const bytes = new Uint8Array([8]);
        const opened = vi
            .spyOn(useDocEditorStore.getState(), "openDoc")
            .mockResolvedValue(true);
        await act(async () => {
            await h.frames[h.frames.length - 1].onSaveFile!({ name: "导出.docx", bytes, saveAs: true });
        });

        // The default is the user's own directory, not whatever library sorts first.
        expect(h.pickDir).toHaveBeenCalledWith({
            fileName: "导出.docx",
            preferredDirId: "dir-home",
        });
        expect(h.importDoc.mock.calls[0][0]).toBe("dir-other");
        expect(h.saveDocFile).not.toHaveBeenCalled();
        expect(h.saveHostedAppFile).not.toHaveBeenCalled();
        // Rebind: the panel must switch to the entry the bytes just became,
        // otherwise the next Save writes into the old document again.
        expect(opened).toHaveBeenCalledWith("doc-new");
    });

    it("writes nothing when the target picker is cancelled", async () => {
        h.listApps.mockResolvedValue([{ ...figcraftApp, canvas_extensions: ["docx"] }]);
        h.pickDir.mockResolvedValue(null);
        // 一个 doc 条目已经是一份文档（面板打开的就是它），所以另存为会问落点；
        // 没有绑定的工作区文件不问 —— 那是首次保存，直接落 `我的文档`。
        render(
            <VisualAppPreview
                file={{ agentId: "__doc__", workspaceId: "doc-7", relPath: "季度报告.docx", fileName: "季度报告.docx" }}
            />,
        );
        await waitFor(() => expect(h.frames[h.frames.length - 1]?.onSaveFile).toBeTruthy());

        await act(async () => {
            await expect(
                h.frames[h.frames.length - 1].onSaveFile!({
                    name: "季度报告.docx",
                    bytes: new Uint8Array([4]),
                    saveAs: true,
                }),
            ).rejects.toBeInstanceOf(SaveCancelled);
        });

        expect(h.importDoc).not.toHaveBeenCalled();
        expect(h.saveHostedAppFile).not.toHaveBeenCalled();
    });
});
