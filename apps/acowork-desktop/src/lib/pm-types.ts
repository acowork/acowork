/**
 * PM 领域类型 — 对齐 acowork-pm 服务端契约（core/acowork-pm/src/types.rs）。
 *
 * 约定：字段名与 JSON 直接对应（snake_case），不做 camelCase 转换，
 * 与 Desktop 现有 store（agentStore 等）保持一致，避免映射层漂移。
 */

// ── 字段上限（服务端强制，前端同值）─────────────────────────────────

/**
 * 任务 `description` 的字符上限（码点，不是字节）。
 *
 * 服务端在**每一个写入口**上强制同一个数（`store/rules.rs::BRIEF_MAX_CHARS`，
 * REST 与 MCP 同一道闸，超长回 `text_too_long`），因为这段文本会被派发扫描器
 * 原样当作执行者收到的消息——它是简报不是文档。表单把同一个数放在 `maxLength`
 * 上，是为了让"写不完"停在输入框，而不是停在保存失败上。
 * 两个数字的相等由 `apps/acowork-desktop/src/views/pm/TaskEditDialog.test.tsx`
 * 的断言之外的 Rust 侧 `manifest_text_caps_match_the_enforced_limits` 守着；
 * 改这里必须同时改 `store/rules.rs`。
 */
export const TASK_BRIEF_MAX_CHARS = 4000;

/** 任务活动备注（`pm_add_activity`）的字符上限，同上（`NOTE_MAX_CHARS`）。 */
export const ACTIVITY_NOTE_MAX_CHARS = 2000;

// ── 枚举 ──────────────────────────────────────────────────────────────

/** 项目状态 */
export type ProjectStatus = "active" | "archived" | "completed";

/** 任务状态（看板列）— 对齐服务端 TaskStatus */
export type TaskStatus =
  | "pending" // 待处理（看板第 1 列）
  | "in_progress" // 进行中（Agent claim 进入）
  | "submitted" // 已提交待审核（Agent submit 进入）
  | "done" // 已完成（review 通过）
  | "rejected" // 已拒绝（review 未通过）
  | "cancelled"; // 已取消

/** 审核状态 */
export type ReviewStatus =
  | "not_required"
  | "pending"
  | "approved"
  | "rejected";

/** 任务类型 */
export type TaskType =
  | "task"
  | "bug"
  | "feature"
  | "chore"
  | "checkpoint"
  | "milestone";

/** 优先级 */
export type Priority = "low" | "normal" | "high" | "urgent";

/** 附件种类 */
export type AttachmentKind = "image" | "file";

/** 依赖种类 */
export type DependencyKind = "blocks" | "relates" | "duplicates";

// ── 实体 ──────────────────────────────────────────────────────────────

/** 项目成员身份类型（ADR-076 §决策 11）。 */
export type PmMemberKind = "agent" | "user";

/** 项目成员（Agent 实例或人类账号，ADR-076 §决策 11）。 */
export interface PmProjectMember {
  /** Agent 实例 ID（UUID，ADR-073）或 User ID（ADR-076，按 `kind` 解释） */
  instance_id: string;
  /**
   * 身份类型。服务端 `#[serde(default)]` = `agent`，兼容旧数据（零迁移）；
   * 前端默认 `agent`。**REST 与 MCP 两条路径都返回**（Rust `ProjectMember`
   * 无 `skip_serializing_if`），消费方按它决定去 agentStore 还是登录账号
   * 解析显示信息 —— 见 `views/pm/pmMembers.ts`。
   */
  kind?: PmMemberKind;
  added_at: string;
  /**
   * Agent 角色（manifest 顶层 `role`，例："Senior Software Engineer"）。
   *
   * **可选字段**：仅在调用方走 MCP `pm_get_project` 路径时填充（PM 服务端
   * 经 `HttpAgentDirectory` join Gateway `AgentListResponse.role` 透出）。
   * REST `GET /projects/:pid` 只返回 `ProjectMember` 原生字段
   * （`instance_id` / `kind` / `added_at`），member 显示信息由前端 join
   * agentStore + 登录账号提供。
   *
   * - 缺失 / 未声明 manifest role → `null`
   * - `NoopAgentDirectory` 宽松模式 → `null`
   *
   * PM task t-2ee347c3：补 role 字段，让前端可在 UI 上展示成员角色而无需
   * 再 join agentStore（MCP 路径）。
   */
  role?: string | null;
}

