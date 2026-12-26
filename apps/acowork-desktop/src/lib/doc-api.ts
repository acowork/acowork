/**
 * Doc REST API 客户端 — 对齐 acowork-doc 服务端（core/acowork-doc/src/api）。
 *
 * 路径前缀：`{gw}/api/doc/...`（Gateway doc_proxy 反代挂载，剥 `/api/doc`
 * 前缀转发到 doc 进程；见 acowork-gateway/src/http/doc_proxy.rs）。
 * 错误格式：`{"error": {"code": "...", "message": "..."}}`（见 acowork-doc/src/api/mod.rs）。
 * 人类操作默认带 `X-Actor: human`（Gateway 会覆盖为可信 human，防伪造 agent:xxx）。
 */

import { getGatewayUrl } from "./config";
import { NOT_AUTHORIZED, permissionMessage } from "./api-error";
import { acquire, reportRejected } from "./session/tokens";
import type {
  Ace,
  ApproveResult,
  CreateDirInput,
  CreateDocInput,
  CreateLibraryInput,
  DirMeta,
  DocMeta,
  DocRead,
  DocResolveResult,
  DocTreeNode,
  MoveDocInput,
  PermissionsView,
  ProjectDocsView,
  RenameDirInput,
  ReviewInput,
  SearchHit,
  TrashEntry,
  UpdateDocInput,
  UpdateLibraryInput,
  UpdateRequest,
  UserDocsView,
  UserHomeEntry,
  WorkflowDocsView,
} from "./doc-types";

/** 当前人类操作者标识（服务端约定：human，doc_proxy 注入） */
const HUMAN_ACTOR = "human";

/**
 * 统一列表信封（`acowork_core::list_page::ListPage`）—— doc / pm 两个服务
 * 同一个形状：条目在 `items`，`total` 是切页前的命中总数，`has_more` 说明
 * 还有没有下一页。列表接口一律读 `items`，不要再按裸数组解。
 */
interface DocListPage<T> {
  items: T[];
  total: number;
  offset: number;
  limit: number;
  returned: number;
  has_more: boolean;
}

/** 服务端单页上限（`acowork_core::list_page::MAX_LIST_PAGE`）。 */
const MAX_DOC_LIST_PAGE = 200;

/**
 * 翻完所有页 —— 只给确实要**全集**的内部面板（审核队列 / 回收站 / 请求历史
 * 这些本来就小的集合）。会翻页的 UI 列表自己按 `limit`/`offset` 取。
 */
async function docListAll<T>(path: string, signal?: AbortSignal): Promise<T[]> {
  const sep = path.includes("?") ? "&" : "?";
  const all: T[] = [];
  for (let offset = 0; ; ) {
    const page = await request<DocListPage<T>>(
      `${path}${sep}limit=${MAX_DOC_LIST_PAGE}&offset=${offset}`,
      { signal },
    );
    all.push(...page.items);
    if (!page.has_more || page.items.length === 0) return all;
    offset += page.items.length;
  }
}

export class DocApiError extends Error {
  readonly code: string;
  readonly status: number;
  /** For denials: the capability tier that refused (`use`/`manage`/…). */
  readonly required?: string;

  constructor(status: number, code: string, message: string, required?: string) {
    super(message);
    this.name = "DocApiError";
    this.code = code;
    this.status = status;
    this.required = required;
  }
}

/** 把一次失败的响应体翻成 `DocApiError`（`request()` 与 XHR 上传共用）。 */
function toDocApiError(status: number, rawBody: string): DocApiError {
  let code = "http_error";
  let message = `HTTP ${status}`;
  let required: string | undefined;
  try {
    const body = JSON.parse(rawBody) as {
      error?: { code?: string; message?: string; required?: string } | string;
      code?: string;
      message?: string;
      required?: string;
    };
    if (typeof body.error === "object" && body.error !== null) {
      // acowork-doc's nested envelope {"error":{"code","message","required"}}.
      code = body.error.code ?? code;
      message = body.error.message ?? message;
      required =
        typeof body.error.required === "string" ? body.error.required : undefined;
    } else if (typeof body.code === "string") {
      // Gateway ACL middleware's flat envelope (403 fires here before
      // the request ever reaches the doc service).
      code = body.code;
      message = body.message ?? message;
      required = typeof body.required === "string" ? body.required : undefined;
    }
  } catch {
    // 非 JSON 响应体，保留默认
  }
  // 权限拒绝统一换成可操作的本地化文案（ADR-087 D5.3），
  // 服务端原文保留在 DocApiError.code / required 里供分类。
  if (status === 403 || code === NOT_AUTHORIZED) {
    message = permissionMessage(required);
  }
  return new DocApiError(status, code, message, required);
}

