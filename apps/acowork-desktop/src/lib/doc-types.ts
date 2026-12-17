/**
 * Doc REST wire types — 对齐 acowork-doc 服务端
 * (`core/acowork-doc/src/types.rs` + `api/dto.rs`)。
 *
 * 字段名 / 形状与服务端 serde 序列化输出一一对应；时间戳为 RFC 3339 字符串。
 * 人类操作经 Gateway 反代 `/api/doc/*`（doc_proxy 注入可信 `X-Actor: human`）。
 */

/** 根目录固定 id（服务端 `types::ROOT_DIR_ID`） */
export const DOC_ROOT_DIR_ID = "root";

// ── 目录 / 文档元数据 ────────────────────────────────────────────────

/**
 * Add-to-doc 来源（Agent 快照导入时记录，展示「来源标记」）。
 *
 * ADR-073: `instance_id` 是 **runtime instance identity**（UUID），由
 * `X-MCP-Actor` header（Gateway catalog 注入 `{instance_id}` 模板）
 * 透传而来。它是运行时的唯一标识 — 不是包 id（reverse-DNS），同一个包
 * 可以装多个实例。UI 通过 agentStore（按 instance_id 索引）解析为人类
 * 可读的 display name，而不是直接显示原始 UUID。
 */
export interface DocImportSource {
  instance_id: string;
  workspace_path: string;
}

export interface DocMeta {
  doc_id: string;
  name: string;
  version: number;
  import?: DocImportSource | null;
  /** RFC 3339 */
  created_at: string;
  /** RFC 3339 */
  updated_at: string;
  deleted: boolean;
  /** 创建者用户 id（权限 manage 门，设计 §9） */
  creator?: string | null;
  /** 显式 ACL；缺省 = 继承父目录链（设计 §9） */
  acl?: Ace[] | null;
  /**
   * 导入文件的原始扩展名（小写、不带点）。缺省 = 普通 Markdown 文档。
   * 有值时表示这条目是**只读文件**（pdf/docx/图片…）：没有正文可编辑，
   * 字节走 `GET /api/doc/docs/{doc_id}/file`，预览复用工作区文档预览组件。
   */
  ext?: string | null;
  /**
   * 磁盘字节数 —— 服务端列举/读取时从文件元数据投影出来的，`library.json`
   * 里不存（见 acowork-doc `types::DocMeta::file_size_bytes`）。缺省 =
   * 拿不到（文件被外部删掉、索引与磁盘不一致），UI 渲染「未知」。
   */
  file_size_bytes?: number | null;
  /**
   * 当前调用者是否收藏了它 —— per-caller 读取投影（`library.json` 里不存，
   * 只在为 true 时出现在线上）。列表行 / 路径栏靠它画红心。
   */
  favorited?: boolean;
  /**
   * 人读路径（`研发/纪要.md`）—— 同样是读取时投影，只有**收藏夹**列举会填：
   * 那里的条目来自不同目录，前端没有树上下文可以自己推导。普通列举恒为
   * undefined。
   */
  path?: string | null;
}