/**
 * Per-project task tallies from `GET /api/pm/projects/counts`.
 *
 * Answers the badge numbers (`total` / `submitted`) in one index-only call.
 * Replaces the previous approach of fetching every task entity per project
 * and counting client-side.
 */
export interface PmProjectCounts {
  project_id: string;
  total: number;
  submitted: number;
}

/** 项目元数据 */
export interface PmProject {
  id: string;
  title: string;
  description: string;
  status: ProjectStatus;
  created_by: string;
  /**
   * 群主（owner）身份。转让群主时后端**只改此字段**，`created_by`
   * 保留“谁创建了项目”的审计语义（不变）。旧项目 / 未转让时为 `null`
   * （后端 `#[serde(default)]`，零迁移），解析时回退 `created_by`。
   * 所有“把 owner 折入成员集合”的地方（`withOwner`）必须走
   * `owner_id ?? created_by`，而非直接读 `created_by`。
   */
  owner_id?: string | null;
  created_at: string;
  updated_at: string;
  metadata: Record<string, unknown>;
  /**
   * 项目成员（Agent 实例列表）。服务端 `#[serde(default)]` + 前端默认 `[]`，
   * 兼容旧服务端/旧缓存数据（零迁移）。
   */
  members: PmProjectMember[];
}

/** 任务实体（不含派生字段） */
export interface PmTask {
  id: string;
  /**
   * 项目任务用它定位容器。⚠️ 工作流节点任务在服务端没有项目（`project_id`
   * 存 NULL，容器是 `workflow_id`），所以这个值运行时可能是 null —— 类型保持
   * `string` 是因为 4 处调用点（执行 session / 新建子任务）都假定有项目，
   * 「我的待办」混排时才需要判断，判断走 `taskOrigin`。
   */
  project_id: string;
  /** 工作流节点任务才有（项目任务三者皆 null）；见 `taskOrigin`。 */
  workflow_id?: string | null;
  run_id?: string | null;
  definition_node_id?: string | null;
  title: string;
  description: string;
  type: TaskType;
  status: TaskStatus;
  review_status: ReviewStatus;
  priority: Priority;
  assignee: string | null;
  /**
   * 审批人（人类账号 id）。`null` = **跟随容器 owner**（项目/工作流的
   * `owner_id ?? created_by`），所有权转让后自动跟着走 —— 这不是"没设置"，
   * 而是一种设置。
   */
  reviewer_id?: string | null;
  due_at: string | null;
  /** 开始时间：PM 派发扫描器到期后向 assignee 推送 intent；null = 立即 */
  start_at: string | null;
  /** 派发幂等标记（服务端扫描器写入，只读） */
  dispatched_at: string | null;
  /** 当前派发代次连续失败次数（服务端持久化，只读；≥5 视为放弃） */
  dispatch_attempts: number;
  /** 最近一次派发失败原因（成功派发或代次跃迁后为 null，只读） */
  dispatch_error?: string | null;
  depends_on: PmDependency[];
  attachments: PmAttachmentMeta[];
  result: PmTaskResult | null;
  created_by: string;
  /**
   * Execution session that called `pm_create_task` (agent-created tasks).
   * Used server-side for reject receipts; optional on older tasks.
   */
  source_session_id?: string | null;
  created_at: string;
  updated_at: string;
  claimed_at: string | null;
  submitted_at: string | null;
}

/** 任务完整响应（含派生字段，服务端计算，不写回存储） */
export interface PmTaskResponse extends PmTask {
  is_blocked: boolean;
  blocked_by: string[];
  depth: number;
  parent_id: string | null;
  /**
   * 生效审批人 = `reviewer_id ?? 容器 owner`（服务端算，见
   * `crate::reviewer::effective_for`）。界面只渲染它，不再自己算一遍。
   */
  reviewer?: string | null;
}

/** 依赖声明 */
/**
 * 依赖的解锁条件（ADR-125）。
 *
 * `submitted`（缺省）：上游**提交**即解锁 —— 产物已经在，人类隔天验收，之后
 * 若被打回再重做；`approved`：上游被人类验收通过（或取消）才解锁。缺字段
 * 一律读作 `submitted`：ADR-125 的默认值就是"提交即解锁"，漏写不该让一条
 * 流水线静默停摆。
 */
