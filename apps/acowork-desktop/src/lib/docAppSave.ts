/**
 * 三方 app 的字节落到 doc 在线文档 —— 唯一一处「app 存到哪」的判断。
 *
 * 契约（与产品确认过的 Save As 设计）：
 *
 * 1. **目标域只有 doc 树**。app 的「新文件 / 另存为」不再落到 agent 工作区：
 *    工作区是 agent 私有、随会话漂移、跨设备不可达，而 doc 条目有稳定 `doc_id`
 *    与真实路径，才能被 agent 用 `doc_read`、被人用侧栏打开。
 * 2. **默认落 `我的文档`**（`GET /user-docs` 的 `home`）。选择器可以换目录，
 *    但默认就是它，不让用户每次从头找。
 * 3. **同名不覆盖**：`名字 (2).docx`。`doc` 的 import 接口对重名直接 409，
 *    覆盖是数据丢失，所以这里先把空闲名字算出来。
 * 4. 返回的 `DocMeta` 必须被调用方用来 **rebind** 预览面板（`openDoc`）：
 *    否则用户继续编辑，保存仍写回旧文件 —— 这是本模块唯一的调用约束。
 */
import * as docApi from "./doc-api";
import { SaveCancelled } from "./workspaceFileSave";

/** 一次「存到 doc」的结果：新条目 + 它落在哪。 */
export interface DocAppSaveResult {
    doc: import("./doc-types").DocMeta;
    dirId: string;
}

/** 没有账号时抛出的稳定消息前缀：UI 层据此换成自己的措辞（i18n 不进业务层）。 */
export const NO_USER_DOCS_HOME = "no user home directory";

/** 同名后缀的模板：`纪要 (2).docx`。与服务端 `copy` 的「副本」措辞区分开：
 *  这里是「同一个名字的第 N 份」，不是「一份拷贝」。 */
export function freeDocFileName(taken: readonly string[], name: string): string {
    const dot = name.lastIndexOf(".");
    const stem = dot > 0 ? name.slice(0, dot) : name;
    const ext = dot > 0 ? name.slice(dot) : "";
    const lower = new Set(taken.map((n) => n.toLowerCase()));
    if (!lower.has(name.toLowerCase())) return name;
    for (let i = 2; i < 1000; i += 1) {
        const candidate = `${stem} (${i})${ext}`;
        if (!lower.has(candidate.toLowerCase())) return candidate;
    }
    return `${stem} (${Date.now()})${ext}`;
}

/**
 * 当前用户的 `我的文档` 目录 id。没有账号（本地单用户模式）时抛错 —— 调用方
 * 应当提示「需要登录账号」，而不是悄悄退回工作区：落点的域变了，不能两种都算
 * 「保存成功」。
 */
export async function myDocsDirId(): Promise<string> {
    const view = await docApi.getUserDocs();
    const dirId = view.home?.dir_id;
    if (!dirId) {
        throw new Error(`${NO_USER_DOCS_HOME}: sign in to save into 我的文档`);
    }
    return dirId;
}

/**
 * 把 app 交回的字节存成 doc 文件条目。
 *
 * `dirId` 由调用方决定（默认 `我的文档`；Save As 选择器给出别的目录），本函数
 * 只负责命名去重与上传，因此可以单独测试，也不需要知道 UI 存在。
 */
export async function saveAppBytesToDoc(input: {
    dirId: string;
    name: string;
    bytes: Uint8Array;
}): Promise<DocAppSaveResult> {
    const { dirId, name, bytes } = input;
    // 只读一次目标目录：名字去重的输入就是它这一层已有的文件名。
    const tree = await docApi.getTree(dirId);
    const taken = tree.files.filter((f) => !f.deleted).map((f) => f.name);
    const freeName = freeDocFileName(taken, name);
    // import 只认 File：Blob 部分就是字节本身，名字显式带上，别让 FormData 猜。
    const file = new File([new Uint8Array(bytes)], freeName);
    const doc = await docApi.importDoc(dirId, file);
    return { doc, dirId };
}
/**
 * app 的一次「保存」——两条分支（默认落点 / 另存为选目录）都收在这里，调用方
 * 只需要告诉它 `saveAs` 和「怎么问用户目录」。
 *
 * `pickDir` 由调用方注入而不是本模块自己弹窗：这个模块是**业务层**，UI 是
 * middleware，反过来依赖会把选择器焊死在唯一的宿主上（编辑器面板和左栏 app
 * 画布是两个宿主，`stores/docSaveAsStore` 是它们共用的那一个）。
 */
export async function saveAppFileToDoc(input: {
    name: string;
    bytes: Uint8Array;
    /** 用户点了另存为：先选目录，再落盘。 */
    saveAs: boolean;
    /** 询问目标目录；`null` = 用户取消。`saveAs` 为真时必须提供。 */
    pickDir?: (defaults: {
        fileName: string;
        preferredDirId: string;
    }) => Promise<string | null>;
}): Promise<DocAppSaveResult> {
    const { name, bytes, saveAs, pickDir } = input;
    const homeDirId = await myDocsDirId().catch(() => null);
    if (!homeDirId) {
        // 落点的域变了就不能两种都算「保存成功」：没有账号时提示登录，
        // 不悄悄退回 agent 工作区。
        throw new Error(`${NO_USER_DOCS_HOME}: sign in to save into 我的文档`);
    }
    let dirId = homeDirId;
    if (saveAs) {
        if (!pickDir) throw new Error("saveAs needs pickDir: refusing to guess a target");
        const picked = await pickDir({ fileName: name, preferredDirId: homeDirId });
        if (!picked) throw new SaveCancelled();
        dirId = picked;
    }
    return saveAppBytesToDoc({ dirId, name, bytes });
}
