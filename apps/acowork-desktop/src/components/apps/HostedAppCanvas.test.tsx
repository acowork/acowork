/**
 * 左栏单独打开的 app 画布 —— 「保存到哪」的接线。
 *
 * 钉住用户报过的三个症状：Save 弹另存为框、第二次 Save 又建一个新文件、同名被
 * 服务端 409 打回。语义务必是「第一次静默落 我的文档，之后原地覆盖」。
 */
import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, render, waitFor } from "@testing-library/react";
import type { AppDto } from "../../lib/apps-api";

const h = vi.hoisted(() => ({
    save: undefined as
        | ((f: {
              name: string;
              bytes: Uint8Array;
              saveAs: boolean;
          }) => Promise<{ name?: string } | void>)
        | undefined,
    pickDir: vi.fn(),
    getUserDocs: vi.fn(),
    getTree: vi.fn(),
    importDoc: vi.fn(),
    getDoc: vi.fn(),
    saveDocFile: vi.fn(),
    updateDoc: vi.fn(),
}));

vi.mock("./AppFrame", () => ({
    AppFrame: (props: {
        app: AppDto;
        onSaveFile?: (f: {
            name: string;
            bytes: Uint8Array;
            saveAs: boolean;
        }) => Promise<{ name?: string } | void>;
    }) => {
        h.save = props.onSaveFile;
        return <div data-testid="app-frame" />;
    },
}));

vi.mock("../../i18n/useTranslation", () => ({
    useTranslation: () => ({ t: (k: string) => k }),
}));

vi.mock("../../stores/docSaveAsStore", () => ({ openDocSaveAs: h.pickDir }));

vi.mock("../../lib/doc-api", () => ({
    getUserDocs: h.getUserDocs,
    getTree: h.getTree,
    importDoc: h.importDoc,
    getDoc: h.getDoc,
    saveDocFile: h.saveDocFile,
    updateDoc: h.updateDoc,
}));

import { HostedAppCanvas } from "./HostedAppCanvas";