export type PmDependencyGate = "submitted" | "approved";

export interface PmDependency {
  task_id: string;
  kind: DependencyKind;
  unblocks_on?: PmDependencyGate;
}

/** Agent 提交结果（= 最后一次提交；历史全量见 `PmTaskActivity`） */
export interface PmTaskResult {
  text: string;
  attachment_ids: string[];
  submitted_by: string;
  submitted_at: string;
}

/** 任务活动条目类型（对齐服务端 `ActivityKind`） */
export type PmActivityKind = "submitted" | "approved" | "rejected" | "comment";

/**
 * 任务活动条目（对齐服务端 `TaskActivity`，`{task_dir}/activity.json`）。
 *
 * 提交 / 审核结论 / 回复都在这条时间线上，按 `created_at` 升序。
 * `actor_kind` 决定显示信息从哪来：`agent` → agent 目录，`user` → 登录账号
 * / 用户目录（与 `PmProjectMember.kind` 同一套判别，见 `views/pm/pmMembers.ts`）。
 */
export interface PmTaskActivity {
  id: string;
  kind: PmActivityKind;
  /** agent instance_id（UUID）或人类 user id（含遗留常量 `human`） */
  actor: string;
  actor_kind: PmMemberKind;
  text: string;
  attachment_ids: string[];
  created_at: string;
}

/** 附件元数据（二进制文件在服务端 attachments/{id}/ 目录） */
export interface PmAttachmentMeta {
  id: string;
  filename: string;
  kind: AttachmentKind;
  content_type: string;
  size: number;
  sha256: string;
  storage_path: string;
  thumb_path: string | null;
  width: number | null;
  height: number | null;
  uploaded_by: string;
  uploaded_at: string;
}

// ── 请求体 ────────────────────────────────────────────────────────────

export interface CreateProjectInput {
  title: string;
  description?: string;
  metadata?: Record<string, unknown>;
}

/** POST /projects/:pid/members 请求体 */
export interface AddProjectMemberInput {
  instance_id: string;
  /**
   * 身份类型（ADR-076 §决策 11）：`"user"` → `instance_id` 按 user_id
   * 解释，服务端跳过 Agent 存在性校验。服务端 `#[serde(default)]` =
   * `"agent"`，旧调用方不发该字段时行为不变。
   */
  kind?: PmMemberKind;
}

export interface UpdateProjectInput {
  title?: string;
  description?: string;
  status?: ProjectStatus;
  metadata?: Record<string, unknown>;
}

// ── Workflow (peer of Project — design 36) ───────────────────────────

export type WorkflowStatus = "draft" | "active" | "paused" | "archived";
export type WorkflowPeriod = "once" | "hourly" | "daily" | "weekly";
export type NodeApproval = "auto" | "human";

export interface PmWorkflowSchedule {
  start_at: string;
  period: WorkflowPeriod;
  next_run_at?: string | null;
}

export interface PmWorkflowInstanceNode {
  id: string;
  template_id?: string | null;
  x: number;
  y: number;
  title: string;
  description?: string;
  type: TaskType;
  priority?: Priority;
  assignee?: string | null;
  approval?: NodeApproval;
}

export interface PmWorkflowEdge {
  id: string;
  from: string;
  to: string;
}

/** Canvas definition: instance nodes + edges only (shared templates are separate). */
export interface PmWorkflowDefinition {
  nodes: PmWorkflowInstanceNode[];
  edges: PmWorkflowEdge[];
}

export type PmWorkflowMember = PmProjectMember;

export interface PmWorkflow {
  id: string;
  title: string;
  description: string;
  status: WorkflowStatus;
  created_by: string;
  owner_id?: string | null;
  created_at: string;
  updated_at: string;
  metadata: Record<string, unknown>;
  members: PmWorkflowMember[];
  schedule?: PmWorkflowSchedule | null;
  definition: PmWorkflowDefinition;
  doc_path?: string | null;
}

export interface PmWorkflowCounts {
  workflow_id: string;
  total: number;
  submitted: number;
}

export interface CreateWorkflowInput {
  title: string;
  description?: string;
  metadata?: Record<string, unknown>;
  schedule?: PmWorkflowSchedule;
}

