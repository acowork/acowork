/**
 * app 字节落 doc 的两条硬规则：名字去重、默认落点。
 *
 * 覆盖的是「静默覆盖」这一类风险：doc 的 import 对重名返回 409，若不先去重，
 * 用户点「另存为」会得到一个错误而不是一份新文件；反过来若本地静默改名为
 * `名字 (1)`，用户又找不到自己的文件。所以断言的是**确定性的名字序列**。
 */
import { describe, expect, it, vi, beforeEach } from "vitest";

const mocks = vi.hoisted(() => ({
    getTree: vi.fn(),
    importDoc: vi.fn(),
    getUserDocs: vi.fn(),
    getDoc: vi.fn(),
    saveDocFile: vi.fn(),
    updateDoc: vi.fn(),
}));

vi.mock("./doc-api", () => ({
    getTree: mocks.getTree,
    importDoc: mocks.importDoc,
    getUserDocs: mocks.getUserDocs,
    getDoc: mocks.getDoc,
    saveDocFile: mocks.saveDocFile,
    updateDoc: mocks.updateDoc,
}));

import {
    freeDocFileName,
    myDocsDirId,
    NO_USER_DOCS_HOME,
    saveAppBytesToDoc,
    saveAppFileToDoc,
} from "./docAppSave";

beforeEach(() => {
    mocks.getTree.mockReset();
    mocks.importDoc.mockReset();
    mocks.getUserDocs.mockReset();
    mocks.getDoc.mockReset();
    mocks.saveDocFile.mockReset();
    mocks.updateDoc.mockReset();
});

describe("freeDocFileName", () => {
    it("keeps the name when it is free", () => {
        expect(freeDocFileName(["纪要"], "方案.docx")).toBe("方案.docx");
    });

    it("appends (2) before the extension, never after", () => {
        expect(freeDocFileName(["方案"], "方案.docx")).toBe("方案 (2).docx");
        expect(freeDocFileName(["方案", "方案 (2)"], "方案.docx")).toBe("方案 (3).docx");
    });

    it("compares the stem, because that is the library's uniqueness key", () => {
        // `DocMeta.name` 是 stem，扩展名另存：库里 `home` + `.figcraft` 的条目在
        // 树里长这样 `{name: "home", ext: "figcraft"}`。用全名去比永远不命中，
        // 于是第二次保存直撞服务端的 409 —— 这一条钉的是那个错。
        expect(freeDocFileName(["home"], "home.figcraft")).toBe("home (2).figcraft");
    });

    it("compares case-insensitively (Windows/macOS would otherwise collide on disk)", () => {
        expect(freeDocFileName(["Report"], "report.docx")).toBe("report (2).docx");
    });

    it("handles a name with no extension", () => {
        expect(freeDocFileName(["草图"], "草图")).toBe("草图 (2)");
    });
});

describe("myDocsDirId", () => {
    it("answers the home directory id", async () => {
        mocks.getUserDocs.mockResolvedValue({
            library: null,
            home: { dir_id: "dir-home", name: "u-alice" },
            home_path: "Documents/u-alice",
        });
        await expect(myDocsDirId()).resolves.toBe("dir-home");
    });

    it("refuses without an account instead of falling back to the workspace", async () => {
        mocks.getUserDocs.mockResolvedValue({
            library: null,
            home: null,
            home_path: null,
        });
        await expect(myDocsDirId()).rejects.toThrow(/no user home/);
    });
});