async function request<T>(
  path: string,
  init?: RequestInit & { actor?: string },
): Promise<T> {
  const { actor = HUMAN_ACTOR, ...rest } = init ?? {};
  const headers: Record<string, string> = {
    "X-Actor": actor,
    ...(rest.headers as Record<string, string> | undefined),
  };
  if (rest.body && !(rest.body instanceof FormData) && !headers["Content-Type"]) {
    headers["Content-Type"] = "application/json";
  }

  const res = await fetch(`${getGatewayUrl()}/api/doc${path}`, {
    ...rest,
    headers,
  });

  if (!res.ok) {
    throw toDocApiError(res.status, await res.text());
  }

  if (res.status === 204) return undefined as T;
  return (await res.json()) as T;
}

// ── 健康探测 ──────────────────────────────────────────────────────────

/** doc 进程 /health（doc_proxy 透明转发）。200 = 在线；503 = 未就绪/离线。 */
export function checkHealth(): Promise<boolean> {
  return fetch(`${getGatewayUrl()}/api/doc/health`, {
    signal: AbortSignal.timeout(3000),
  })
    .then((res) => res.ok)
    .catch(() => false);
}

// ── 文档库（根目录的直接子节点）──────────────────────────────────────

/** `GET /api/doc/libraries` — 当前用户可见的文档库列表 */
export function listLibraries(): Promise<DirMeta[]> {
  return request<{ libraries: DirMeta[] }>("/libraries").then((r) => r.libraries);
}

/**
 * `GET /api/doc/user-docs` — 当前调用者的用户文档区（`我的文档` / `Documents`）。
 *
 * 服务端按身份回答，并且**会**在缺失时补建调用者自己的目录（幂等）：普通
 * 用户第一次打开 doc 就是自己的 provisioning。三个字段都可能为 null（本地
 * 单用户模式、未登录），调用方按「没有用户文档区」处理，不要当错误。
 */
export function getUserDocs(): Promise<UserDocsView> {
  return request<UserDocsView>("/user-docs");
}

/**
 * `GET /api/doc/project-docs` — 当前调用者的项目文档区（`Projects` / 项目目录）。
 *
 * 与 `getUserDocs` 同构：服务端按身份 + ACL 回答。admin 拿到容器本体，普通
 * 成员拿到自己可见的项目目录（带真实路径）。目录由 PM 推送创建，这里只读。
 */
export function getProjectDocs(): Promise<ProjectDocsView> {
  return request<ProjectDocsView>("/project-docs");
}

/**
 * `GET /api/doc/workflow-docs` — 当前调用者的工作流文档区（`Workflows` / 工作流目录）。
 *
 * 与 `getProjectDocs` 同构：admin 拿到容器本体，普通成员拿到自己可见的工作流
 * 目录（带真实路径）。目录由 PM 推送创建，这里只读。
 */
export function getWorkflowDocs(): Promise<WorkflowDocsView> {
  return request<WorkflowDocsView>("/workflow-docs");
}

/**
 * `POST /api/doc/user-docs/homes` — admin 按花名册批量补建个人目录（幂等）。
 *
 * 目录归服务端所有，名单归 user 服务所有；doc 不维护花名册，所以由**持有
 * 名单的一方**（Desktop 的账号列表）在 admin 打开 doc 根目录时补齐，用户
 * 无需逐个登录过。
 */
export function ensureUserDocHomes(userIds: string[]): Promise<UserHomeEntry[]> {
  return request<{ homes: UserHomeEntry[] }>("/user-docs/homes", {
    method: "POST",
    body: JSON.stringify({ user_ids: userIds }),
  }).then((r) => r.homes);
}

/** `POST /api/doc/libraries` — 新建文档库（图标/描述/成员/群主一次收齐） */
export function createLibrary(input: CreateLibraryInput): Promise<DirMeta> {
  return request<DirMeta>("/libraries", {
    method: "POST",
    body: JSON.stringify(input),
  });
}

