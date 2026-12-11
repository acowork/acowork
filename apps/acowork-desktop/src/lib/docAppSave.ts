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
 * 3. **保存 ≠ 另存为**：已经有绑定、app 又没要另存为，那就是**原位覆盖** ——
 *    不问目标、不查重名、不产生第二个文件。只有 app 明确 `saveAs` 才问目录，
 *    而且**第一次保存也一样问**：`binding` 为空只说明这篇还没存过，不说明
 *    用户不要选位置（第一次点 Save As 悄悄落到 我的文档 = 用户说的「点了没反应」）。
 *    宿主**不**从文件名猜另存为：普通保存传 `saveAs: false`、Save As 页传
 *    `true`，由 app 的 `SaveIntent` 决定；靠名字推断会把普通保存误判成另存为，
 *    用户每按一次保存就被问一次目录。
 * 4. **新建条目才去重名**：`名字 (2).docx`。`doc` 的 import 接口对重名直接 409，
 *    覆盖是数据丢失，所以只有走新建时才把空闲名字算出来。
 * 5. 返回的 `binding` 必须被调用方用来 **rebind** 预览面板（`openDoc`）：
 *    否则用户继续编辑，保存仍写回旧文件 —— 这是本模块唯一的调用约束。
 */
import * as docApi from "./doc-api";
import type { DocMeta } from "./doc-types";
import { SaveCancelled } from "./workspaceFileSave";

/** 一次「存到 doc」的结果：新条目 + 它落在哪。 */
export interface DocAppSaveResult {
    doc: DocMeta;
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
    const { dirId, bytes } = input;
    // app 给的可能是路径（craft 宿主把下载文件按 `path` 报上来），条目名只能是
    // 文件名本身 —— 顺带让「同一个文档」的比较不被目录前缀带偏。
    const name = baseName(input.name);
    // 只读一次目标目录：名字去重的输入就是它这一层已有的文件名。
    const tree = await docApi.getTree(dirId);
    const taken = tree.files.filter((f) => !f.deleted).map((f) => f.name);
    const freeName = freeDocFileName(taken, name);
    // import 只认 File：Blob 部分就是字节本身，名字显式带上，别让 FormData 猜。
    const file = new File([new Uint8Array(bytes)], freeName);
    const doc = await docApi.importDoc(dirId, file);
    return { doc, dirId };
}
/** 把 app 交回的名字收敛成条目名：最后一个路径分隔符之后的部分。 */
export function baseName(name: string): string {
    const base = name.split(/[\\/]/).pop();
    return (base ?? "").trim() || "document";
}

/**
 * 一个「已经拥有某份文档」的 surface 的绑定：条目 id + 它的人读全名。
 *
 * 名字不是另存为的判据（见模块注释 3），只用于覆盖后把 app 交上来的新名字记
 * 下来；真正的判据是扩展名 —— 见 `sameFileKind`。
 */
export interface DocAppBinding {
    docId: string;
    /** `stem + ext`，与 app 交上来的名字同一口径。 */
    fileName: string;
    /**
     * 条目所在的目录 —— **只在 surface 自己建过它时才知道**（条目本身不带
     * `dir_id`，`GET /docs/{id}` 只有人读路径）。导出别的格式时用来落在同一个
     * 目录；不知道就退回 `我的文档`。
     */
    dirId?: string;
}

/**
 * 用户在另存为里改的名字，补回 app 交上来的扩展名。
 *
 * 库里的条目靠 `ext` 分通道：`.xlsx` 是二进制条目（字节端点），没有扩展名就是
 * Markdown 文档（版本化文本更新）。用户把名字改成 `B` 时，若不补扩展名，工作簿
 * 的字节会被当成一份 Markdown 存档 —— 重开就是「不是本 app 能读的文件」。
 */
export function withAppExtension(name: string, appName: string): string {
    const want = extOf(name);
    const have = extOf(appName);
    if (want || !have) return name;
    return `${name}.${have}`;
}

/** `a/b/Book1.XLSX` → `xlsx`；`document` → `""`。 */
function extOf(name: string): string {
    const base = baseName(name);
    const dot = base.lastIndexOf(".");
    return dot > 0 ? base.slice(dot + 1).toLowerCase() : "";
}

