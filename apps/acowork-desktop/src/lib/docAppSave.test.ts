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
}));

vi.mock("./doc-api", () => ({
    getTree: mocks.getTree,
    importDoc: mocks.importDoc,
    getUserDocs: mocks.getUserDocs,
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
});

describe("freeDocFileName", () => {
    it("keeps the name when it is free", () => {
        expect(freeDocFileName(["纪要.docx"], "方案.docx")).toBe("方案.docx");
    });

    it("appends (2) before the extension, never after", () => {
        expect(freeDocFileName(["方案.docx"], "方案.docx")).toBe("方案 (2).docx");
        expect(freeDocFileName(["方案.docx", "方案 (2).docx"], "方案.docx")).toBe(
            "方案 (3).docx",
        );
    });

    it("compares case-insensitively (Windows/macOS would otherwise collide on disk)", () => {
        expect(freeDocFileName(["Report.DOCX"], "report.docx")).toBe("report (2).docx");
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
            files: [{ doc_id: "doc-1", name: "方案.docx", deleted: false }],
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
        mocks.importDoc.mockResolvedValue({ doc_id: "doc-9", name: "草图.figcraft" });
        mocks.getUserDocs.mockResolvedValue(home);
    });

    it("lands a plain save in 我的文档 without asking", async () => {
        const pickDir = vi.fn();
        const { dirId } = await saveAppFileToDoc({
            name: "草图.figcraft",
            bytes: new Uint8Array([1]),
            saveAs: false,
            pickDir,
        });
        expect(dirId).toBe("dir-home");
        expect(pickDir).not.toHaveBeenCalled();
    });

    it("asks for a directory on Save As, offering 我的文档 as the default", async () => {
        const pickDir = vi.fn().mockResolvedValue("dir-other");
        const { dirId } = await saveAppFileToDoc({
            name: "草图.figcraft",
            bytes: new Uint8Array([1]),
            saveAs: true,
            pickDir,
        });
        expect(pickDir).toHaveBeenCalledWith({
            fileName: "草图.figcraft",
            preferredDirId: "dir-home",
        });
        expect(dirId).toBe("dir-other");
    });

    it("refuses Save As with no picker instead of guessing a target", async () => {
        await expect(
            saveAppFileToDoc({ name: "a.figcraft", bytes: new Uint8Array(), saveAs: true }),
        ).rejects.toThrow(/pickDir/);
        expect(mocks.importDoc).not.toHaveBeenCalled();
    });

    it("throws SaveCancelled when the picker is dismissed", async () => {
        const { SaveCancelled } = await import("./workspaceFileSave");
        await expect(
            saveAppFileToDoc({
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
            saveAppFileToDoc({ name: "a.figcraft", bytes: new Uint8Array(), saveAs: false }),
        ).rejects.toThrow(new RegExp(NO_USER_DOCS_HOME));
    });
});