export interface UpdateWorkflowInput {
  title?: string;
  description?: string;
  status?: WorkflowStatus;
  metadata?: Record<string, unknown>;
  schedule?: PmWorkflowSchedule | null;
  definition?: PmWorkflowDefinition;
  doc_path?: string | null;
}

export type AddWorkflowMemberInput = AddProjectMemberInput;

export interface PmNodeTemplate {
  id: string;
  title: string;
  description: string;
  type: TaskType;
  priority: Priority;
  default_assignee?: string | null;
  approval: NodeApproval;
  due_offset_sec?: number | null;
  created_by: string;
  created_at: string;
  updated_at: string;
}

export interface CreateNodeTemplateInput {
  title: string;
  description?: string;
  type?: TaskType;
  priority?: Priority;
  default_assignee?: string | null;
  approval?: NodeApproval;
  due_offset_sec?: number | null;
}

export interface UpdateNodeTemplateInput {
  title?: string;
  description?: string;
  type?: TaskType;
  priority?: Priority;
  default_assignee?: string | null;
  approval?: NodeApproval;
  due_offset_sec?: number | null;
}

export type WorkflowRunStatus =
  | "running"
  | "succeeded"
  | "failed"
  | "cancelled"
  | "skipped";

export interface PmWorkflowRun {
  id: string;
  workflow_id: string;
  status: WorkflowRunStatus;
  scheduled_for: string;
  started_at?: string | null;
  finished_at?: string | null;
  definition_snapshot: PmWorkflowDefinition;
  node_task_map: Record<string, string>;
  /** Present when status=skipped (period overlap). */
  skip_reason?: string | null;
  created_at: string;
}

export interface PmWorkflowRunTaskSummary {
  node_id: string;
  task_id: string;
  title: string;
  status: TaskStatus;
  assignee?: string | null;
  start_at?: string | null;
}

export interface PmWorkflowRunDetail extends PmWorkflowRun {
  tasks: PmWorkflowRunTaskSummary[];
}

export interface CreateTaskInput {
  title: string;
  description?: string;
  type?: TaskType;
  priority?: Priority;
  parent_task_id?: string | null;
  depends_on?: PmDependency[];
  attachment_ids?: string[];
  /** Start time (RFC3339); absent = dispatched on the next scan tick. */
  start_at?: string | null;
  /**
   * Assignee (`agent_instance_id` / `user_id`, ADR-073 §决策 11).
   *
   * The server has always accepted this on create — see
   * `CreateTask::assignee` in `core/acowork-pm/src/types.rs`. It was missing
   * here, which pushed callers into a create-then-PATCH dance that left an
   * orphan row when the second call failed.
   */
  assignee?: string | null;
  /**
   * Approver (a **human** member id). Absent/null = follow the container owner.
   * A non-null value the server cannot resolve to a human member is refused
   * with `reviewer_not_member` / `reviewer_not_human`.
   */
  reviewer_id?: string | null;
  /** Due time (RFC3339). Same story as `assignee`: server-side supported. */
  due_at?: string | null;
}

export interface UpdateTaskInput {
  title?: string;
  description?: string;
  type?: TaskType;
  status?: TaskStatus;
  priority?: Priority;
  assignee?: string | null;
  /** `null` = **reset to the default** (follow the container owner). */
  reviewer_id?: string | null;
  due_at?: string | null;
  start_at?: string | null;
  depends_on?: PmDependency[];
}

export interface ReparentInput {
  new_parent: string | null;
}

export interface ReviewInput {
  approved: boolean;
  /** 拒绝理由（可选，对齐服务端 ReviewTaskRequest._comment） */
  _comment?: string;
}

export interface SubmitInput {
  text: string;
  attachment_ids?: string[];
}

// ── 看板分组辅助 ───────────────────────────────────────────────────────

/**
 * Agent 新建、人类尚未批准开工 —— ADR-125 修订（2026-12）恢复的创建审批
 * 闸门的客户端镜像。服务端 `ensure_creation_approved` 拦的就是这一个谓词，
 * 所有需要"这张卡要先批准"的界面（看板 / 列表 / 状态菜单 / 批量条）必须
 * 调用本函数，不得各自内联——谓词一散，就会再次出现 D6 式的语义漂移。
 */
