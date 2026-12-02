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

/**
 * 同名后缀的模板：`纪要 (2).docx`。与服务端 `copy` 的「副本」措辞区分开：
 * 这里是「同一个名字的第 N 份」，不是「一份拷贝」。
 *
 * `taken` 必须是**不带扩展名的名字**（`DocMeta.name` 就是 stem，扩展名在
 * `DocMeta.ext`）：服务端的唯一性规则是「一个目录里一个 stem 只能有一个条目」，
 * 比的是 stem，用 `纪要.docx` 去比永远不命中 —— 那正是「重名直接 409」的来源。
 */
export function freeDocFileName(takenStems: readonly string[], name: string): string {
    const dot = name.lastIndexOf(".");
    const stem = dot > 0 ? name.slice(0, dot) : name;
    const ext = dot > 0 ? name.slice(dot) : "";
    const taken = new Set(takenStems.map((n) => n.toLowerCase()));
    if (!taken.has(stem.toLowerCase())) return name;
    for (let i = 2; i < 1000; i += 1) {
        const candidate = `${stem} (${i})`;
        if (!taken.has(candidate.toLowerCase())) return `${candidate}${ext}`;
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
 * 在库里覆盖一个条目的字节 —— 「原位置保存」的唯一定义。
 *
 * 库里有两种条目，同一个动作要分两条路：导入文件（`ext` 非空）存的是字节，
 * 用 `saveDocFile`；文本导入（`.md` / `.txt`）落成了 Markdown 文档（`ext`
 * 为空），服务端只接受带版本的更新，直接塞字节会被 400 拒掉。判断依据是条目
 * 自己的 `ext`，不是调用方猜的扩展名 —— 所以先读一次 meta。
 */
export async function overwriteDocBytes(docId: string, bytes: Uint8Array): Promise<void> {
    const read = await docApi.getDoc(docId);
    if (read.meta.ext) {
        await docApi.saveDocFile(docId, bytes);
        return;
    }
    // 与服务的导入一致：非法 UTF-8 用替换字符，而不是拒绝这次保存。
    const content = new TextDecoder("utf-8").decode(bytes);
    await docApi.updateDoc(docId, { base_version: read.meta.version, content });
}

/** `saveAppFileToDoc` 的结果：落到哪个条目、这次是新建还是覆盖。 */
export interface DocAppSaveOutcome {
    docId: string;
    /** `true` = 新建了条目（调用方应当把它 rebind 成当前文档）。 */
    created: boolean;
}

/**
 * app 的一次「保存」。三条分支收在这里，调用方只需要告诉它 `saveAs`、
 * 「已经绑定了哪个条目」和「怎么问用户目录」。
 *
 * - 有绑定 + Save：原地覆盖绑定的条目，不弹框、不重名、不产生第二个文件。
 * - 无绑定 + Save：新建在 `我的文档`（新建文件默认落点），也**不弹框** ——
 *   保存不是「另存为」，没有要问的东西。
 * - Save As：先选目录（默认 `我的文档`），新建，并让调用方 rebind。
 *
 * `pickDir` 由调用方注入而不是本模块自己弹窗：这个模块是**业务层**，UI 是
 * middleware，反过来依赖会把选择器焊死在唯一的宿主上（编辑器面板和左栏 app
 * 画布是两个宿主，`stores/docSaveAsStore` 是它们共用的那一个）。
 */
export async function saveAppFileToDoc(input: {
    /** 这个画布已经拥有的条目；`null` = 还没存过。 */
    boundDocId: string | null;
    name: string;
    bytes: Uint8Array;
    /** 用户点了另存为：先选目录，再落盘。 */
    saveAs: boolean;
    /** 询问目标目录；`null` = 用户取消。`saveAs` 为真时必须提供。 */
    pickDir?: (defaults: {
        fileName: string;
        preferredDirId: string;
    }) => Promise<string | null>;
}): Promise<DocAppSaveOutcome> {
    const { boundDocId, name, bytes, saveAs, pickDir } = input;
    if (boundDocId && !saveAs) {
        await overwriteDocBytes(boundDocId, bytes);
        return { docId: boundDocId, created: false };
    }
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
    const { doc } = await saveAppBytesToDoc({ dirId, name, bytes });
    return { docId: doc.doc_id, created: true };
}