/** `PATCH /api/doc/libraries/:dir_id` — 改文档库元数据（缺省字段不动，null 清空） */
export function updateLibrary(
  dirId: string,
  input: UpdateLibraryInput,
): Promise<DirMeta> {
  return request<DirMeta>(`/libraries/${encodeURIComponent(dirId)}`, {
    method: "PATCH",
    body: JSON.stringify(input),
  });
}

/** 文档库自定义图标资产条目（上传返回、`icon-assets` 列表项）。 */
export interface DocIconAsset {
  relative_path: string;
}

/**
 * 上传文档库图标（multipart，字段 `file`）→ 服务端存 `icon-NN.{ext}` 并返回
 * 相对路径。**不**自动选中——调用方拿到 `relative_path` 后 PATCH `icon`。
 */
export function uploadLibraryIcon(dirId: string, file: File) {
  const form = new FormData();
  form.append("file", file);
  return request<DocIconAsset>(`/libraries/${encodeURIComponent(dirId)}/icon`, {
    method: "POST",
    body: form,
  });
}

/** 列出某文档库已上传的自定义图标（供选择器 Custom tab 网格）。 */
export function fetchLibraryIconAssets(dirId: string): Promise<DocIconAsset[]> {
  return request<{ assets: DocIconAsset[] }>(
    `/libraries/${encodeURIComponent(dirId)}/icon-assets`,
  ).then((r) => r.assets);
}

/** 构造文档库自定义图标字节 URL（需 bearer → `AuthedImage`）。 */
export function resolveLibraryIconUrl(dirId: string, relativePath: string): string {
  const q = new URLSearchParams({ path: relativePath });
  return `${getGatewayUrl()}/api/doc/libraries/${encodeURIComponent(dirId)}/icon-file?${q}`;
}

// ── 目录树 ────────────────────────────────────────────────────────────

/** `GET /api/tree?dir_id=` — 取某目录直接子项（dir_id 缺省 = root） */
/**
 * `GET /api/tree?dir_id=` — 直接子项（非递归）。
 *
 * `page` 只对**收藏夹**（`kind === "user_favorites"`）有意义：那一层是服务端
 * 按收藏索引解析出来的虚拟条目，必须分页；应答里带 `total`（页数用它算）。
 * 其余目录忽略这两个参数，整层返回。
 */
export function getTree(
  dirId?: string,
  page?: { offset: number; limit: number },
): Promise<DocTreeNode> {
  const params = new URLSearchParams();
  if (dirId) params.set("dir_id", dirId);
  if (page) {
    params.set("offset", String(page.offset));
    params.set("limit", String(page.limit));
  }
  const q = params.toString();
  return request<DocTreeNode>(`/tree${q ? `?${q}` : ""}`);
}

/**
 * `PUT` / `DELETE /api/docs/:doc_id/favorite` — 收藏 / 取消收藏（两向幂等）。
 *
 * 收藏是**链接不是副本**：不复制字节，不改文档本身；文档被移动时链接跟着
 * 走，被删除时下一次列举自动掉出收藏夹。
 */
export function setFavorite(docId: string, favorite: boolean): Promise<void> {
  return request<void>(`/docs/${encodeURIComponent(docId)}/favorite`, {
    method: favorite ? "PUT" : "DELETE",
  });
}

/** `POST /api/dirs` — 新建子目录 */
export function createDir(input: CreateDirInput): Promise<DirMeta> {
  return request<DirMeta>("/dirs", {
    method: "POST",
    body: JSON.stringify(input),
  });
}

/** `GET /api/dirs/:dir_id` — 目录元数据 */
export function getDir(dirId: string): Promise<DirMeta> {
  return request<DirMeta>(`/dirs/${encodeURIComponent(dirId)}`);
}

/** `PATCH /api/dirs/:dir_id/name` — 重命名目录 */
export function renameDir(dirId: string, input: RenameDirInput): Promise<DirMeta> {
  return request<DirMeta>(`/dirs/${encodeURIComponent(dirId)}/name`, {
    method: "PATCH",
    body: JSON.stringify(input),
  });
}