export function isAwaitingApprovalToStart(
  task: Pick<PmTaskResponse, "status" | "review_status">,
): boolean {
  return task.status === "pending" && task.review_status === "pending";
}

/**
 * Does this card show the review strip?
 *
 * ADR-125 修订（2026-12）：人类把关点恢复为两处，由 `status` 消歧，三处
 * （看板卡片 / 列表行 / 任务弹框）必须同一个判断，否则同一个任务在列表上有
 * 裁决按钮、在弹框里没有：
 *  - `submitted`：Agent 交活待验收 → 批准 = done（旁路，不卡下游，D1–D4）
 *  - `pending` + `review_status=pending`：Agent 新建待批准开工 → 批准只翻
 *    review_status，状态留给扫描器派发 / Agent claim（流程前，可批量，
 *    判据即 `isAwaitingApprovalToStart`）
 */
export function needsHumanReview(
  task: Pick<PmTaskResponse, "status" | "review_status">,
): boolean {
  if (task.status === "submitted") return true;
  return isAwaitingApprovalToStart(task);
}

/** 看板列定义（对齐服务端 board_column + 审核语义） */
export const BOARD_COLUMNS: {
  status: TaskStatus;
  key: string;
  i18nKey: string;
}[] = [
  { status: "pending", key: "pending", i18nKey: "pm.board.pending" },
  { status: "in_progress", key: "in_progress", i18nKey: "pm.board.inProgress" },
  { status: "submitted", key: "submitted", i18nKey: "pm.board.submitted" },
  { status: "done", key: "done", i18nKey: "pm.board.done" },
];

/**
 * 六个状态 → 看板文案 key。`BOARD_COLUMNS` 只有四列（驳回/取消不在看板上），
 * 但凡是"把这个状态写给人看"的地方（依赖行的上游状态、卡片角标）都得覆盖全部
 * 六个 —— 回退到原样输出 `rejected` 那种写法，就是在界面上漏出协议字段。
 */
const STATUS_I18N_KEY: Record<TaskStatus, string> = {
  pending: "pm.board.pending",
  in_progress: "pm.board.inProgress",
  submitted: "pm.board.submitted",
  done: "pm.board.done",
  rejected: "pm.board.rejected",
  cancelled: "pm.board.cancelled",
};

export function taskStatusI18nKey(status: TaskStatus): string {
  return STATUS_I18N_KEY[status];
}

// ────────────────────────────────────────────────────────────────────────────
// 任务统计（`GET /api/pm/stats`，P1 服务端聚合）
// ────────────────────────────────────────────────────────────────────────────

/** 统计窗口。周/月是**自然**周（周一起）与自然月，按调用方时区切。 */
export type PmStatsWindow = "week" | "month" | "all";

/** 一个趋势桶：按天（`YYYY-MM-DD`）或按月（`YYYY-MM`，`all` 窗口）。 */
export interface PmStatsBucket {
  bucket: string;
  done: number;
  submitted: number;
  rejected: number;
}

/**
 * 两种量**不混**：`done/submitted/rejected` 是窗口内的完成情况；
 * `open` 是此刻未结束的任务数，没有窗口。
 */
export interface PmStatsTotals {
  done: number;
  submitted: number;
  rejected: number;
  open: number;
}

export interface PmTaskStats {
  window: PmStatsWindow;
  /** 窗口起点的本地日期；`all` 为 null。 */
  since: string | null;
  totals: PmStatsTotals;
  buckets: PmStatsBucket[];
}

/** 按容器分组时的维度（`GET /stats/containers` 的 `scope`）。 */
export type PmContainerGroup = "projects" | "workflows";

/** 一个容器的窗口内统计：三个"完成情况" + 此刻在途。 */
export interface PmContainerStatRow {
  container_id: string;
  done: number;
  submitted: number;
  rejected: number;
  /** 此刻未结束的任务数（没有窗口）。 */
  open: number;
}

/**
 * `GET /stats/containers` 的响应 —— 一张**横截面**，不是时间序列。
 *
 * 与 `PmTaskStats` 分开：那边按天/月分桶画趋势，这边按容器分桶填卡片的
 * 窗口内数字，硬合成一个结构会让两种消费者各自忽略对方的一半字段。
 */
export interface PmContainerStats {
  group: PmContainerGroup;
  window: PmStatsWindow;
  since: string | null;
  containers: PmContainerStatRow[];
}