const app: AppDto = {
    id: "figcraft",
    name: "FigCraft",
    version: "1.0.0",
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

const bytes = (n: number) => new Uint8Array([n]);

beforeEach(() => {
    h.save = undefined;
    h.pickDir.mockReset().mockResolvedValue(null);
    h.getUserDocs.mockReset().mockResolvedValue({
        library: null,
        home: { dir_id: "dir-home", name: "u-alice" },
        home_path: "Documents/u-alice",
    });
    h.getTree
        .mockReset()
        .mockResolvedValue({ dir_id: "dir-home", name: "", path: "", files: [], dirs: [] });
    h.importDoc.mockReset().mockResolvedValue({ doc_id: "doc-1", name: "草图", ext: "figcraft" });
    h.getDoc
        .mockReset()
        .mockResolvedValue({ meta: { doc_id: "doc-1", ext: "figcraft", version: 1 }, content: "" });
    h.saveDocFile.mockReset().mockResolvedValue({ doc_id: "doc-1" });
    h.updateDoc.mockReset().mockResolvedValue({ doc_id: "doc-1", version: 2 });
});

describe("HostedAppCanvas", () => {
    it("saves straight into 我的文档 on the first Save, with no dialog", async () => {
        render(<HostedAppCanvas app={app} />);
        await waitFor(() => expect(h.save).toBeTruthy());

        await act(async () => {
            await h.save!({ name: "草图.figcraft", bytes: bytes(1), saveAs: false });
        });

        expect(h.pickDir).not.toHaveBeenCalled();
        expect(h.importDoc.mock.calls[0][0]).toBe("dir-home");
    });

    it("answers with the entry's real name, so the app can retitle itself", async () => {
        // 用户把 `草图` 另存为 `副本`，或库里去了重名 `(2)`：app 的标题栏显示的
        // 是宿主回执里的名字，不是它自己交上来的那个。
        h.pickDir.mockResolvedValue({ dirId: "dir-home", fileName: "副本.figcraft" });
        h.importDoc
            .mockResolvedValueOnce({ doc_id: "doc-1", name: "草图", ext: "figcraft" })
            .mockResolvedValueOnce({ doc_id: "doc-2", name: "副本 (2)", ext: "figcraft" });
        render(<HostedAppCanvas app={app} />);
        await waitFor(() => expect(h.save).toBeTruthy());

        await act(async () => {
            await h.save!({ name: "草图.figcraft", bytes: bytes(1), saveAs: false });
        });
        let out: { name?: string } | void = undefined;
        await act(async () => {
            out = await h.save!({ name: "草图.figcraft", bytes: bytes(1), saveAs: true });
        });

        expect(out).toEqual({ name: "副本 (2).figcraft" });
    });

    it("overwrites that same entry on every later Save — no second file, no dialog", async () => {
        render(<HostedAppCanvas app={app} />);
        await waitFor(() => expect(h.save).toBeTruthy());

        await act(async () => {
            await h.save!({ name: "草图.figcraft", bytes: bytes(1), saveAs: false });
        });
        await act(async () => {
            await h.save!({ name: "草图.figcraft", bytes: bytes(2), saveAs: false });
        });

        // 只有第一次是新建；第二次是覆盖，不再碰 import / 目录列表。
        expect(h.importDoc).toHaveBeenCalledTimes(1);
        expect(h.saveDocFile).toHaveBeenCalledWith("doc-1", bytes(2));
        expect(h.pickDir).not.toHaveBeenCalled();
    });

    it("asks on a FIRST Save As: having no entry yet does not mean no dialog", async () => {
        // 旧实现按 `binding && saveAs` 判断，第一次点 Save As 时还没绑定，于是
        // 不弹框、悄悄用 app 的名字落进 我的文档 —— 用户看到「点了没反应」，
        // 第二次（已绑上）才弹。现在只看 app 的意图。
        h.pickDir.mockResolvedValue({ dirId: "dir-other", fileName: "我的表.xlsx" });
        h.importDoc.mockResolvedValueOnce({ doc_id: "doc-1", name: "我的表", ext: "xlsx" });
        render(<HostedAppCanvas app={app} />);
        await waitFor(() => expect(h.save).toBeTruthy());

        await act(async () => {
            await h.save!({ name: "Book1.xlsx", bytes: bytes(1), saveAs: true });
        });

        expect(h.pickDir).toHaveBeenCalledWith({ fileName: "Book1.xlsx", preferredDirId: "dir-home" });
        expect(h.importDoc.mock.calls[0][0]).toBe("dir-other");
        expect(h.importDoc.mock.calls[0][1].name).toBe("我的表.xlsx");
    });

    it("cancelling a first Save As writes nothing and tells the app the save failed", async () => {
        // 用户在新文档上点另存为又取消：不能悄悄落一份到 我的文档。
        render(<HostedAppCanvas app={app} />);
        await waitFor(() => expect(h.save).toBeTruthy());

        await expect(
            act(async () => {
                await h.save!({ name: "Book1.xlsx", bytes: bytes(1), saveAs: true });
            }),
        ).rejects.toThrow(/cancel/i);
        expect(h.importDoc).not.toHaveBeenCalled();
    });

    it("Save As after a Save starts a new entry and rebinds the canvas to it", async () => {
        h.pickDir.mockResolvedValue({ dirId: "dir-home", fileName: "副本.figcraft" });
        // 另存为把同一个工作簿存成它的新名字：binding 用 app 自己交上来的名字，
        // 所以下一次 Save 认得它。
        h.importDoc
            .mockResolvedValueOnce({ doc_id: "doc-1", name: "草图", ext: "figcraft" })
            .mockResolvedValueOnce({ doc_id: "doc-2", name: "副本", ext: "figcraft" });
        h.getDoc.mockResolvedValue({
            meta: { doc_id: "doc-2", ext: "figcraft", version: 1 },
            content: "",
        });
        render(<HostedAppCanvas app={app} />);
        await waitFor(() => expect(h.save).toBeTruthy());

        await act(async () => {
            await h.save!({ name: "草图.figcraft", bytes: bytes(1), saveAs: false });
        });
        await act(async () => {
            await h.save!({ name: "副本.figcraft", bytes: bytes(2), saveAs: true });
        });
        await act(async () => {
            await h.save!({ name: "副本.figcraft", bytes: bytes(3), saveAs: false });
        });

        // 第二次 Save 必须落到另存为新建的那个条目上，而不是回到 doc-1。
        expect(h.saveDocFile).toHaveBeenCalledWith("doc-2", bytes(3));
        expect(h.saveDocFile).not.toHaveBeenCalledWith("doc-1", bytes(3));
    });

    it("overwrites a renamed save of the same kind — a name is not a Save As", async () => {
        // 回归：宿主曾把「名字变了」当另存为，于是 gridcraft（桥恒发
        // `saveAs: false`，名字还可能带 vfs 路径）每按一次保存就弹一次目录选择器，
        // 选回同一个目录又被提示「文件已存在」。
        h.getDoc.mockResolvedValue({
            meta: { doc_id: "doc-1", ext: "xlsx", version: 1, dir_id: "dir-home" },
            content: "",
        });
        render(<HostedAppCanvas app={app} />);
        await waitFor(() => expect(h.save).toBeTruthy());

        await act(async () => {
            await h.save!({ name: "报表.xlsx", bytes: bytes(1), saveAs: false });
        });
        await act(async () => {
            await h.save!({ name: "/vfs/报表.XLSX", bytes: bytes(2), saveAs: false });
        });

        expect(h.pickDir).not.toHaveBeenCalled();
        expect(h.importDoc).toHaveBeenCalledTimes(1);
        expect(h.saveDocFile).toHaveBeenCalledWith("doc-1", bytes(2));
    });

    it("keeps a PDF export as a sibling instead of overwriting the workbook", async () => {
        // 导出走同一个保存通道、名字不同种类。覆盖会把绑定的 xlsx 写成 PDF。
        h.getDoc.mockResolvedValue({
            meta: { doc_id: "doc-1", ext: "xlsx", version: 1, dir_id: "dir-home" },
            content: "",
        });
        h.importDoc
            .mockResolvedValueOnce({ doc_id: "doc-1", name: "报表", ext: "xlsx" })
            .mockResolvedValueOnce({ doc_id: "doc-2", name: "报表", ext: "pdf" });
        render(<HostedAppCanvas app={app} />);
        await waitFor(() => expect(h.save).toBeTruthy());

        await act(async () => {
            await h.save!({ name: "报表.xlsx", bytes: bytes(1), saveAs: false });
        });
        await act(async () => {
            await h.save!({ name: "报表.pdf", bytes: bytes(2), saveAs: false });
        });

        expect(h.pickDir).not.toHaveBeenCalled();
        expect(h.importDoc).toHaveBeenCalledTimes(2);
        expect(h.importDoc.mock.calls[1][0]).toBe("dir-home");
        // 工作簿本身绝不能被 PDF 字节覆盖。
        expect(h.saveDocFile).not.toHaveBeenCalledWith("doc-1", bytes(2));
    });

    it("drops the binding on unmount, so a reopened canvas cannot overwrite it", async () => {
        const first = render(<HostedAppCanvas app={app} />);
        await waitFor(() => expect(h.save).toBeTruthy());
        await act(async () => {
            await h.save!({ name: "草图.figcraft", bytes: bytes(1), saveAs: false });
        });
        first.unmount();

        h.importDoc.mockClear();
        h.importDoc.mockResolvedValue({ doc_id: "doc-9", name: "草图", ext: "figcraft" });
        render(<HostedAppCanvas app={app} />);
        await waitFor(() => expect(h.save).toBeTruthy());
        await act(async () => {
            await h.save!({ name: "草图.figcraft", bytes: bytes(2), saveAs: false });
        });

        // 重开是空画布：它不知道上一个文档，就不该写它。
        expect(h.importDoc).toHaveBeenCalledTimes(1);
        expect(h.saveDocFile).not.toHaveBeenCalled();
    });
});