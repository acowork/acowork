/**
 * PM REST API 客户端 — 对齐 acowork-pm 服务端（core/acowork-pm/src/api）。
 *
 * 路径前缀：`{gw}/api/pm/...`（Gateway 反代挂载，见 acowork-gateway/src/http/pm_api.rs）。
 * 错误格式：`{"error": {"code": "...", "message": "..."}}`（见 acowork-pm/src/error.rs）。
 * 人类操作需带 `X-Actor` 头（服务端 created_by / 审核者来源）。
 */

import { getGatewayUrl } from "./config";
import { PM_TASKS_REVIEWED } from "./pm-events";
import type {
  AddProjectMemberInput,
  AddWorkflowMemberInput,
  CreateNodeTemplateInput,
  CreateProjectInput,
  CreateTaskInput,
  CreateWorkflowInput,
  PmAttachmentMeta,
  PmContainerGroup,
  PmContainerStats,
  PmNodeTemplate,
  PmProject,
  PmProjectCounts,
  PmStatsWindow,
  PmTask,
  PmTaskStats,
  PmTaskActivity,
  PmTaskResponse,
  PmWorkflow,
  PmWorkflowCounts,
  PmWorkflowDefinition,
  PmWorkflowRun,
  PmWorkflowRunDetail,
  ReparentInput,
  ReviewInput,
  TaskStatus,
  UpdateNodeTemplateInput,
  UpdateProjectInput,
  UpdateTaskInput,
  UpdateWorkflowInput,
} from "./pm-types";

/** 当前人类操作者标识（服务端约定：human 或 agent:xxx） */
const HUMAN_ACTOR = "human";

export class PmApiError extends Error {
  readonly code: string;
  readonly status: number;

  constructor(status: number, code: string, message: string) {
    super(message);
    this.name = "PmApiError";
    this.code = code;
    this.status = status;
  }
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
  if (rest.body && !(rest.body instanceof FormData)) {
    headers["Content-Type"] = "application/json";
  }

  const res = await fetch(`${getGatewayUrl()}/api/pm${path}`, {
    ...rest,
    headers,
  });

  if (!res.ok) {
    let code = "http_error";
    let message = `HTTP ${res.status}`;
    try {
      const body = (await res.json()) as {
        error?: { code?: string; message?: string };
      };
      code = body.error?.code ?? code;
      message = body.error?.message ?? message;
    } catch {
      // 非 JSON 响应体，保留默认
    }
    throw new PmApiError(res.status, code, message);
  }

  if (res.status === 204) return undefined as T;
  return (await res.json()) as T;
}

// ── Projects ──────────────────────────────────────────────────────────

/**
 * 规范化项目响应：旧服务端可能缺 `members` 字段（契约演进前），
 * 统一补 `[]`，避免 UI 运行时 undefined 崩溃。
 */
function normalizeProject(p: PmProject): PmProject {
  return { ...p, members: p.members ?? [] };
}

export function listProjects() {
  return request<PmProject[]>("/projects").then((list) => list.map(normalizeProject));
}

/**
 * Per-project task tallies (`total` / `submitted`) in one index-only call.
 *
 * The badge counts used to be derived client-side from
 * `listProjectTasks(pid)` per project — a full 503 KB task payload for the
 * largest project, just to read `.length` and one `filter`. Server answers
 * this from the in-memory index, so it costs no disk reads.
 */
export function listProjectCounts() {
  return request<PmProjectCounts[]>("/projects/counts");
}

export function createProject(input: CreateProjectInput) {
  return request<PmProject>("/projects", {
    method: "POST",
    body: JSON.stringify(input),
  }).then(normalizeProject);
}

export function getProject(pid: string) {
  return request<PmProject>(`/projects/${encodeURIComponent(pid)}`).then(normalizeProject);
}

export function updateProject(pid: string, input: UpdateProjectInput) {
  return request<PmProject>(`/projects/${encodeURIComponent(pid)}`, {
    method: "PATCH",
    body: JSON.stringify(input),
  }).then(normalizeProject);
}

export function deleteProject(pid: string) {
  return request<void>(`/projects/${encodeURIComponent(pid)}`, {
    method: "DELETE",
  });
}

// ── Project Members ───────────────────────────────────────────────────

