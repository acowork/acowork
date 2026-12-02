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
            home_path: "用户文档库/u-alice",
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
        home_path: "用户文档库/u-alice",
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
        mocks.getDoc.mockResolvedValue({ meta: { doc_id: "doc-9", ext: "figcraft", version: 1 }, content: "" });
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
            binding: { docId: "doc-9", fileName: "草图.figcraft" },
            created: true,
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
            created: false,
        });
        expect(pickDir).not.toHaveBeenCalled();
        expect(mocks.importDoc).not.toHaveBeenCalled();
        expect(mocks.getTree).not.toHaveBeenCalled();
        expect(mocks.saveDocFile).toHaveBeenCalledWith("doc-9", new Uint8Array([2]));
    });

    it("writes a text entry back through the versioned update, not the byte endpoint", async () => {
        // `.md` 导入落成了 Markdown 文档（ext 为空），服务端只收带版本的更新；
        // 用字节端点覆盖会被 400 拒掉。
        mocks.getDoc.mockResolvedValue({ meta: { doc_id: "doc-9", ext: null, version: 3 }, content: "" });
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

    it("asks for a directory on Save As, offering 我的文档 as the default", async () => {
        const pickDir = vi.fn().mockResolvedValue("dir-other");
        const out = await saveAppFileToDoc({
            binding: null,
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
        expect(out.created).toBe(true);
    });

    it("Save As from a bound entry makes a new file instead of overwriting it", async () => {
        const out = await saveAppFileToDoc({
            binding: { docId: "doc-9", fileName: "草图.figcraft" },
            name: "草图.figcraft",
            bytes: new Uint8Array([3]),
            saveAs: true,
            pickDir: async () => "dir-home",
        });
        expect(out.created).toBe(true);
        expect(mocks.saveDocFile).not.toHaveBeenCalled();
        expect(mocks.importDoc).toHaveBeenCalled();
    });

    it("treats a renamed save as a new document even without the saveAs flag", async () => {
        // `gridcraft` 从不设 `saveAs`：它的另存为与 PDF 导出都是「换个文件名再
        // 保存」。只看 flag 会把这种保存当成原地覆盖，静默毁掉原文档。
        const pickDir = vi.fn().mockResolvedValue("dir-home");
        const out = await saveAppFileToDoc({
            binding: { docId: "doc-9", fileName: "报表.xlsx" },
            name: "报表.pdf",
            bytes: new Uint8Array([9]),
            saveAs: false,
            pickDir,
        });
        expect(pickDir).toHaveBeenCalledWith({
            fileName: "报表.pdf",
            preferredDirId: "dir-home",
        });
        expect(out.created).toBe(true);
        expect(mocks.saveDocFile).not.toHaveBeenCalled();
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
        expect(second.created).toBe(false);
        expect(pickDir).not.toHaveBeenCalled();
        expect(mocks.saveDocFile).toHaveBeenCalledWith("doc-9", new Uint8Array([2]));
    });

    it("refuses Save As with no picker instead of guessing a target", async () => {
        await expect(
            saveAppFileToDoc({
                binding: null,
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
                binding: null,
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