export interface DirMeta {
  dir_id: string;
  name: string;
  /** RFC 3339 */
  updated_at: string;
  deleted: boolean;
  /** 创建者用户 id（权限 manage 门，设计 §9） */
  creator?: string | null;
  /** 显式 ACL；缺省 = 继承父目录链（设计 §9） */
  acl?: Ace[] | null;
  /**
   * 文档库图标引用：`BUILTIN_ICONS` 的 key（如 `icon-07`）；缺省 = 默认图标。
   * 只有顶层节点（文档库）携带；库内目录恒为 undefined。
   */
  icon?: string | null;
  /** 文档库描述；同样只有顶层节点携带。 */
  description?: string | null;
  /**
   * 平台角色（服务端 `types::LibraryKind`，wire 为 snake_case）：
   * - `standard`（缺省）= 用户自建文档库/目录，可改名、可移动、可删除。
   * - `user_docs` = 平台 `Documents` 容器（仅 admin 可见；显示标签走 i18n）。
   * - `user_home` = 某账号的个人目录（根层合成「我的文档」的真实节点）。
   * - `project_docs` = 平台 `Projects` 货架（登录用户可 View；Edit 仍仅 admin）。
   * - `project_dir` = 某个项目的目录（`Projects/<project_id>`），ACL 是项目
   *   组成员，目录名恒为 project_id。
   * - `workflow_docs` = 平台 `Workflows` 货架（登录用户可 View；Edit 仍仅 admin）。
   * - `workflow_dir` = 某个工作流的目录（`Workflows/<workflow_id>`），ACL 是
   *   工作流成员，目录名恒为 workflow_id。
   *
   * 这些平台节点由服务端 provisioning 维护，前端不得对其发起改名/移动/
   * 复制/删除（服务端 403）。身份识别只认这个字段，不认显示名；路径段是
   * ASCII 常量，显示标签由 kind → i18n 映射，不写回 `display_name`。
   */
  kind?:
    | "standard"
    | "user_docs"
    | "user_home"
    | "project_docs"
    | "project_dir"
    | "workflow_docs"
    | "workflow_dir"
    | "user_favorites"
    | null;
  /**
   * **合成条目的真实人读路径**（`Projects/p-1a2b3c` / `Workflows/w-…`）——
   * 只有根层合成的项目/工作流目录会带它：显示名被换成了标题，复制路径/
   * 绑文件必须用真实路径。服务端 `DirMeta` 没有这个字段（路径由树的
   * `path` 给出），普通库恒为 undefined，此时路径就是库名。
   */
  path?: string | null;
  /**
   * 显示标签（与 `name` 不同时才存在）—— 项目/工作流目录用：目录名恒为
   * id（路径要可推导、已落地的 `doc_refs` 不能失效），而人要看的是标题。
   * 渲染时优先用它。**不要**把 i18n 结果写进这里。
   */
  display_name?: string | null;
  /**
   * 「我的文档」别名标记：只有前端 `myDocsRootEntry` 在根层合成的副本为 true。
   * 同一个 `dir_id` 在 `Documents` 容器里还有一份**真实**的个人目录（admin
   * 视图里两者同时存在），两边 `kind` 都是 `user_home` —— 只有这一位能把
   * 「我的文档」和「某个账号的个人目录」分开。服务端恒不返回该字段。
   */
  mine?: boolean;
}

/**
 * 文档库 = 根目录的直接子节点。服务端仍是 `DirMeta`（同一份存储、同一棵
 * 树）；前端用这个别名把「顶层节点」与「库内目录」在类型上分开，避免把
 * 目录当成库来渲染图标 / 描述 / owner。
 */
export type LibraryMeta = DirMeta;

/**
 * `GET /api/doc/user-docs` 的结果 —— 当前调用者的用户文档区。
 *
 * 三个字段都可为空，且「空」是正常答案而不是错误：
 * - 本地单用户模式（无账号）→ 全空，前端维持旧根目录形态；
 * - 普通用户 → `library` 为空（容器仅 admin 可见），`home` 是自己的目录；
 * - admin → 两者都有。
 *
 * `home_path` 是真实人读路径（`Documents/u-alice`）：UI 把它渲染成
 * 「我的文档」，但「复制路径」与绑定文件时用它，不用 UI 文案。
 */
export interface UserDocsView {
  library: DirMeta | null;
  home: DirMeta | null;
  home_path: string | null;
}

/**
 * `GET /api/doc/project-docs` 的结果 —— 当前调用者的项目文档区。
 *
 * - `library` 对所有登录用户开放 View（Edit 仍 admin-only）；
 * - `projects` 是调用者**有权 view** 的项目目录，每条带真实 `path`。
 *   拿不到 `library` 时前端才把这些条目合成到根上（兜底）。
 *
 * 目录由 PM 在项目创建 / 成员变更时推送创建，前端不负责建目录。
 */
export interface ProjectDocsView {
  library: DirMeta | null;
  projects: ProjectDocEntry[];
}

/** 一个项目目录。`path` 是真实人读路径（`Projects/p-1a2b3c`）。 */
export interface ProjectDocEntry {
  project_id: string;
  dir: DirMeta;
  path: string;
}

/**
 * `GET /api/doc/workflow-docs` 的结果 —— 当前调用者的工作流文档区。
 *
 * 与 `ProjectDocsView` 同构：登录用户拿得到 `Workflows` 货架；`workflows`
 * 仍按 roster 过滤。目录由 PM 在工作流创建 / 成员变更时推送。
 */
export interface WorkflowDocsView {
  library: DirMeta | null;
  workflows: WorkflowDocEntry[];
}

/** 一个工作流目录。`path` 是真实人读路径（`Workflows/w-d3e1a502`）。 */
export interface WorkflowDocEntry {
  workflow_id: string;
  dir: DirMeta;
  path: string;
}

/** `POST /api/doc/user-docs/homes` 的单条结果（admin 批量建目录）。 */
export interface UserHomeEntry {
  user_id: string;
  dir: DirMeta;
  /** 本次调用是否真的创建了它（false = 已存在，幂等）。 */
  created: boolean;
}