/** `POST /api/dirs/:dir_id/move` — 移动目录（连同整棵子树到新父目录） */
export function moveDir(dirId: string, targetParentDirId: string): Promise<DirMeta> {
  return request<DirMeta>(`/dirs/${encodeURIComponent(dirId)}/move`, {
    method: "POST",
    body: JSON.stringify({ target_parent_dir_id: targetParentDirId }),
  });
}

/**
 * `POST /api/dirs/:dir_id/copy` — 深拷贝目录到目标目录。
 *
 * `suffix` 是重名时追加的词（`"纪要 副本"`）：名字是用户要读的数据，所以
 * 由界面给，服务端只负责在撞名时数尾巴（`2`、`3`…）。
 */
export function copyDir(dirId: string, targetDirId: string, suffix: string): Promise<DirMeta> {
  return request<DirMeta>(`/dirs/${encodeURIComponent(dirId)}/copy`, {
    method: "POST",
    body: JSON.stringify({ target_dir_id: targetDirId, suffix }),
  });
}

/** `DELETE /api/dirs/:dir_id` — 删除目录（级联入回收站） */
export function deleteDir(dirId: string): Promise<void> {
  return request<void>(`/dirs/${encodeURIComponent(dirId)}`, { method: "DELETE" });
}

// ── 文档 CRUD ─────────────────────────────────────────────────────────

/** `POST /api/docs` — 新建文档（201） */
export function createDoc(input: CreateDocInput): Promise<DocMeta> {
  return request<DocMeta>("/docs", {
    method: "POST",
    body: JSON.stringify({ ...input, content: input.content ?? "" }),
  });
}

/** `GET /api/docs/:doc_id` — 读全文 */
export function getDoc(docId: string): Promise<DocRead> {
  return request<DocRead>(`/docs/${encodeURIComponent(docId)}`);
}

/**
 * `POST /refs/resolve` — 库内地址（`doc-…` 或 `研发/纪要.pdf`）→ 条目。
 *
 * 与 `/refs/validate` 的区别是**没有 Markdown 闸门**：链接可以指向库里任何条目
 * （pdf / docx / xlsx / pptx / 图片），校验只回答「PM 的交付物引用是否落地」。
 * 两条路由共用服务端的同一个 `resolve_entry`，所以地址语法不会漂移。
 *
 * 结果与输入一一对应、顺序不变 —— 调用方按位置对齐自己的输入。
 */
export function resolveDocEntries(refs: string[]): Promise<DocResolveResult[]> {
  return request<{ results: DocResolveResult[]; all_found: boolean }>("/refs/resolve", {
    method: "POST",
    body: JSON.stringify({ refs }),
  }).then((r) => r.results);
}

/**
 * 代表「这一份字节来自文档库」的来源标记。
 *
 * 字节缓存与 viewer 统一按工作区坐标 `(agentId, workspaceId, relPath)` 取字节
 * （同一批 viewer、同一份 blob LRU，见 `lib/docFileBlob.ts`），而文档条目没有
 * 工作区 —— 这个哨兵就是那个「没有工作区」的坐标值，和 `__agent_home__` 代表
 * 「没有 workspace 的 home」同构。它住在 doc 的地址层（这里），因为谁要知道
 * 「这份字节该走哪个路由」，答案就必须和路由常量在同一个模块里。
 */
export const DOC_FILE_AGENT_ID = "__doc__";

/**
 * 文档库条目的**字节**地址（`GET /api/doc/docs/{id}/file`）。
 *
 * 这是 `/api/doc` 字面量在桌面上的唯一构造处之一（R1）。它之所以必须住在这里
 * 而不是在字节缓存里：字节缓存（`lib/workspaceFileBlob.ts`）服务的是**工作区
 * 文件**，文档库只是它的一个外部来源；让缓存自己拼 doc 路由，等于把 doc 域的
 * URL 知识散到中间件之外，改路由时就得靠 grep 找齐。
 *
 * 它返回的是**可以 fetch 的字符串**（`fetch` 拦截器会补 bearer），不是可以塞进
 * `<img src>` / `<iframe src>` 的地址 —— 标签带不了 `Authorization` 头，那是
 * 「白屏 401」那个 bug 的形状。渲染面拿 blob（或 `blob:` URL），不拿这个字符串。
 */
