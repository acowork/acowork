/**
 * 「另存为：存到哪」—— doc 目录选择器作为 promise。
 *
 * 与 `saveAsStore`（工作区版本）同一个形状，只多一点：默认落点。app 的另存为
 * 默认是 `我的文档`，选择器只是允许用户换个目录，不要求他每次从头找。
 *
 * 用 store 而不是 props：对话框只挂载一次（AppLayout），而需要它的宿主在
 * 不同子树里——编辑器面板的 app 预览、左栏单独的 app 画布。
 */
import { create } from "zustand";

export interface DocSaveAsRequest {
    /** app 交回的文件名，用于提示与去重后的最终命名。 */
    fileName: string;
    /** 预选目录（`我的文档` 的 dir_id）。 */
    preferredDirId: string | null;
}

interface PendingRequest extends DocSaveAsRequest {
    resolve: (dirId: string | null) => void;
}

interface DocSaveAsState {
    request: PendingRequest | null;
    open: (request: DocSaveAsRequest) => Promise<string | null>;
    settle: (dirId: string | null) => void;
}

export const useDocSaveAsStore = create<DocSaveAsState>((set, get) => ({
    request: null,
    open: (request) =>
        new Promise<string | null>((resolve) => {
            // 一次只有一个选择器：后来的请求把前一个按「取消」结掉，
            // 否则前一个 promise 永远挂着，保存流程就静默死在那里。
            get().request?.resolve(null);
            set({ request: { ...request, resolve } });
        }),
    settle: (dirId) => {
        const pending = get().request;
        set({ request: null });
        pending?.resolve(dirId);
    },
}));

/** 打开 doc 目录选择器，等用户选一个目录；`null` = 取消。 */
export function openDocSaveAs(request: DocSaveAsRequest): Promise<string | null> {
    return useDocSaveAsStore.getState().open(request);
}