/** `POST /api/doc/libraries` 请求体。 */
export interface CreateLibraryInput {
  name: string;
  icon?: string | null;
  description?: string | null;
  /** 成员用户 id；服务端落成 `edit` ACL。 */
  members?: string[];
  /** 群主用户 id；省略 = 创建者。 */
  owner?: string | null;
}

/**
 * `PATCH /api/doc/libraries/{id}` 请求体。
 *
 * 三态语义：字段缺省 = 不修改；显式 `null` = 清空；有值 = 覆盖。
 */
export interface UpdateLibraryInput {
  name?: string;
  icon?: string | null;
  description?: string | null;
  owner?: string;
}

// ── 权限（ACL，设计 §9）──────────────────────────────────────────────

/** 权限级别：`edit` 隐含 `view` */
export type AclRole = "view" | "edit";

/** 单条授权：principal 为身份 id —— 用户 id（`u-…`）或 agent 实例 UUID
 *  （ADR-073，也就是 MCP 面 `actor` 用的那个值）。服务端只当作不透明字符串，
 *  两种身份共用一个字段。 */
export interface Ace {
  principal: string;
  role: AclRole;
}

/** `GET /api/permissions/{kind}/{id}` 响应 */
export interface PermissionsView {
  /** 节点自身的显式 ACL；null = 继承 */
  explicit: Ace[] | null;
  /** 实际生效的 ACL（继承解析后）；null = 公开 */
  effective: Ace[] | null;
  /** 当前调用者是否有权修改该节点权限（创建者 / admin） */
  can_manage: boolean;
  creator: string | null;
}

/** 文档全文读取：meta + Markdown 原文 + 库内相对路径 */
export interface DocRead {
  meta: DocMeta;
  content: string;
  /** 相对库根路径，如 `项目A/PRD.md` */
  path: string;
  /** 当前调用者是否收藏了它（红心状态，per-caller 读取投影，不落盘） */
  favorited: boolean;
}

/**
 * `POST /refs/resolve` 的单条结果（链接 / 打开侧的地址解析）。
 *
 * 与 PM 的 `refs/validate` 故意不是一个形状：`found` 必须带上足以**打开**的
 * 东西（`doc_id` + 人读路径 + `ext`），而校验只需要回答「落没落地」。
 *
 * `status` 是判别字段：
 *   - `found`    —— 其余字段有效；`ext` **恒常存在**，`null` = Markdown 文档；
 *   - `not_found` / `invalid` —— 地址在库里没有 / 地址本身不合法；
 *   - `denied`   —— 条目存在但调用方无权查看。存在性不通过这个字段泄漏。
 */
export interface DocResolveResult {
  /** 提交时的原字符串（trim 后），用于与输入对齐 */
  ref: string;
  status: "found" | "not_found" | "denied" | "invalid";
  doc_id?: string;
  /** 人读库内路径，如 `研发/设计.pdf`；绝不含内部 `dir_id` */
  path?: string;
  name?: string;
  /** 导入文件的扩展名（小写、不带点）；`null` = Markdown 文档 */
  ext?: string | null;
  reason?: string;
}

/** `GET /api/tree?dir_id=` — 某目录的直接子项（非递归） */
export interface DocTreeNode {
  dir_id: string;
  name: string;
  path: string;
  files: DocMeta[];
  dirs: DirMeta[];
  /** 这个节点的平台角色（见 `DirMeta.kind`）；普通目录 = undefined */
  kind?: DirMeta["kind"];
  /**
   * 收藏夹分页专用：索引里**共存了多少条**（不是本页条数，也不是本页可见
   * 条数 —— 精确可见数要全量解析，正是分页要避免的）。其余节点不返回。
   */
  total?: number;
}

// ── 更新请求（PR 式审核流，设计 §5）──────────────────────────────────

export type RequestStatus = "pending" | "approved" | "rejected" | "expired";

export interface UpdateRequest {
  request_id: string;
  doc_id: string;
  /** 文档相对路径（提交时解析，供展示） */
  path: string;
  /** Agent 编辑所基于的版本（乐观并发基准） */
  base_version: number;
  content: string;
  /** 提交者标识（runtime instance UUID, ADR-073），如
   *  `inst-aaaa-bbbb-...`。UI 通过 agentStore 解析为 display name。 */
  submitted_by: string;
  /** Calling execution session at submit (`X-MCP-Session`); used to wake the bot on review. */
  source_session_id?: string | null;
  status: RequestStatus;
  /** RFC 3339 */
  created_at: string;
  reviewed_at?: string | null;
  reviewed_by?: string | null;
  review_note?: string | null;
}