export function getDocFileUrl(docId: string): string {
  // 与 `workspaceFileBlob` 的构造器同一条去尾斜杠规则：`getGatewayUrl()` 的
  // 返回值在测试 / 反向代理配置里可能带尾斜杠，拼出 `//api/doc` 会被
  // Axum 的路由当成不同的路径。
  const base = getGatewayUrl().replace(/\/+$/g, "");
  return `${base}/api/doc/docs/${encodeURIComponent(docId)}/file`;
}

/** `PUT /api/docs/:doc_id` — 直接更新（人类路径，带 base_version 乐观并发） */
export function updateDoc(docId: string, input: UpdateDocInput): Promise<DocMeta> {
  return request<DocMeta>(`/docs/${encodeURIComponent(docId)}`, {
    method: "PUT",
    body: JSON.stringify(input),
  });
}

/** `PATCH /api/docs/:doc_id/title` — 重命名（含版本，改名会动磁盘文件名） */
export function renameDoc(docId: string, baseVersion: number, newTitle: string): Promise<DocMeta> {
  return request<DocMeta>(`/docs/${encodeURIComponent(docId)}/title`, {
    method: "PATCH",
    body: JSON.stringify({ base_version: baseVersion, new_title: newTitle }),
  });
}

/** `POST /api/docs/:doc_id/move` — 移动文档到目标目录 */
export function moveDoc(docId: string, input: MoveDocInput): Promise<DocMeta> {
  return request<DocMeta>(`/docs/${encodeURIComponent(docId)}/move`, {
    method: "POST",
    body: JSON.stringify(input),
  });
}

/** `POST /api/docs/:doc_id/copy` — 复制文档 / 文件条目到目标目录 */
export function copyDoc(docId: string, targetDirId: string, suffix: string): Promise<DocMeta> {
  return request<DocMeta>(`/docs/${encodeURIComponent(docId)}/copy`, {
    method: "POST",
    body: JSON.stringify({ target_dir_id: targetDirId, suffix }),
  });
}

/** `DELETE /api/docs/:doc_id` — 删除（入回收站，204） */
export function deleteDoc(docId: string): Promise<void> {
  return request<void>(`/docs/${encodeURIComponent(docId)}`, { method: "DELETE" });
}

/**
 * `POST /api/docs/import?dir_id=` — 上传一个文件到指定目录（multipart）。
 *
 * 文本类（md / markdown / txt）服务端落成普通 Markdown 文档；其余格式
 * （pdf / docx / xlsx / pptx / 图片…）落成只读文件条目，字节由
 * `GET /api/doc/docs/{id}/file` 提供——预览走工作区同一套预览组件。
 *
 * 走 XHR 而不是 `fetch()`：`fetch` 没有上传进度（只有下载），而一个 64 MB 的
 * 文件在慢链路上要几十秒，界面不能只有一个转圈。代价是绕过 `authFetch` 那个
 * `window.fetch` 拦截器，所以 token 得自己取、401 自己重试一次。
 *
 * `onProgress(sent)` 是浏览器已写进 socket 的字节数，不是服务端已收下的字节数
 * （multipart 没有服务端回执；两者在本地网络里差一个 RTT 的余量）。
 */
export async function importDoc(
  dirId: string,
  file: File,
  opts?: { onProgress?: (sent: number) => void; signal?: AbortSignal },
): Promise<DocMeta> {
  const form = new FormData();
  // 第三个参数显式给文件名：从工作区读回来的 Blob 常常没有 name。
  form.append("file", file, file.name);
  const url = `${getGatewayUrl()}/api/doc/docs/import?dir_id=${encodeURIComponent(dirId)}`;

  const send = (token: string | null) =>
    new Promise<{ status: number; body: string }>((resolve, reject) => {
      const xhr = new XMLHttpRequest();
      xhr.open("POST", url);
      xhr.setRequestHeader("X-Actor", HUMAN_ACTOR);
      if (token) xhr.setRequestHeader("Authorization", `Bearer ${token}`);
      xhr.upload.onprogress = (e) => {
        if (e.lengthComputable) opts?.onProgress?.(e.loaded);
      };
      xhr.onload = () => resolve({ status: xhr.status, body: xhr.responseText });
      xhr.onerror = () =>
        reject(new DocApiError(0, "network_error", "network error during upload"));
      xhr.onabort = () => reject(new DOMException("Aborted", "AbortError"));
      const onAbort = () => xhr.abort();
      if (opts?.signal?.aborted) return reject(new DOMException("Aborted", "AbortError"));
      opts?.signal?.addEventListener("abort", onAbort, { once: true });
      xhr.onloadend = () => opts?.signal?.removeEventListener("abort", onAbort);
      xhr.send(form);
    });

  let token = await acquire();
  let res = await send(token);
  if (res.status === 401 && token) {
    // 长传过程中 token 可能到期：换一张再传一次（只此一次）。
    token = await reportRejected(token);
    res = await send(token);
  }
  if (res.status < 200 || res.status >= 300) {
    throw toDocApiError(res.status, res.body);
  }
  return JSON.parse(res.body) as DocMeta;
}