/** 添加项目成员（Agent 实例或人类账号，input.kind）。重复添加 → 409 member_already_exists */
export function addProjectMember(pid: string, input: AddProjectMemberInput) {
  return request<PmProject>(`/projects/${encodeURIComponent(pid)}/members`, {
    method: "POST",
    body: JSON.stringify(input),
  }).then(normalizeProject);
}

/** 移除项目成员。成员名下仍有未完成任务 → 409 member_has_open_tasks */
export function removeProjectMember(pid: string, instanceId: string) {
  return request<PmProject>(
    `/projects/${encodeURIComponent(pid)}/members/${encodeURIComponent(instanceId)}`,
    { method: "DELETE" },
  ).then(normalizeProject);
}

/**
 * 转让群主。`newOwner` 必须是当前成员里的人类账号（服务端 store 层校验）。
 * 只有当前群主或 admin 能发起（服务端读可信 `X-Actor` / `x-actor-admin`）：
 * 不符 → 403。成功后原群主降级为普通成员，群聊参与者随之收敛。
 */
export function transferProjectOwner(pid: string, newOwner: string) {
  return request<PmProject>(
    `/projects/${encodeURIComponent(pid)}/transfer-owner`,
    { method: "POST", body: JSON.stringify({ new_owner: newOwner }) },
  ).then(normalizeProject);
}

// ── Tasks ─────────────────────────────────────────────────────────────

/** 项目任务列表 — 返回 TaskResponse[]（含 parent_id/depth/is_blocked 派生字段） */
export function listProjectTasks(pid: string) {
  return request<PmTaskResponse[]>(`/projects/${encodeURIComponent(pid)}/tasks`);
}

/**
 * 跨项目、按负责人取任务（`GET /tasks?assignee=`）。
 *
 * 单聊右侧的任务面板用：一个 bot 接的活散落在多个项目里，不属于任何单个
 * 项目看板，服务端按 assignee 索引字段过滤（不逐个读盘）。
 */
export function listAssignedTasks(assignee: string) {
  return request<PmTaskResponse[]>(`/tasks?assignee=${encodeURIComponent(assignee)}`);
}

/**
 * `GET /stats`：服务端聚合，一次 `GROUP BY` 给出窗口内的完成情况。
 *
 * 为什么不再在前端数：`/tasks?assignee=` 返回的是任务实体数组（大项目几百
 * KB），而"本周完成了几个"只要一个数字。时区跟着本机走 —— 服务端存 UTC，
 * 用户的"本周"是本地自然周。
 */
export function taskStats(input: {
  scope: "assignee" | "project" | "workflow";
  scopeId: string;
  window: PmStatsWindow;
}) {
  const params = new URLSearchParams({
    scope: input.scope,
    scope_id: input.scopeId,
    window: input.window,
    tz_offset_minutes: String(-new Date().getTimezoneOffset()),
  });
  return request<PmTaskStats>(`/stats?${params.toString()}`);
}

/**
 * 每个容器的窗口内统计：一次请求拿到 Projects 或 Workflows 段的全部数字。
 *
 * 不走 `taskStats` 循环调用（那会变成 N 次往返）；服务端一条 `GROUP BY` 就够。
 * 时区同样由调用方给：哪一周是"本周"取决于用户在哪，服务端不猜。
 */
export function containerStats(input: { group: PmContainerGroup; window: PmStatsWindow }) {
  const params = new URLSearchParams({
    scope: input.group,
    window: input.window,
    tz_offset_minutes: String(-new Date().getTimezoneOffset()),
  });
  return request<PmContainerStats>(`/stats/containers?${params.toString()}`);
}

/**
 * 待人类验收的任务（跨容器）：`GET /tasks?status=submitted&review_status=pending`。
 *
 * 两个条件都是服务端的索引字段（不逐个读盘），并且**只给一个也算收窄** ——
 * 跨项目取全量任务会被服务端拒绝（`CROSS_PROJECT_NEEDS_NARROWING`），那是
 * 一次几十 MB 的上下文炸弹。
 *
 * 「该谁批」不在这里答：服务端在响应里带上派生的 `reviewer`（生效审批人 =
 * `reviewer_id ?? 容器 owner`），前端按它过滤即可，不自己再算一遍。
 */