/** `POST /requests/:id/approve` 响应：已审请求 + 合并后的文档版本 */
export interface ApproveResult {
  request: UpdateRequest;
  doc_version: number;
}

// ── 回收站 / 检索 ────────────────────────────────────────────────────

export interface TrashEntry {
  trash_id: string;
  /** 目录级删除时为 null */
  doc_id?: string | null;
  /** 删除时所在目录（restore 目标） */
  original_dir_id: string;
  /** 删除时标题（文件名去后缀） */
  original_name: string;
  /** RFC 3339 */
  deleted_at: string;
  file_size_bytes: number;
}

export interface SearchHit {
  doc_id: string;
  name: string;
  /** 相对库根路径 */
  path: string;
  snippet: string;
  score: number;
  /** 1-based line in the markdown body (content / vector hits). */
  line?: number;
  /** Verbatim matched line text. */
  match_text?: string;
  /** `title` | `content` | `vector` */
  match_kind?: string;
}

/** Doc library search facet — mirrors workspace explorer modes + vector. */
export type DocSearchMode = "title" | "content" | "vector";

export interface DocSearchOptions {
  limit?: number;
  libraryId?: string | null;
  mode?: DocSearchMode;
  caseSensitive?: boolean;
  wholeWord?: boolean;
  signal?: AbortSignal;
}

/** `GET /vector-index/status` — background embed catch-up progress. */
export interface VectorIndexStatus {
  state: "idle" | "running" | "error" | string;
  phase?: "catch_up" | "upsert" | string | null;
  library_id?: string | null;
  pass_done: number;
  pass_total: number;
  indexed_docs: number;
  indexed_chunks: number;
  markdown_docs: number;
  last_error?: string | null;
  /** Primary ONNX EP from embed `/health` (`CUDA` / `DirectML` / `CoreML` / `CPU`). */
  execution_provider?: string | null;
  /** Compile-time EP features linked into the embed binary (`cuda+directml`, …). */
  compiled_eps?: string | null;
  /** Embed sidecar: `ready` | `no_model` | `unreachable`. */
  embed_status?: string | null;
}

// ── 请求体（对齐 dto.rs 字段名）──────────────────────────────────────

export interface CreateDocInput {
  parent_dir_id: string;
  title: string;
  content?: string;
  /** 手工创建无来源；Agent add-to-doc 才带（服务端/MCP 填） */
}

export interface UpdateDocInput {
  base_version: number;
  /** 保存时同步改名（通常 null，标题不变） */
  title?: string | null;
  content: string;
}

export interface RenameDocInput {
  base_version: number;
  new_title: string;
}

export interface MoveDocInput {
  target_dir_id: string;
  overwrite?: boolean;
}

export interface CreateDirInput {
  parent_dir_id: string;
  name: string;
}

export interface RenameDirInput {
  new_name: string;
}

export interface ReviewInput {
  /** 展示名或 `human:xxx`（缺省服务端填 `human:desktop`） */
  reviewed_by?: string;
  /** 拒绝原因 / 通过说明 */
  note?: string;
}

/**
 * 条目在库内的**文件名**：`纪要.md` / `设计.pdf`。
 *
 * 与服务端 `DocMeta::file_name()`（core/acowork-doc/src/types.rs）同一条规则，
 * 也是 MCP 寻址的最后一段 —— `doc_read` 的 ref 认的就是这个名字，不是条目的
 * 展示名（`纪要`）。给 agent 复制路径时必须带扩展名，所以规则只留这一份。
 */
export function docFileName(doc: Pick<DocMeta, "name" | "ext">): string {
  return `${doc.name}.${doc.ext ?? "md"}`;
}

/**
 * 一个条目 / 目录在库内的完整地址（`研发/会议/纪要.md`、`研发`）。
 *
 * 这是 agent 能用的地址 —— MCP 的 `doc_read` / `doc_stat` / `doc_list` 按它
 * 解析（`resolve_entry`），**不是**桌面宿主上的绝对路径：agent 读不到宿主的
 * 文件系统，给它 `/Users/x/.../library/dir-1f3a/纪要.md` 只会失败。
 */
export function docPathOf(parentPath: string, fileNameOrDirName: string): string {
  return parentPath ? `${parentPath}/${fileNameOrDirName}` : fileNameOrDirName;
}