/**
 * `PUT /api/docs/:doc_id/file` — 用新字节覆盖一个导入文件条目。
 *
 * app 预览（wordcraft / deckcraft …）的保存回写给字节，不给 JSON：条目已经有
 * 名字和扩展名，没有要解析的东西，原始 body 就是文件本身。
 */
export function saveDocFile(docId: string, bytes: Uint8Array): Promise<DocMeta> {
  return request<DocMeta>(`/docs/${encodeURIComponent(docId)}/file`, {
    method: "PUT",
    headers: { "Content-Type": "application/octet-stream" },
    body: new Uint8Array(bytes),
  });
}

/**
 * 可导入文件的扩展名 —— 桌面上**唯一**一份列表。
 *
 * 服务端的同一张表是 `core/acowork-doc/src/types.rs::IMPORTABLE_EXTS`（那里还带
 * 每种格式的 MIME 与「是否按文本读」）。两份表由
 * `docImportExts.consistency.test.ts` 逐项比对：多一个 / 少一个都会红 —— 因为
 * 「服务端支持但用户选不到」和「用户选了但被拒收」是同一类静默错位，只能靠测试
 * 兜住。
 *
 * 这里只放**扩展名**：MIME 是服务端知识，桌面除了 accept 串里的三个通配类型，
 * 不再复述它。
 */
export const DOC_IMPORT_EXTS = [
  "pdf",
  "doc",
  "docx",
  "xls",
  "xlsx",
  "ppt",
  "pptx",
  "csv",
  "md",
  "markdown",
  "txt",
  "png",
  "jpg",
  "jpeg",
  "gif",
  "webp",
  "svg",
  "bmp",
  "figcraft",
  "vectorcraft",
  "drawcraft",
  "vctemplate",
] as const;

/**
 * 上传对话框 / `<input type=file>` 的 accept 串，由 {@link DOC_IMPORT_EXTS} 派生。
 *
 * 后面那几个 MIME 通配是给人用的便利（`image/*` 让系统选择器按类型过滤），服务端
 * 仍按扩展名判定，所以它们不会放宽任何东西。
 */
export const DOC_IMPORT_ACCEPT = [
  ...DOC_IMPORT_EXTS.map((ext) => `.${ext}`),
  "application/pdf",
  "image/*",
  "text/*",
  "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
  "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
  "application/vnd.openxmlformats-officedocument.presentationml.presentation",
].join(",");

// ── 更新请求（审核队列）──────────────────────────────────────────────

/** `GET /api/requests?status=` — 请求列表（缺省全部；审核队列用 pending） */
export function listRequests(status?: string): Promise<UpdateRequest[]> {
  const q = status ? `?status=${encodeURIComponent(status)}` : "";
  return docListAll<UpdateRequest>(`/requests${q}`);
}

/** `GET /api/requests/:request_id` */
export function getRequest(requestId: string): Promise<UpdateRequest> {
  return request<UpdateRequest>(`/requests/${encodeURIComponent(requestId)}`);
}

/** `POST /api/requests/:request_id/approve` — 审核通过（合并入库） */
export function approveRequest(requestId: string, input: ReviewInput): Promise<ApproveResult> {
  return request<ApproveResult>(`/requests/${encodeURIComponent(requestId)}/approve`, {
    method: "POST",
    body: JSON.stringify(input),
  });
}