/**
 * 「这份字节还是同一个文件吗」—— 扩展名相同就是同一个文件。
 *
 * 扩展名是**文件种类**，不是猜出来的语义：库里的 `ext` 为空 = Markdown 文档
 * （文本通道），非空 = 二进制条目（字节通道），两条通道不能混写。所以覆盖前
 * 必须对一次种类，否则 `gridcraft` 导出 PDF（同一个保存通道、名字叫
 * `Book1.pdf`）会把绑定的 `Book1.xlsx` 换成一份 PDF，重开就成了「不是本 app
 * 能读的文件」。
 */
export function sameFileKind(docExt: string | null | undefined, name: string): boolean {
    const want = extOf(name);
    const have = (docExt ?? "").toLowerCase();
    // `ext` 为空是 Markdown：接受无扩展名，以及服务端同样导入成 Markdown 的 .md/.txt。
    if (!have) return want === "" || want === "md" || want === "txt";
    return want === have;
}

/**
 * 在库里覆盖一个条目的字节 —— 「原位置保存」的唯一定义。
 *
 * 库里有两种条目，同一个动作要分两条路：导入文件（`ext` 非空）存的是字节，
 * 用 `saveDocFile`；文本导入（`.md` / `.txt`）落成了 Markdown 文档（`ext`
 * 为空），服务端只接受带版本的更新，直接塞字节会被 400 拒掉。判断依据是条目
 * 自己的 `ext`，不是调用方猜的扩展名。
 */
export async function overwriteDocBytes(docId: string, bytes: Uint8Array): Promise<void> {
    const read = await docApi.getDoc(docId);
    await writeDocBytes(read.meta, bytes);
}

/** `overwriteDocBytes` 的 meta 已知版本：调用方刚读过 meta 时不重复读。 */
async function writeDocBytes(meta: DocMeta, bytes: Uint8Array): Promise<void> {
    if (meta.ext) {
        await docApi.saveDocFile(meta.doc_id, bytes);
        return;
    }
    // 与服务的导入一致：非法 UTF-8 用替换字符，而不是拒绝这次保存。
    const content = new TextDecoder("utf-8").decode(bytes);
    await docApi.updateDoc(meta.doc_id, { base_version: meta.version, content });
}

/**
 * 这次保存到底做了什么 —— 调用方要据此决定后续动作，所以是显式的三态而不是
 * 一个 boolean（`覆盖` 和 `在同目录留了个别的文件` 都要回答 `created=false`，
 * 但前者要刷新自己的缓存、后者不能）。
 */
export type DocAppSaveAction =
    | "overwrote" /* 写回了绑定条目 */
    | "created" /* 新建了绑定条目，调用方应当 rebind */
    | "exported" /* 种类变了：新建了别的条目，绑定不动 */;

/** `saveAppFileToDoc` 的结果：这个 surface 现在拥有哪个条目、这次做了什么。 */
export interface DocAppSaveOutcome {
    binding: DocAppBinding;
    action: DocAppSaveAction;
    /**
     * 条目在库里真正叫的名字（含扩展名、含去重后缀）。
     *
     * 和 `binding.fileName` 是**两个问题**：绑定记 app 交上来的名字（比较「还是
     * 同一份文档吗」），这个记用户打开 我的文档 时会看到的条目名。Save As 改了名、
     * 或去重加了 `(2)`，app 的标题栏要跟着变，否则它一直显示旧名字。
     */
    docName?: string;
}

/** 条目的显示名：库里 `name` 不含 `ext`，两者拼起来才是用户看到的文件名。 */
function displayName(meta: { name: string; ext?: string | null }): string {
    return meta.ext ? `${meta.name}.${meta.ext}` : meta.name;
}