export function listPendingReviews() {
  return request<PmTaskResponse[]>(
    "/tasks?status=submitted&review_status=pending",
  );
}

/**
 * 跨容器按状态取任务：`GET /tasks?status=`。
 *
 * 工作台的「此刻在跑」两支（项目 / 工作流）就是这一份数据按容器分组 ——
 * 一次请求、两个截面，不为了"看起来像两个来源"发两次。`status` 本身是
 * 服务端 `TaskFilter::is_narrowed()` 认可的条件，所以跨容器不违规。
 */
export function listTasksByStatus(status: TaskStatus) {
  return request<PmTaskResponse[]>(
    `/tasks?status=${encodeURIComponent(status)}`,
  );
}

export function createTask(pid: string, input: CreateTaskInput) {
  return request<PmTask>(`/projects/${encodeURIComponent(pid)}/tasks`, {
    method: "POST",
    body: JSON.stringify(input),
  });
}

export function getTask(tid: string) {
  return request<PmTaskResponse>(`/tasks/${encodeURIComponent(tid)}`);
}

export function updateTask(tid: string, input: UpdateTaskInput) {
  return request<PmTask>(`/tasks/${encodeURIComponent(tid)}`, {
    method: "PATCH",
    body: JSON.stringify(input),
  });
}

export function deleteTask(tid: string, opts?: { cascade?: boolean }) {
  const q = opts?.cascade ? "?cascade=true" : "";
  return request<void>(`/tasks/${encodeURIComponent(tid)}${q}`, {
    method: "DELETE",
  });
}

/**
 * 重派一张被放弃派发的任务（`dispatch_attempts` 已到上限）。
 *
 * 服务端只重置派发代次，任务仍是 `pending`：真正的投递由扫描器下一个 tick
 * 完成。不先改状态再改回来——那条绕路会让扫描器看不到它。
 */
export function retryTaskDispatch(tid: string) {
  return request<PmTask>(`/tasks/${encodeURIComponent(tid)}/dispatch/retry`, {
    method: "POST",
  });
}

/** 移动任务到新父下（new_parent=null 提升为根任务） */
export function reparentTask(tid: string, newParent: string | null) {
  return request<void>(`/tasks/${encodeURIComponent(tid)}/parent`, {
    method: "PATCH",
    body: JSON.stringify({ new_parent: newParent } satisfies ReparentInput),
  });
}

/**
 * 「有人批完了」的门铃（window 事件）。谁批完谁广播，听众自己决定要重读什么：
 * 红点类计数（标题栏胶囊、panels dialog 的 Tasks 行）自己取数，靠它知道该
 * 重读了；dashboard 的 store 也听它，重拉被这次审批挪动的卡片（完成数、
 * 我的待办、工作流红点）。审批不产生聊天门铃。
 *
 * 名字住在 `pm-events.ts`（store 层也要挂监听，见那里的理由）；这里转出，
 * 保持「审批的门铃跟着审批的 API 走」这句话在这一层可读。
 */
export { PM_TASKS_REVIEWED };

/**
 * 人类审核（submitted → done / rejected）；comment 为拒绝理由（可选）。
 *
 * 门铃在这里按：批准/驳回的入口有两条（看板 `boardStore.reviewTask`、dashboard
 * `approvalStore.review`），它们唯一的共同点是这个函数 —— 门铃挂在上面，以后
 * 多一个入口也不会漏。
 */
export function reviewTask(tid: string, approved: boolean, comment?: string) {
  const body: ReviewInput = { approved };
  if (comment) body._comment = comment;
  return request<PmTask>(`/tasks/${encodeURIComponent(tid)}/review`, {
    method: "POST",
    body: JSON.stringify(body),
  }).then((task) => {
    window.dispatchEvent(new Event(PM_TASKS_REVIEWED));
    return task;
  });
}

/**
 * 任务活动历史（提交 / 审核 / 回复），服务端按时间升序返回。
 *
 * 与 `task.result` 的分工：`result` 是"最后一次提交"（列表接口就带），
 * 活动流是全量历史，只在任务详情面上按需拉取（`GET /tasks/:tid/activity`）。
 */