/** `POST /api/requests/:request_id/reject` — 审核拒绝 */
export function rejectRequest(requestId: string, input: ReviewInput): Promise<UpdateRequest> {
  return request<UpdateRequest>(`/requests/${encodeURIComponent(requestId)}/reject`, {
    method: "POST",
    body: JSON.stringify(input),
  });
}

/** `GET /api/docs/:doc_id/requests` — 某文档的请求历史 */
export function listDocRequests(docId: string): Promise<UpdateRequest[]> {
  return docListAll<UpdateRequest>(`/docs/${encodeURIComponent(docId)}/requests`);
}

// ── 回收站 / 检索 ────────────────────────────────────────────────────

/** `GET /api/trash` */
export function listTrash(): Promise<TrashEntry[]> {
  return docListAll<TrashEntry>("/trash");
}

/** `POST /api/trash/:trash_id/restore` — 恢复（重新生成 doc_id） */
export function restoreTrash(trashId: string): Promise<DocMeta> {
  return request<DocMeta>(`/trash/${encodeURIComponent(trashId)}/restore`, { method: "POST" });
}

/** `DELETE /api/trash/:trash_id` — 永久删除 */
export function purgeTrash(trashId: string): Promise<void> {
  return request<void>(`/trash/${encodeURIComponent(trashId)}`, { method: "DELETE" });
}

/** `GET /api/search?keyword=&limit=&library_id=&mode=&case_sensitive=&whole_word=` */
export function searchDocs(
  keyword: string,
  limitOrOpts: number | import("./doc-types").DocSearchOptions = 20,
  signal?: AbortSignal,
): Promise<SearchHit[]> {
  const opts: import("./doc-types").DocSearchOptions =
    typeof limitOrOpts === "number"
      ? { limit: limitOrOpts, signal }
      : limitOrOpts;
  const params = new URLSearchParams();
  params.set("keyword", keyword);
  params.set("limit", String(opts.limit ?? 20));
  if (opts.libraryId) params.set("library_id", opts.libraryId);
  if (opts.mode) params.set("mode", opts.mode === "title" ? "title" : opts.mode);
  if (opts.caseSensitive) params.set("case_sensitive", "true");
  if (opts.wholeWord) params.set("whole_word", "true");
  return request<DocListPage<SearchHit>>(`/search?${params.toString()}`, {
    signal: opts.signal ?? signal,
  }).then((page) => page.items);
}

/** `GET /api/doc/vector-index/status?library_id=` */
export function fetchVectorIndexStatus(
  libraryId?: string | null,
  signal?: AbortSignal,
): Promise<import("./doc-types").VectorIndexStatus> {
  const params = new URLSearchParams();
  if (libraryId) params.set("library_id", libraryId);
  const q = params.toString();
  return request<import("./doc-types").VectorIndexStatus>(
    `/vector-index/status${q ? `?${q}` : ""}`,
    { signal },
  );
}

/** `POST /api/doc/vector-index/catch-up` — enqueue a background catch-up pass. */
export function triggerVectorIndexCatchUp(
  libraryId?: string | null,
): Promise<{ queued: boolean; library_id?: string | null }> {
  return request(`/vector-index/catch-up`, {
    method: "POST",
    body: JSON.stringify({ library_id: libraryId ?? null }),
  });
}

// ── 权限（ACL，设计 §9）───────────────────────────────────────────

/** 权限端点的节点类型段（`/permissions/{kind}/{id}`） */
export type PermissionKind = "doc" | "dir";

/** `GET /api/permissions/:kind/:id` — 显式/生效 ACL + 是否可管理 */
export function getPermissions(kind: PermissionKind, id: string): Promise<PermissionsView> {
  return request<PermissionsView>(`/permissions/${kind}/${encodeURIComponent(id)}`);
}

/**
 * `PUT /api/permissions/:kind/:id` — 整体替换显式 ACL（204）。
 *
 * `acl = null` 清除（恢复继承）；`acl = []` 私有（仅创建者/admin）。
 * 服务端门：仅节点创建者或 admin 可调用（其他用户 403 required=manage）。
 */
export function setPermissions(
  kind: PermissionKind,
  id: string,
  acl: Ace[] | null,
): Promise<void> {
  return request<void>(`/permissions/${kind}/${encodeURIComponent(id)}`, {
    method: "PUT",
    body: JSON.stringify({ acl }),
  });
}
