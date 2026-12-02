/**
 * 「另存为：存到哪」—— doc 目录选择器作为 promise。
 *
 * 与 `saveAsStore`（工作区版本）同一个形状，只多一点：默认落点与**文件名**。
 * 另存为是「存成什么名字、放在哪」两个问题一起答的，所以结果不是裸 `dirId`：
 * 只回目录的话，用户重复另存为同一份文档只能得到 `名字 (2).docx`，改名这个
 * 动作在 UI 上根本没有入口。
 *
 * 用 store 而不是 props：对话框只挂载一次（AppLayout），而需要它的宿主在
 * 不同子树里——编辑器面板的 app 预览、左栏单独的 app 画布。
 */
import { create } from "zustand";

/** 一次另存为的落点：目录 + 用户确认过的文件名。 */
export interface DocSaveAsTarget {
    dirId: string;
    /** `stem + ext`，可能是用户改过的名字。 */
    fileName: string;
}

export interface DocSaveAsRequest {
    /** app 交回的文件名，作为输入框的初值与去重的输入。 */
    fileName: string;
    /** 预选目录（`我的文档` 的 dir_id）。 */
    preferredDirId: string | null;
}

interface PendingRequest extends DocSaveAsRequest {
    resolve: (target: DocSaveAsTarget | null) => void;
}

interface DocSaveAsState {
    request: PendingRequest | null;
    open: (request: DocSaveAsRequest) => Promise<DocSaveAsTarget | null>;
    settle: (target: DocSaveAsTarget | null) => void;
}

export const useDocSaveAsStore = create<DocSaveAsState>((set, get) => ({
    request: null,
    open: (request) =>
        new Promise<DocSaveAsTarget | null>((resolve) => {
            // 一次只有一个选择器：后来的请求把前一个按「取消」结掉，
            // 否则前一个 promise 永远挂着，保存流程就静默死在那里。
            get().request?.resolve(null);
            set({ request: { ...request, resolve } });
        }),
    settle: (target) => {
        const pending = get().request;
        set({ request: null });
        pending?.resolve(target);
    },
}));

/** 打开 doc 目录选择器，等用户确认落点；`null` = 取消。 */
export function openDocSaveAs(request: DocSaveAsRequest): Promise<DocSaveAsTarget | null> {
    return useDocSaveAsStore.getState().open(request);
}