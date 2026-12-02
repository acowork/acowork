/**
 * 选择器是一份 promise 契约（目录 **+ 另存为的名字**）：只有一个宿主（AppLayout 的 `DocSaveAsHost`），
 * 但两个 app 画布都可能请它弹窗。断言的是**不会挂死**：第二个请求把第一个按
 * 「取消」结掉，而不是让它永远 pending —— 一个挂着的 promise 会把保存流程
 * 静默冻在那里，用户看到的只是「没反应」。
 */
import { describe, expect, it, beforeEach } from "vitest";
import { openDocSaveAs, useDocSaveAsStore } from "./docSaveAsStore";

beforeEach(() => {
    useDocSaveAsStore.setState({ request: null });
});

describe("openDocSaveAs", () => {
    it("publishes the request the host renders", async () => {
        const picked = openDocSaveAs({ fileName: "草图.figcraft", preferredDirId: "dir-home" });
        const request = useDocSaveAsStore.getState().request;
        expect(request?.fileName).toBe("草图.figcraft");
        expect(request?.preferredDirId).toBe("dir-home");

        useDocSaveAsStore.getState().settle({ dirId: "dir-other", fileName: "草图.figcraft" });
        await expect(picked).resolves.toEqual({ dirId: "dir-other", fileName: "草图.figcraft" });
        expect(useDocSaveAsStore.getState().request).toBeNull();
    });

    it("settles as cancelled when the user dismisses the dialog", async () => {
        const picked = openDocSaveAs({ fileName: "a.figcraft", preferredDirId: null });
        useDocSaveAsStore.getState().settle(null);
        await expect(picked).resolves.toBeNull();
    });

    it("cancels the previous request instead of stacking two dialogs", async () => {
        const first = openDocSaveAs({ fileName: "first.figcraft", preferredDirId: "dir-home" });
        const second = openDocSaveAs({ fileName: "second.figcraft", preferredDirId: "dir-home" });

        await expect(first).resolves.toBeNull();
        expect(useDocSaveAsStore.getState().request?.fileName).toBe("second.figcraft");

        useDocSaveAsStore.getState().settle({ dirId: "dir-home", fileName: "second.figcraft" });
        await expect(second).resolves.toEqual({ dirId: "dir-home", fileName: "second.figcraft" });
    });
});