export function listTaskActivity(tid: string) {
  return request<PmTaskActivity[]>(`/tasks/${encodeURIComponent(tid)}/activity`);
}

/**
 * 追加一条回复（人类回复 Agent 的提交）。
 *
 * 回复不是状态变更：服务端只写活动流，不动 `status` / `review_status`。
 * 批准/拒绝走 `reviewTask()`。
 */
export function addTaskActivity(tid: string, text: string) {
  return request<PmTaskActivity>(`/tasks/${encodeURIComponent(tid)}/activity`, {
    method: "POST",
    body: JSON.stringify({ text }),
  });
}

// ── Attachments ───────────────────────────────────────────────────────

export function listTaskAttachments(tid: string) {
  return request<PmAttachmentMeta[]>(`/tasks/${encodeURIComponent(tid)}/attachments`);
}

export function uploadAttachment(tid: string, file: File, actor?: string) {
  const form = new FormData();
  form.append("file", file);
  return request<PmAttachmentMeta>(
    `/tasks/${encodeURIComponent(tid)}/attachments`,
    { method: "POST", body: form, actor },
  );
}

export function deleteAttachment(aid: string) {
  return request<void>(`/attachments/${encodeURIComponent(aid)}`, {
    method: "DELETE",
  });
}

/** 附件下载/预览 URL（thumbnail 仅图片） */
export function attachmentUrl(aid: string, opts?: { download?: boolean; thumb?: boolean }) {
  const q = new URLSearchParams();
  if (opts?.download) q.set("download", "1");
  if (opts?.thumb) q.set("thumb", "1");
  const qs = q.toString();
  return `${getGatewayUrl()}/api/pm/attachments/${encodeURIComponent(aid)}${qs ? `?${qs}` : ""}`;
}

// ── Project Icons ───────────────────────────────────────────────────

/** 项目图标资产条目（上传返回、`icon-assets` 列表项）。 */
export interface PmIconAsset {
  relative_path: string;
}

/**
 * 上传项目图标（multipart，字段 `file`）→ 服务端存 `icon-NN.{ext}` 并返回
 * 相对路径。**不**自动选中——调用方拿到 `relative_path` 后合并进
 * `metadata.icon` 再回写（与头像上传一致）。
 */
export function uploadProjectIcon(pid: string, file: File) {
  const form = new FormData();
  form.append("file", file);
  return request<PmIconAsset>(`/projects/${encodeURIComponent(pid)}/icon`, {
    method: "POST",
    body: form,
  });
}

/** 列出某项目已上传的自定义图标（供选择器 Custom tab 网格）。 */
export function fetchProjectIconAssets(pid: string): Promise<PmIconAsset[]> {
  return request<{ assets: PmIconAsset[] }>(
    `/projects/${encodeURIComponent(pid)}/icon-assets`,
  ).then((r) => r.assets);
}

// ── Search（ADR-081 P0-2）────────────────────────────────────────────

/** `GET /api/pm/search?q=&limit=` — 项目/任务子串搜索，命中字段加权
 *  title > description > assignee（服务端 `api/search.rs`）。 */
export interface PmSearchHit {
  kind: "project" | "task";
  id: string;
  title: string;
  snippet: string;
  score: number;
  project_id: string;
  task_id?: string;
}

export function searchPm(q: string, limit = 20, signal?: AbortSignal): Promise<PmSearchHit[]> {
  const qs = new URLSearchParams({ q, limit: String(limit) });
  return request<PmSearchHit[]>(`/search?${qs.toString()}`, { signal });
}

// ── Workflows (peer of Projects — design 36) ─────────────────────────

function normalizeWorkflow(w: PmWorkflow): PmWorkflow {
  return {
    ...w,
    members: w.members ?? [],
    definition: w.definition ?? { nodes: [], edges: [] },
  };
}

export function listWorkflows() {
  return request<PmWorkflow[]>("/workflows").then((list) => list.map(normalizeWorkflow));
}

export function listWorkflowCounts() {
  return request<PmWorkflowCounts[]>("/workflows/counts");
}

export function createWorkflow(input: CreateWorkflowInput) {
  return request<PmWorkflow>("/workflows", {
    method: "POST",
    body: JSON.stringify(input),
  }).then(normalizeWorkflow);
}