/**
 * app 的一次「保存」——「存到哪」的全部判断都在这里。
 *
 * 判断顺序就是用户的三种意图，没有第四条路：
 *
 * 1. **有绑定、app 没要另存为** → 原位覆盖。不弹框、不查重名、不产生第二个
 *    文件；这就是「保存」。扩展名变了（同一个通道导出 PDF / 另存为别的格式）
 *    则落在同目录当一个新条目，绑定不动 —— 覆盖会把 xlsx 写成 PDF。
 * 2. **还没有绑定**（画布第一次保存）→ 静默建在 `我的文档`，**不问**，即使
 *    app 报的是 `saveAs`：一个带 `saveAs` 的首次保存不是「另存到哪」，而是
 *    「这个文档还没有名字」。`gridcraft` 就是如此 —— 它的文档在宿主里永远没有
 *    文件路径，于是每一次 File › Save 都走它自己的「Save As」页面，全都报
 *    `saveAs`。按 flag 弹框的话，用户每按一次保存就被问一次位置。
 * 3. **有绑定、app 明确要另存为** → 选目录**并改名**（默认 `我的文档`），新建，
 *    交给调用方 rebind。
 *
 * 宿主不从文件名推断另存为：`gridcraft` 旧桥把 `saveAs` 恒写成 false，另存为与
 * PDF 导出都是「换个名字再发一次同一个 save」。拿名字当判据，普通保存也会因为
 * 名字对不上而每按一次弹一次目录 —— 这个推断已经删掉，另存为靠 app 修好桥
 * （`SaveMessage.save_as`）之后如实报上来。
 *
 * `pickDir` 由调用方注入而不是本模块自己弹窗：这个模块是**业务层**，UI 是
 * middleware（编辑器面板与左栏画布两个宿主共用 `stores/docSaveAsStore`）。
 */
export async function saveAppFileToDoc(input: {
    /** 这个 surface 已经拥有的条目；`null` = 还没存过。 */
    binding: DocAppBinding | null;
    name: string;
    bytes: Uint8Array;
    /** app 明确要求另存为。 */
    saveAs: boolean;
    /** 询问落点（目录 + 可改的名字）；`null` = 用户取消。需要问却没给 = 调用方的 bug。 */
    pickDir?: (defaults: {
        fileName: string;
        preferredDirId: string;
    }) => Promise<{ dirId: string; fileName: string } | null>;
}): Promise<DocAppSaveOutcome> {
    const { binding, name, bytes, saveAs, pickDir } = input;
    const fileName = baseName(name);
    if (binding && !saveAs) {
        const read = await docApi.getDoc(binding.docId);
        if (sameFileKind(read.meta.ext, fileName)) {
            await writeDocBytes(read.meta, bytes);
            // 覆盖后的名字以 app 为准：它换了名字但种类没变，仍是同一个条目。
            return {
                binding: { ...binding, fileName },
                action: "overwrote",
                docName: displayName(read.meta),
            };
        }
        // 种类变了 = 这次交上来的不是这个文档的新版本（导出 PDF 最常见）。
        // 同目录留一个新条目，当前文档继续指向原来那个。
        const dirId = binding.dirId ?? (await myDocsDirId());
        await saveAppBytesToDoc({ dirId, name: fileName, bytes });
        return { binding, action: "exported" };
    }
    const homeDirId = await myDocsDirId().catch(() => null);
    if (!homeDirId) {
        // 落点的域变了就不能两种都算「保存成功」：没有账号时提示登录，
        // 不悄悄退回 agent 工作区。
        throw new Error(`${NO_USER_DOCS_HOME}: sign in to save into 我的文档`);
    }
    // app 要另存为就问，**包括第一次**：`binding` 为空只说明这篇还没存过，
    // 不说明用户不要选位置 —— 第一次点 Save As 不弹框、悄悄用 app 自己的
    // 名字落到 我的文档，用户看到的就是「点了没反应」。
    // `binding` 在场的判断留给上面的原位覆盖分支（`!saveAs`），这里不看它。
    let dirId = homeDirId;
    let entryName = fileName;
    if (saveAs) {
        if (!pickDir) throw new Error("Save As needs pickDir: refusing to guess a target");
        // 这份文档已经在一个目录里时，默认就落在它旁边：用户点另存为是要换个
        // 名字，不是要把它从收藏的目录里挪回 我的文档。
        const preferredDirId = binding?.dirId ?? homeDirId;
        const picked = await pickDir({ fileName, preferredDirId });
        if (!picked) throw new SaveCancelled();
        dirId = picked.dirId;
        entryName = withAppExtension(baseName(picked.fileName), fileName);
    }
    const { doc } = await saveAppBytesToDoc({ dirId, name: entryName, bytes });
    // 绑定里记的是 **app 交上来的名字**，不是条目最终落盘的名字：去重可能把它
    // 变成 `草图 (2).figcraft`，而 app 那边仍然叫它 `草图.figcraft` —— 下一次
    // Save 必须被认成同一个文档，否则每存一次就多一个文件。
    return {
        binding: { docId: doc.doc_id, fileName: entryName, dirId },
        action: "created",
        docName: displayName(doc),
    };
}