describe("saveAppBytesToDoc", () => {
    it("imports under a free name into the chosen directory", async () => {
        mocks.getTree.mockResolvedValue({
            dir_id: "dir-home",
            name: "",
            path: "",
            // 树里的 `name` 是 stem，扩展名在 `ext` —— 去重比的就是它。
            files: [{ doc_id: "doc-1", name: "方案", ext: "docx", deleted: false }],
            dirs: [],
        });
        mocks.importDoc.mockResolvedValue({
            doc_id: "doc-2",
            name: "方案 (2).docx",
            version: 1,
        });

        const bytes = new Uint8Array([1, 2, 3]);
        const result = await saveAppBytesToDoc({
            dirId: "dir-home",
            name: "方案.docx",
            bytes,
        });

        expect(result.dirId).toBe("dir-home");
        expect(result.doc.doc_id).toBe("doc-2");
        const [dirArg, fileArg] = mocks.importDoc.mock.calls[0];
        expect(dirArg).toBe("dir-home");
        // 交出去的文件名就是去重后的名字，字节原样。
        expect(fileArg.name).toBe("方案 (2).docx");
    });

    it("ignores soft-deleted entries when computing the free name", async () => {
        mocks.getTree.mockResolvedValue({
            dir_id: "dir-home",
            name: "",
            path: "",
            files: [{ doc_id: "doc-1", name: "方案.docx", deleted: true }],
            dirs: [],
        });
        mocks.importDoc.mockResolvedValue({ doc_id: "doc-3", name: "方案.docx" });
        await saveAppBytesToDoc({ dirId: "dir-home", name: "方案.docx", bytes: new Uint8Array() });
        expect(mocks.importDoc.mock.calls[0][1].name).toBe("方案.docx");
    });
});
describe("saveAppFileToDoc", () => {
    const home = {
        library: null,
        home: { dir_id: "dir-home", name: "u-alice" },
        home_path: "Documents/u-alice",
    };

    beforeEach(() => {
        mocks.getTree.mockResolvedValue({
            dir_id: "dir-home",
            name: "",
            path: "",
            files: [],
            dirs: [],
        });
        mocks.importDoc.mockResolvedValue({ doc_id: "doc-9", name: "草图", ext: "figcraft" });
        mocks.getUserDocs.mockResolvedValue(home);
        mocks.getDoc.mockResolvedValue({
            meta: { doc_id: "doc-9", name: "草图", ext: "figcraft", version: 1, dir_id: "dir-home" },
            content: "",
        });
        mocks.saveDocFile.mockResolvedValue({ doc_id: "doc-9" });
        mocks.updateDoc.mockResolvedValue({ doc_id: "doc-9", version: 2 });
    });

    it("creates in 我的文档 on a first Save, without asking for a directory", async () => {
        const pickDir = vi.fn();
        const out = await saveAppFileToDoc({
            binding: null,
            name: "草图.figcraft",
            bytes: new Uint8Array([1]),
            saveAs: false,
            pickDir,
        });
        expect(out).toEqual({
            // 建的时候知道目录，记下来 —— 以后导出别的格式要落回同一处。
            binding: { docId: "doc-9", fileName: "草图.figcraft", dirId: "dir-home" },
            action: "created",
            // 回执里的条目名（含扩展名）：app 的标题栏照它显示。
            docName: "草图.figcraft",
        });
        expect(pickDir).not.toHaveBeenCalled();
        expect(mocks.importDoc.mock.calls[0][0]).toBe("dir-home");
    });

    it("overwrites the bound entry on the next Save: no new file, no prompt, no naming", async () => {
        const pickDir = vi.fn();
        const out = await saveAppFileToDoc({
            binding: { docId: "doc-9", fileName: "草图.figcraft" },
            name: "草图.figcraft",
            bytes: new Uint8Array([2]),
            saveAs: false,
            pickDir,
        });
        expect(out).toEqual({
            binding: { docId: "doc-9", fileName: "草图.figcraft" },
            action: "overwrote",
            docName: "草图.figcraft",
        });
        expect(pickDir).not.toHaveBeenCalled();
        expect(mocks.importDoc).not.toHaveBeenCalled();
        expect(mocks.getTree).not.toHaveBeenCalled();
        expect(mocks.saveDocFile).toHaveBeenCalledWith("doc-9", new Uint8Array([2]));
    });

    it("writes a text entry back through the versioned update, not the byte endpoint", async () => {
        // `.md` 导入落成了 Markdown 文档（ext 为空），服务端只收带版本的更新；
        // 用字节端点覆盖会被 400 拒掉。
        mocks.getDoc.mockResolvedValue({
            meta: { doc_id: "doc-9", name: "草图", ext: null, version: 3, dir_id: "dir-home" },
            content: "",
        });
        await saveAppFileToDoc({
            binding: { docId: "doc-9", fileName: "笔记.md" },
            name: "笔记.md",
            bytes: new TextEncoder().encode("# 标题"),
            saveAs: false,
        });
        expect(mocks.saveDocFile).not.toHaveBeenCalled();
        expect(mocks.updateDoc).toHaveBeenCalledWith("doc-9", {
            base_version: 3,
            content: "# 标题",
        });
    });

    it("asks on a FIRST Save As too: no binding yet does not mean the user wants no dialog", async () => {
        // 第一次点 Save As 时 surface 还没有条目（`binding=null`）。旧实现因此跳过
        // 选择器、悄悄用 app 的名字落进 我的文档 —— 用户看到的是「点了没反应」，
        // 然后第二次（此时已绑上）才弹框。`binding` 为空只说明没存过。
        const pickDir = vi.fn().mockResolvedValue({ dirId: "dir-other", fileName: "我的表.xlsx" });
        const out = await saveAppFileToDoc({
            binding: null,
            name: "Book1.xlsx",
            bytes: new Uint8Array([1]),
            saveAs: true,
            pickDir,
        });
        expect(pickDir).toHaveBeenCalledWith({ fileName: "Book1.xlsx", preferredDirId: "dir-home" });
        expect(mocks.importDoc.mock.calls[0][0]).toBe("dir-other");
        expect(mocks.importDoc.mock.calls[0][1].name).toBe("我的表.xlsx");
        expect(out.action).toBe("created");
    });

    it("still does not ask on a plain first save", async () => {
        // 普通保存（`saveAs: false`）永远不问：这正是 gridcraft「每按一次保存就被
        // 问一次目录」那个回归的反面。
        const pickDir = vi.fn();
        const out = await saveAppFileToDoc({
            binding: null,
            name: "Book1.xlsx",
            bytes: new Uint8Array([1]),
            saveAs: false,
            pickDir,
        });
        expect(pickDir).not.toHaveBeenCalled();
        expect(mocks.importDoc.mock.calls[0][0]).toBe("dir-home");
        expect(out.action).toBe("created");
    });

    it("keeps the app's extension when the new name has none", async () => {
        // 用户把名字改成 `改名了`：库里 `ext` 为空就是 Markdown 文档，工作簿字节
        // 会被当成文本存档，重开不是本 app 能读的文件。
        const out = await saveAppFileToDoc({
            binding: { docId: "doc-9", fileName: "草图.figcraft" },
            name: "草图.figcraft",
            bytes: new Uint8Array([1]),
            saveAs: true,
            pickDir: async () => ({ dirId: "dir-home", fileName: "改名了" }),
        });
        expect(mocks.importDoc.mock.calls[0][1].name).toBe("改名了.figcraft");
        expect(out.binding.fileName).toBe("改名了.figcraft");
    });

    it("asks for a directory AND a name on Save As, defaulting to 我的文档", async () => {
        const pickDir = vi.fn().mockResolvedValue({ dirId: "dir-other", fileName: "改名了.figcraft" });
        const out = await saveAppFileToDoc({
            binding: { docId: "doc-9", fileName: "草图.figcraft" },
            name: "草图.figcraft",
            bytes: new Uint8Array([1]),
            saveAs: true,
            pickDir,
        });
        expect(pickDir).toHaveBeenCalledWith({
            fileName: "草图.figcraft",
            preferredDirId: "dir-home",
        });
        expect(mocks.importDoc.mock.calls[0][0]).toBe("dir-other");
        expect(mocks.importDoc.mock.calls[0][1].name).toBe("改名了.figcraft");
        // 绑定跟着新条目与新名字走，下一次 Save 才认得出是同一个文档。
        expect(out).toEqual({
            binding: { docId: "doc-9", fileName: "改名了.figcraft", dirId: "dir-other" },
            action: "created",
            docName: "草图.figcraft",
        });
    });

    it("Save As from a bound entry makes a new file instead of overwriting it", async () => {
        const out = await saveAppFileToDoc({
            binding: { docId: "doc-9", fileName: "草图.figcraft" },
            name: "草图.figcraft",
            bytes: new Uint8Array([3]),
            saveAs: true,
            pickDir: async () => ({ dirId: "dir-home", fileName: "草图.figcraft" }),
        });
        expect(out.action).toBe("created");
        expect(mocks.saveDocFile).not.toHaveBeenCalled();
        expect(mocks.importDoc).toHaveBeenCalled();
    });

    it("overwrites a renamed save of the same kind — a name is not a Save As", async () => {
        // 回归：宿主曾经把「名字变了」当另存为，于是 `gridcraft` 每次普通保存
        // （它的桥恒发 `saveAs: false`，名字还可能带着 vfs 路径）都弹目录选择器，
        // 选回同一个目录又被提示「文件已存在」。保存就是保存。
        const pickDir = vi.fn();
        mocks.getDoc.mockResolvedValue({
            meta: { doc_id: "doc-9", name: "台账", ext: "xlsx", version: 1, dir_id: "dir-home" },
            content: "",
        });
        const out = await saveAppFileToDoc({
            binding: { docId: "doc-9", fileName: "报表.xlsx" },
            name: "/home/u/Downloads/报表.XLSX",
            bytes: new Uint8Array([9]),
            saveAs: false,
            pickDir,
        });
        expect(pickDir).not.toHaveBeenCalled();
        expect(mocks.importDoc).not.toHaveBeenCalled();
        expect(mocks.saveDocFile).toHaveBeenCalledWith("doc-9", new Uint8Array([9]));
        expect(out).toEqual({
            binding: { docId: "doc-9", fileName: "报表.XLSX" },
            action: "overwrote",
            docName: "台账.xlsx",
        });
    });

    it("keeps an export of another kind as its own sibling and leaves the binding alone", async () => {
        // `gridcraft` 的 PDF 导出走同一个保存通道，只是名字叫 `报表.pdf`。
        // 覆盖会把绑定的 xlsx 换成 PDF，重开就成了「不是本 app 能读的文件」。
        const pickDir = vi.fn();
        mocks.getDoc.mockResolvedValue({
            meta: { doc_id: "doc-9", name: "台账", ext: "xlsx", version: 1, dir_id: "dir-home" },
            content: "",
        });
        const out = await saveAppFileToDoc({
            binding: { docId: "doc-9", fileName: "报表.xlsx" },
            name: "报表.pdf",
            bytes: new Uint8Array([9]),
            saveAs: false,
            pickDir,
        });
        expect(pickDir).not.toHaveBeenCalled();
        expect(mocks.saveDocFile).not.toHaveBeenCalled();
        expect(mocks.updateDoc).not.toHaveBeenCalled();
        // 落在同一个目录：导出不是「另存到哪」的问题。
        expect(mocks.importDoc.mock.calls[0][0]).toBe("dir-home");
        expect(out).toEqual({
            binding: { docId: "doc-9", fileName: "报表.xlsx" },
            action: "exported",
        });
    });

    it("matches the kind case-insensitively and reads an extensionless entry as text", async () => {
        mocks.getDoc.mockResolvedValue({
            meta: { doc_id: "doc-9", name: "草图", ext: null, version: 1, dir_id: "dir-home" },
            content: "",
        });
        const out = await saveAppFileToDoc({
            binding: { docId: "doc-9", fileName: "笔记.md" },
            name: "笔记.MD",
            bytes: new TextEncoder().encode("# x"),
            saveAs: false,
        });
        expect(out.action).toBe("overwrote");
        expect(mocks.updateDoc).toHaveBeenCalled();
    });

    it("keeps the app's own name in the binding, so a deduped entry is still 'the same file'", async () => {
        // 去重把条目存成 `草图 (2).figcraft`，app 那边仍叫 `草图.figcraft`：
        // 下一次 Save 必须是覆盖，而不是再来一份。
        mocks.importDoc.mockResolvedValue({ doc_id: "doc-9", name: "草图 (2)", ext: "figcraft" });
        const first = await saveAppFileToDoc({
            binding: null,
            name: "草图.figcraft",
            bytes: new Uint8Array([1]),
            saveAs: false,
        });
        expect(first.binding.fileName).toBe("草图.figcraft");

        const pickDir = vi.fn();
        const second = await saveAppFileToDoc({
            binding: first.binding,
            name: "草图.figcraft",
            bytes: new Uint8Array([2]),
            saveAs: false,
            pickDir,
        });
        expect(second.action).toBe("overwrote");
        expect(pickDir).not.toHaveBeenCalled();
        expect(mocks.saveDocFile).toHaveBeenCalledWith("doc-9", new Uint8Array([2]));
    });

    it("refuses Save As with no picker instead of guessing a target", async () => {
        await expect(
            saveAppFileToDoc({
                binding: { docId: "doc-9", fileName: "a.figcraft" },
                name: "a.figcraft",
                bytes: new Uint8Array(),
                saveAs: true,
            }),
        ).rejects.toThrow(/pickDir/);
        expect(mocks.importDoc).not.toHaveBeenCalled();
    });

    it("throws SaveCancelled when the picker is dismissed", async () => {
        const { SaveCancelled } = await import("./workspaceFileSave");
        await expect(
            saveAppFileToDoc({
                binding: { docId: "doc-9", fileName: "a.figcraft" },
                name: "a.figcraft",
                bytes: new Uint8Array(),
                saveAs: true,
                pickDir: async () => null,
            }),
        ).rejects.toBeInstanceOf(SaveCancelled);
        expect(mocks.importDoc).not.toHaveBeenCalled();
    });

    it("surfaces the missing-account case as a typed message the UI can localise", async () => {
        mocks.getUserDocs.mockResolvedValue({ library: null, home: null, home_path: null });
        await expect(
            saveAppFileToDoc({
                binding: null,
                name: "a.figcraft",
                bytes: new Uint8Array(),
                saveAs: false,
            }),
        ).rejects.toThrow(new RegExp(NO_USER_DOCS_HOME));
    });
});