export function getWorkflow(wid: string) {
  return request<PmWorkflow>(`/workflows/${encodeURIComponent(wid)}`).then(normalizeWorkflow);
}

export function updateWorkflow(wid: string, input: UpdateWorkflowInput) {
  return request<PmWorkflow>(`/workflows/${encodeURIComponent(wid)}`, {
    method: "PATCH",
    body: JSON.stringify(input),
  }).then(normalizeWorkflow);
}

export function deleteWorkflow(wid: string) {
  return request<void>(`/workflows/${encodeURIComponent(wid)}`, { method: "DELETE" });
}

export function addWorkflowMember(wid: string, input: AddWorkflowMemberInput) {
  return request<PmWorkflow>(`/workflows/${encodeURIComponent(wid)}/members`, {
    method: "POST",
    body: JSON.stringify(input),
  }).then(normalizeWorkflow);
}

export function removeWorkflowMember(wid: string, instanceId: string) {
  return request<PmWorkflow>(
    `/workflows/${encodeURIComponent(wid)}/members/${encodeURIComponent(instanceId)}`,
    { method: "DELETE" },
  ).then(normalizeWorkflow);
}

export function transferWorkflowOwner(wid: string, newOwner: string) {
  return request<PmWorkflow>(`/workflows/${encodeURIComponent(wid)}/transfer-owner`, {
    method: "POST",
    body: JSON.stringify({ new_owner: newOwner }),
  }).then(normalizeWorkflow);
}

export function getWorkflowDefinition(wid: string) {
  return request<PmWorkflowDefinition>(`/workflows/${encodeURIComponent(wid)}/definition`);
}

export function putWorkflowDefinition(wid: string, definition: PmWorkflowDefinition) {
  return request<PmWorkflowDefinition>(`/workflows/${encodeURIComponent(wid)}/definition`, {
    method: "PUT",
    body: JSON.stringify(definition),
  });
}

export function uploadWorkflowIcon(wid: string, file: File) {
  const form = new FormData();
  form.append("file", file);
  return request<PmIconAsset>(`/workflows/${encodeURIComponent(wid)}/icon`, {
    method: "POST",
    body: form,
  });
}

export function fetchWorkflowIconAssets(wid: string): Promise<PmIconAsset[]> {
  return request<{ assets: PmIconAsset[] }>(
    `/workflows/${encodeURIComponent(wid)}/icon-assets`,
  ).then((r) => r.assets);
}

// ── Shared node templates ────────────────────────────────────────────

export function listNodeTemplates() {
  return request<PmNodeTemplate[]>("/node-templates");
}

export function createNodeTemplate(input: CreateNodeTemplateInput) {
  return request<PmNodeTemplate>("/node-templates", {
    method: "POST",
    body: JSON.stringify(input),
  });
}

export function getNodeTemplate(id: string) {
  return request<PmNodeTemplate>(`/node-templates/${encodeURIComponent(id)}`);
}

export function updateNodeTemplate(id: string, input: UpdateNodeTemplateInput) {
  return request<PmNodeTemplate>(`/node-templates/${encodeURIComponent(id)}`, {
    method: "PATCH",
    body: JSON.stringify(input),
  });
}

export function deleteNodeTemplate(id: string) {
  return request<void>(`/node-templates/${encodeURIComponent(id)}`, { method: "DELETE" });
}

// ── Workflow runs (M3) ───────────────────────────────────────────────

export function spawnWorkflowRun(wid: string) {
  return request<PmWorkflowRun>(`/workflows/${encodeURIComponent(wid)}/run`, {
    method: "POST",
  });
}

export function listWorkflowRuns(wid: string) {
  return request<PmWorkflowRun[]>(`/workflows/${encodeURIComponent(wid)}/runs`);
}

export function getWorkflowRun(wid: string, rid: string) {
  return request<PmWorkflowRunDetail>(
    `/workflows/${encodeURIComponent(wid)}/runs/${encodeURIComponent(rid)}`,
  );
}

export function cancelWorkflowRun(wid: string, rid: string) {
  return request<PmWorkflowRun>(
    `/workflows/${encodeURIComponent(wid)}/runs/${encodeURIComponent(rid)}/cancel`,
    { method: "POST" },
  );
}
