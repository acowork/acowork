//! acowork-pm 核心领域类型。
//!
//! ## 类型清单
//!
//! - **强类型 ID**：`ProjectId` / `TaskId` / `AttachmentId`（newtype 包装字符串，避免混用）
//! - **枚举**：`ProjectStatus` / `TaskStatus` / `TaskType` / `ReviewStatus` / `AttachmentKind` / `DependencyKind`
//! - **领域实体**：`Project` / `Task` / `AttachmentMeta`
//! - **输入类型**：`CreateProject` / `CreateTask` / `UpdateTask` / `ReparentTask` / `TaskFilter`
//!
//! ## 设计原则
//!
//! 1. **零冗余字段**：`Task` 不含 `parent_id` / `subtask_ids` / `subtask_count`。
//!    父子关系完全靠物理位置表达（见 [`crate::store`]）。
//! 2. **派生字段仅 API 返回**：`is_blocked` / `blocked_by` 在响应层由 `depends_on` 实时计算，
//!    **不**持久化到 `task.json`。
//! 3. **强类型 ID**：构造时强制格式校验（白名单前缀 + 字符集），运行时不可能出现非法 ID。

use chrono::{DateTime, Utc};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// The reserved actor value for the **localhost Desktop human** (the `X-Actor`
/// the Gateway injects when a request comes from the local UI rather than from
/// an agent runtime). It is not a UUID and never appears in the agent
/// directory, which is why [`MemberKind::from_actor`] maps it to
/// [`MemberKind::User`].
///
/// Defined here rather than in the API layer so that [`Project::can_govern`]
/// can fold the REST and MCP authorization faces into one rule.
pub const LOCAL_ACTOR: &str = "human";

/// Actor recorded on activities the service writes itself (ADR-125 D9/D10:
/// rejection cascade and rearm). Distinct from [`LOCAL_ACTOR`] so "who changed
/// this" never reads as a human decision that nobody made.
pub const SYSTEM_ACTOR: &str = "system";

// ────────────────────────────────────────────────────────────────────────────
// 强类型 ID（newtype + 格式校验）
// ────────────────────────────────────────────────────────────────────────────

/// `define_id!` —— 为三种 ID（Project/Task/Attachment）生成同构代码。
///
/// ID 格式：`{prefix}-{uuid8}` 至 `{prefix}-{uuid32}`，字符集 `[a-zA-Z0-9-]`，
/// 长度 3-64。前缀硬编码以与人类可读性 + grep 友好。
macro_rules! define_id {
    ($name:ident, $prefix:literal, $kind:literal) => {
        #[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub String);

        impl $name {
            /// 服务端生成新 ID（UUID v4，取前 8 字符 + 前缀）。
            pub fn generate() -> Self {
                let uuid_short = Uuid::new_v4().simple().to_string();
                let short = &uuid_short[..8];
                Self(format!("{}{}", $prefix, short))
            }

            /// 解析已存在的 ID。失败返回 [`crate::error::PmError::InvalidId`]。
            pub fn parse(s: &str) -> Result<Self, $name> {
                if s.len() < 3 || s.len() > 64 || !s.starts_with($prefix) {
                    return Err(Self(s.to_string()));
                }
                let suffix = &s[$prefix.len()..];
                if !suffix
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-')
                {
                    return Err(Self(s.to_string()));
                }
                Ok(Self(s.to_string()))
            }

            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl std::str::FromStr for $name {
            type Err = crate::error::PmError;
            fn from_str(s: &str) -> std::result::Result<Self, Self::Err> {
                Self::parse(s)
                    .map_err(|_| crate::error::PmError::InvalidId(format!("{}: {}", $kind, s)))
            }
        }
    };
}

define_id!(ProjectId, "p-", "project");
define_id!(TaskId, "t-", "task");
define_id!(AttachmentId, "att-", "attachment");
define_id!(ActivityId, "act-", "activity");
define_id!(WorkflowId, "w-", "workflow");
define_id!(WorkflowRunId, "wr-", "workflow_run");
define_id!(NodeTemplateId, "tpl-", "node_template");

// ────────────────────────────────────────────────────────────────────────────
// 枚举
// ────────────────────────────────────────────────────────────────────────────

/// 项目状态。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectStatus {
    /// 进行中
    Active,
    /// 已归档（只读，不可新增任务）
    Archived,
    /// 已完成
    Completed,
}

/// 任务状态（看板四列）。
///
/// 状态流转图见 [`docs/design/zh/21-pm-project-management.md`](../../docs/design/zh/21-pm-project-management.md) §3.3。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskStatus {
    /// 待处理（看板第一列）
    Pending,
    /// 进行中（看板第二列，由 Agent claim 进入）
    InProgress,
    /// 已提交待审核（看板第三列，Agent submit 后进入）
    Submitted,
    /// 已完成（看板第四列，review 通过）
    Done,
    /// 已拒绝（review 未通过，可重新提交）
    Rejected,
    /// 已取消
    Cancelled,
}

impl TaskStatus {
    /// 看板列名（用于 UI 分组）。
    pub fn board_column(&self) -> &'static str {
        match self {
            TaskStatus::Pending => "pending",
            TaskStatus::InProgress => "in_progress",
            TaskStatus::Submitted => "submitted",
            TaskStatus::Done => "done",
            TaskStatus::Rejected => "rejected",
            TaskStatus::Cancelled => "cancelled",
        }
    }
}

impl TaskStatus {
    /// The legal successors of this status — the state machine as data.
    ///
    /// Single source of truth for two consumers: [`validate_transition`]
    /// rejects anything outside this set, and the rejection message quotes it
    /// so the caller learns what it *could* have done instead of just that it
    /// was wrong. An agent that cannot run `pm_update_task` a second time on a
    /// guess needs the legal moves in the first error.
    ///
    /// ([`validate_transition`]: crate::store::rules::validate_transition)
    pub fn legal_successors(self) -> &'static [TaskStatus] {
        match self {
            // `pending → rejected`: a human rejects an agent-created task that
            // never started (creation review), distinct from the `submitted →
            // rejected` result review.
            TaskStatus::Pending => &[
                TaskStatus::InProgress,
                TaskStatus::Rejected,
                TaskStatus::Cancelled,
            ],
            TaskStatus::InProgress => &[
                TaskStatus::Pending,
                TaskStatus::Submitted,
                TaskStatus::Cancelled,
            ],
            TaskStatus::Submitted => &[TaskStatus::Done, TaskStatus::Rejected],
            TaskStatus::Done => &[TaskStatus::InProgress],
            TaskStatus::Rejected => &[
                TaskStatus::Pending,
                TaskStatus::InProgress,
                TaskStatus::Cancelled,
            ],
            // Terminal, and not reopenable by hand: a cancelled task is history.
            TaskStatus::Cancelled => &[],
        }
    }
}

/// 任务类型。
///
/// - `task`：普通任务
/// - `bug`：缺陷单（自动染色 priority=high）
/// - `feature`：功能请求
/// - `chore`：杂项
/// - `checkpoint`：人类检查点（完成时强制 review）
/// - `milestone`：里程碑标记
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskType {
    #[default]
    Task,
    Bug,
    Feature,
    Chore,
    Checkpoint,
    Milestone,
}

impl TaskType {
    /// 该类型是否需要强制人类 review（checkpoint 自动启用）。
    pub fn requires_review(&self) -> bool {
        matches!(self, TaskType::Checkpoint | TaskType::Bug)
    }

    /// The wire spelling, for messages a caller has to read (ADR-125 D7).
    pub fn wire_name(self) -> &'static str {
        match self {
            TaskType::Task => "task",
            TaskType::Bug => "bug",
            TaskType::Feature => "feature",
            TaskType::Chore => "chore",
            TaskType::Checkpoint => "checkpoint",
            TaskType::Milestone => "milestone",
        }
    }
}

/// 审核状态（仅 [`TaskType::Checkpoint`] / [`TaskType::Bug`] 等需要 review 的任务使用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    /// 不需要 review
    NotRequired,
    /// 待审核
    Pending,
    /// 已通过
    Approved,
    /// 已驳回
    Rejected,
}

/// 附件种类。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttachmentKind {
    /// 图片（自动生成缩略图）
    Image,
    /// 其他文件
    File,
}

/// 依赖关系种类。
///
/// **`depends_on` 只有一种语义：阻塞。** 一个叫"依赖"的字段上摆三个值、其中
/// 两个不参与任何闸门（`blocks` 之外的两个在派发扫描与 claim 闸门里都读不到），
/// 不是选择，是陷阱：调用方以为"我已经声明了依赖"，闸门却没接上。这条已经
/// 真实发生过 —— 一批任务把 S1/S2/S3 写成 `relates`，审批通过后立刻开跑，
/// 而它们的前置还在 `pending`。同一次事故里 Desktop 的编辑对话框还把每一条
/// 依赖硬编码成 `relates` 保存，于是任何一次编辑都会把 `blocks` 降级。
///
/// 所以：**写入路径只接受 [`DependencyKind::Blocks`]**
/// （`store::rules::normalize_dependencies`），其余两个变体只为读得懂存量
/// JSON 而保留 —— 存量边由 `PmMaintenance::migrate_dependency_kinds` 一次性
/// 改写为 `blocks`，写回之后它们不再出现。soft link（"只是有点关系"）若将来
/// 真需要，是另一个字段、另一层的事，不能和闸门共用一个数组。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyKind {
    /// 唯一可写入的语义：被依赖任务未完成（`done` / `cancelled` 之外）时，
    /// 本任务既不派发也不可 claim。
    #[default]
    Blocks,
    /// **遗留值，只读**：早期声称"仅展示，不阻塞"。不参与任何闸门，正因如此
    /// 它是漏依赖的入口；写入被拒，存量由迁移改写为 `blocks`。
    Relates,
    /// **遗留值，只读**：早期"被依赖任务为本任务的副本"。同样不参与任何闸门，
    /// 处理方式与 [`DependencyKind::Relates`] 相同。
    Duplicates,
}

/// **When a `blocks` dependency releases its consumer** (ADR-125 D1/D2).
///
/// An edge carries two axes: `kind` says *whether* it blocks (one live value,
/// [`DependencyKind::Blocks`]), `unblocks_on` says *at which point of the
/// upstream's life* it stops blocking. Keeping the second axis on the edge —
/// not on the task — is what lets one upstream serve a consumer that only
/// needs the artifact and another that needs the human's signature.
///
/// Both values are read by **every** gate site through
/// `store::rules::dependency_satisfied`; a gate that reads the upstream
/// status directly is a regression (ADR-125 §1.4 invariant 9). This is the
/// same failure the `DependencyKind::Relates` incident produced: a field the
/// gate silently ignores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DependencyGate {
    /// **Default.** The upstream has been submitted (`submitted`) — the
    /// artifact exists; the human's acceptance happens later, in parallel.
    /// Fail-open on *starting* work.
    #[default]
    Submitted,
    /// The upstream has been accepted by a human (`done`) or cancelled.
    /// The explicit tightening, e.g. behind a `checkpoint` upstream.
    Approved,
}

impl DependencyGate {
    pub fn wire_name(&self) -> &'static str {
        match self {
            DependencyGate::Submitted => "submitted",
            DependencyGate::Approved => "approved",
        }
    }
}

// ────────────────────────────────────────────────────────────────────────────
// 实体：Project
// ────────────────────────────────────────────────────────────────────────────

/// 项目成员身份类型（ADR-076 §决策 11）。
///
/// 人类操作者与 Agent 成员对称：`Agent` → `instance_id`（ADR-073）；
/// `User` → `user_id`（ADR-076）。两者共用 [`ProjectMember::instance_id`]
/// 字段承载（字段名兼容保留），由本枚举区分语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberKind {
    /// Agent 实例（ADR-073）。旧数据缺 `kind` 时按此解析（零迁移）。
    #[default]
    Agent,
    /// 人类账号（ADR-076）。
    User,
}

impl MemberKind {
    /// 从 actor 值推断身份类型（ADR-076 §决策 10/11）。
    ///
    /// 遗留常量 `"human"` 与 `"unknown"`（`X-Actor` 缺失时的兜底）视为
    /// `User`；其余（UUID instance_id）视为 `Agent`。
    pub fn from_actor(actor: &str) -> Self {
        if actor == LOCAL_ACTOR || actor == "unknown" {
            Self::User
        } else {
            Self::Agent
        }
    }
}

/// 项目成员（Agent 实例或人类账号，ADR-076 §决策 11）。
///
/// **ADR-073**：`instance_id` 是唯一身份 key（UUID），`agent_id`（包 ID）仅
/// 显示用。成员 = 可被指派为 `task.assignee` 的身份（联动指派不变量：
/// `assignee ∈ ∅ ∪ project.members`，由 store 层强制）。
///
/// **ADR-076 §决策 11**：`kind` 区分 Agent / User，人类操作者成员化——
/// 与 Agent 成员对称，移除 `assignee == "human"` 特例。
///
/// 只存身份 + 加入时间，**不**存显示名/头像快照——展示信息由前端 join
/// agentStore 获取，避免快照过期不一致。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProjectMember {
    /// Agent 实例 ID（UUID，ADR-073）或 User ID（ADR-076，按 `kind` 解释）。
    pub instance_id: String,
    /// 身份类型。`#[serde(default)]` = `Agent` → 旧 `project.json` 零迁移。
    #[serde(default)]
    pub kind: MemberKind,
    pub added_at: DateTime<Utc>,
}

/// 项目元数据。
///
/// **不含** `tasks` 数组（任务独立存于 `tasks` 表）。
/// **不含** `task_ids` 索引（聚合值由 SQLite 查询实时计算）。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Project {
    pub id: ProjectId,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub status: ProjectStatus,
    /// 创建者身份：Agent 实例 `instance_id`（UUID，ADR-073）、人类账号
    /// `user_id`（ADR-076，REST 面 `X-Actor` 注入）、或 local 模式的哨兵常量
    /// `"human"`。按 [`crate::types::MemberKind::from_actor`] 判别身份。
    pub created_by: String,
    /// 群主（owner）身份。转让群主时**只改此字段**，`created_by`
    /// 保留“谁创建了项目”的审计语义（不变）。为 `null`（旧项目 /
    /// 未转让）时用 [`Project::owner`] 回退到 `created_by`。所有
    /// “把 owner 折入成员/参与者集合”的地方必须走 `owner()`。
    /// `#[serde(default)]` → 旧 `project.json` 零迁移。
    #[serde(default)]
    pub owner_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    /// 额外键值对（颜色、图标、标签等 UI 偏好）
    #[serde(default)]
    pub metadata: IndexMap<String, serde_json::Value>,
    /// 项目成员（Agent 实例 + 人类账号，ADR-076 §决策 11）。创建者一定在
    /// 列表里（`kind` 标出身份）；`#[serde(default)]` 保证旧 `project.json`
    /// 无此字段时读出空数组（零迁移）。
    #[serde(default)]
    pub members: Vec<ProjectMember>,
}

impl Project {
    /// The resolved group owner id — `owner_id` when set (post-transfer),
    /// otherwise the creator `created_by`. The owner is a permanent group
    /// member; every surface that folds it into the member/participant set
    /// reads through this so transfer is reflected everywhere at once.
    pub fn owner(&self) -> &str {
        self.owner_id.as_deref().unwrap_or(&self.created_by)
    }

    /// Whether `instance_id` is a member of this project.
    ///
    /// The single source of truth for the membership predicate. The creator /
    /// owner is always in `members` (seeded at project creation), so "owner or
    /// member" folds into this one check. Every gate that asks "is this actor a
    /// member" reads through here — the store's assignee gate
    /// (`PmTree::ensure_assignee_is_member`) and the MCP self-claim authorization
    /// alike — so G1-b does not grow a second, drift-prone definition (design 32
    /// §2 principle 5: one authorization model, many faces).
    pub fn has_member(&self, instance_id: &str) -> bool {
        self.members.iter().any(|m| m.instance_id == instance_id)
    }

    /// Whether `actor` may perform a **governance** action on this project
    /// (invite or evict members, transfer ownership, edit project fields).
    ///
    /// Single source of truth for the rule: the REST surface
    /// (`api::projects::require_governance`) and the MCP surface
    /// (`pm_add_project_member`) both fold into this, so the two faces can
    /// never grow into two authorization models (design 32 §2 principle 5).
    ///
    /// [`LOCAL_ACTOR`] is the localhost Desktop identity and is always
    /// allowed; `is_admin` carries the ADR-076 admin flag, which the MCP
    /// surface never sets — an agent is not an admin.
    pub fn can_govern(&self, actor: &str, is_admin: bool) -> bool {
        actor == LOCAL_ACTOR || is_admin || actor == self.owner()
    }

    /// Whether `actor` may **see** this project at all.
    ///
    /// The list is the Desktop's whole discovery surface: a caller who is not
    /// a member used to be handed every project on the machine, and opening
    /// one showed nothing but "Bot instance not found" rows — those agents
    /// belong to other people and are invisible to this caller. Visibility is
    /// therefore membership, evaluated through the same predicate the rest of
    /// PM authorizes with ([`Self::has_member`], which already folds in the
    /// owner).
    ///
    /// [`LOCAL_ACTOR`] (the single-user localhost Desktop) and admins keep
    /// seeing everything: there is no second person to hide from. An actor the
    /// caller could not resolve (`"unknown"`, see `api::caller`) is nobody and
    /// sees nothing — the same fail-closed reading `can_govern` takes, and
    /// deliberately unlike `MemberKind::from_actor`, which folds a missing
    /// actor into the human bucket for *recording* a membership.
    pub fn is_visible_to(&self, actor: &str, is_admin: bool) -> bool {
        actor == LOCAL_ACTOR || is_admin || self.has_member(actor)
    }
}

/// `POST /api/pm/projects/:pid/members` 请求体。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddProjectMember {
    /// Agent 实例 ID（UUID，ADR-073）或 User ID（ADR-076，按 `kind` 解释）。
    /// `kind: "agent"` 时添加前由 API 层按
    /// `AgentDirectory::agent_exists` 校验存在性。
    pub instance_id: String,
    /// 身份类型。`#[serde(default)]` = `Agent` → 旧客户端不发 `kind` 时
    /// 行为与既有契约完全一致（零破坏）。
    #[serde(default)]
    pub kind: MemberKind,
}

/// `POST /api/pm/projects` 请求体。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateProject {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub metadata: IndexMap<String, serde_json::Value>,
}

/// `PATCH /api/pm/projects/:pid` 请求体。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateProject {
    pub title: Option<String>,
    pub description: Option<String>,
    pub status: Option<ProjectStatus>,
    pub metadata: Option<IndexMap<String, serde_json::Value>>,
}

// ────────────────────────────────────────────────────────────────────────────
// Entity: Workflow (peer of Project — design 36)
// ────────────────────────────────────────────────────────────────────────────

/// Workflow lifecycle status. Only [`WorkflowStatus::Active`] opens a new Run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowStatus {
    Draft,
    Active,
    Paused,
    Archived,
}

/// How often a workflow opens a new Run after `start_at`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowPeriod {
    Once,
    Hourly,
    Daily,
    Weekly,
}

/// Schedule projection stored on the workflow (scanner writes `next_run_at`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowSchedule {
    pub start_at: DateTime<Utc>,
    pub period: WorkflowPeriod,
    #[serde(default)]
    pub next_run_at: Option<DateTime<Utc>>,
}

impl WorkflowSchedule {
    /// Fill `next_run_at` from `start_at` when the client omitted it (create/update).
    pub fn ensure_next_run_at(&mut self) {
        if self.next_run_at.is_none() {
            self.next_run_at = Some(self.start_at);
        }
    }

    /// Advance `next_run_at` by one period from the due instant (design 36 §4.1).
    /// `Once` leaves the value alone — the scanner pauses the workflow instead.
    pub fn advance_next_run_at(&mut self, due_at: DateTime<Utc>) {
        self.next_run_at = Some(match self.period {
            WorkflowPeriod::Once => due_at,
            WorkflowPeriod::Hourly => due_at + chrono::Duration::hours(1),
            WorkflowPeriod::Daily => due_at + chrono::Duration::days(1),
            WorkflowPeriod::Weekly => due_at + chrono::Duration::weeks(1),
        });
    }
}

/// Whether a workflow instance node auto-accepts or waits for a human.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeApproval {
    #[default]
    Auto,
    Human,
}

/// One canvas node on a workflow (deep-copied from a template at drag time).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowInstanceNode {
    pub id: String,
    #[serde(default)]
    pub template_id: Option<NodeTemplateId>,
    pub x: f64,
    pub y: f64,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(rename = "type")]
    pub task_type: TaskType,
    #[serde(default = "default_priority")]
    pub priority: Priority,
    #[serde(default)]
    pub assignee: Option<String>,
    #[serde(default)]
    pub approval: NodeApproval,
}

/// Directed edge between two instance nodes on the same workflow.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowEdge {
    pub id: String,
    pub from: String,
    pub to: String,
}

/// Workflow graph: instance nodes + edges only (no shared templates).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowDefinition {
    #[serde(default)]
    pub nodes: Vec<WorkflowInstanceNode>,
    #[serde(default)]
    pub edges: Vec<WorkflowEdge>,
}

/// Partial update of **one** instance node — the field set the canvas editor
/// can change without replacing the node (design 36 §7.3).
///
/// Three-state like every other clearable field in this crate: absent = leave
/// alone, `null` = clear (`assignee` / `template_id` only), a value =
/// overwrite. `x` / `y` are the canvas position — carrying them here is what
/// lets an agent move a node the same way a drag does.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodePatch {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(rename = "type", default)]
    pub task_type: Option<TaskType>,
    #[serde(default)]
    pub priority: Option<Priority>,
    #[serde(default, deserialize_with = "deserialize_clearable")]
    pub assignee: Option<Option<String>>,
    #[serde(default)]
    pub approval: Option<NodeApproval>,
    /// Unlink from the template (the node keeps its copied fields).
    #[serde(default, deserialize_with = "deserialize_clearable")]
    pub template_id: Option<Option<NodeTemplateId>>,
    #[serde(default)]
    pub x: Option<f64>,
    #[serde(default)]
    pub y: Option<f64>,
}

/// One incremental edit of a workflow canvas.
///
/// **Why an edit enum instead of "read the definition, mutate it, write it
/// back"**: the write-back path is [`PmStore::replace_workflow_definition`],
/// which replaces the whole graph. Two concurrent edits (an agent issuing
/// parallel tool calls is the normal case, not the exotic one) would silently
/// lose one of them — last writer wins, no error, and the caller believes both
/// landed. The store therefore applies an edit inside a single locked
/// load → mutate → save, so the read and the write cannot be split.
///
/// Node / edge ids arrive here already minted (`n-…` / `e-…`): id generation
/// is a business decision that belongs to the layer that returns the id to the
/// caller, not to the storage layer.
#[derive(Debug, Clone)]
pub enum DefinitionEdit {
    AddNode(WorkflowInstanceNode),
    UpdateNode {
        node_id: String,
        patch: NodePatch,
    },
    /// Removing a node removes every edge incident to it — a dangling edge is
    /// not a valid graph (design 36 §2.3).
    DeleteNode {
        node_id: String,
    },
    AddEdge(WorkflowEdge),
    DeleteEdge {
        edge_id: String,
    },
}

/// Workflow member — same shape as a project member (design 36 §2.2).
pub type WorkflowMember = ProjectMember;

/// Workflow metadata (peer of [`Project`]).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workflow {
    pub id: WorkflowId,
    pub title: String,
    #[serde(default)]
    pub description: String,
    pub status: WorkflowStatus,
    pub created_by: String,
    #[serde(default)]
    pub owner_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub metadata: IndexMap<String, serde_json::Value>,
    #[serde(default)]
    pub members: Vec<WorkflowMember>,
    #[serde(default)]
    pub schedule: Option<WorkflowSchedule>,
    #[serde(default)]
    pub definition: WorkflowDefinition,
    /// Derived document-library path; rename does not move it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub doc_path: Option<String>,
}

impl Workflow {
    pub fn owner(&self) -> &str {
        self.owner_id.as_deref().unwrap_or(&self.created_by)
    }

    pub fn has_member(&self, instance_id: &str) -> bool {
        self.members.iter().any(|m| m.instance_id == instance_id)
    }

    pub fn can_govern(&self, actor: &str, is_admin: bool) -> bool {
        actor == LOCAL_ACTOR || is_admin || actor == self.owner()
    }

    /// Same rule as [`Project::is_visible_to`] — the workflow list is the peer
    /// discovery surface of the project list, so the two must not answer a
    /// different question about who may see what.
    pub fn is_visible_to(&self, actor: &str, is_admin: bool) -> bool {
        actor == LOCAL_ACTOR || is_admin || self.has_member(actor)
    }
}

/// `POST /api/pm/workflows/:wid/members` body.
pub type AddWorkflowMember = AddProjectMember;

/// `POST /api/pm/workflows` body.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateWorkflow {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub metadata: IndexMap<String, serde_json::Value>,
    #[serde(default)]
    pub schedule: Option<WorkflowSchedule>,
}

/// `PATCH /api/pm/workflows/:wid` body.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateWorkflow {
    pub title: Option<String>,
    pub description: Option<String>,
    pub status: Option<WorkflowStatus>,
    pub metadata: Option<IndexMap<String, serde_json::Value>>,
    /// Tri-state like [`UpdateTask::assignee`]: omit = leave unchanged,
    /// `null` = clear (manual-only / no period scanner), value = set.
    #[serde(default, deserialize_with = "deserialize_clearable")]
    pub schedule: Option<Option<WorkflowSchedule>>,
    pub definition: Option<WorkflowDefinition>,
    pub doc_path: Option<String>,
}

/// Per-workflow tallies (M1 may return zeros until runs exist).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowCounts {
    pub workflow_id: WorkflowId,
    pub total: usize,
    pub submitted: usize,
}

// ────────────────────────────────────────────────────────────────────────────
// Entity: NodeTemplate (shared node library — design 36 §2.1)
// ────────────────────────────────────────────────────────────────────────────

/// Shared node-library blueprint (cross-workflow).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeTemplate {
    pub id: NodeTemplateId,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(rename = "type")]
    pub task_type: TaskType,
    #[serde(default = "default_priority")]
    pub priority: Priority,
    #[serde(default)]
    pub default_assignee: Option<String>,
    #[serde(default)]
    pub approval: NodeApproval,
    #[serde(default)]
    pub due_offset_sec: Option<i64>,
    pub created_by: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// `POST /api/pm/node-templates` body.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateNodeTemplate {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(rename = "type", default = "default_task_type")]
    pub task_type: TaskType,
    #[serde(default = "default_priority")]
    pub priority: Priority,
    #[serde(default)]
    pub default_assignee: Option<String>,
    #[serde(default)]
    pub approval: NodeApproval,
    #[serde(default)]
    pub due_offset_sec: Option<i64>,
}

/// `PATCH /api/pm/node-templates/:id` body.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateNodeTemplate {
    pub title: Option<String>,
    pub description: Option<String>,
    #[serde(rename = "type")]
    pub task_type: Option<TaskType>,
    pub priority: Option<Priority>,
    #[serde(default, deserialize_with = "deserialize_clearable")]
    pub default_assignee: Option<Option<String>>,
    pub approval: Option<NodeApproval>,
    #[serde(default, deserialize_with = "deserialize_clearable")]
    pub due_offset_sec: Option<Option<i64>>,
}

// ────────────────────────────────────────────────────────────────────────────
// Entity: WorkflowRun (run envelope — design 36 §2.4; CRUD later in M3)
// ────────────────────────────────────────────────────────────────────────────

/// Status of one scheduled or manual workflow run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkflowRunStatus {
    Running,
    Succeeded,
    Failed,
    Cancelled,
    Skipped,
}

/// One execution of a workflow definition (envelope, not a node).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkflowRun {
    pub id: WorkflowRunId,
    pub workflow_id: WorkflowId,
    pub status: WorkflowRunStatus,
    pub scheduled_for: DateTime<Utc>,
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub finished_at: Option<DateTime<Utc>>,
    pub definition_snapshot: WorkflowDefinition,
    /// Instance node id (`n-…`) → Task id for this run.
    #[serde(default)]
    pub node_task_map: IndexMap<String, TaskId>,
    /// Why a period tick inserted `skipped` instead of materialising tasks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub skip_reason: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// Per-task status chip for a run detail (design 36 §5.4).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowRunTaskSummary {
    pub node_id: String,
    pub task_id: TaskId,
    pub title: String,
    pub status: TaskStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub assignee: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_at: Option<DateTime<Utc>>,
}

/// `GET /workflows/{wid}/runs/{rid}` body: envelope + live task summaries.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkflowRunDetail {
    #[serde(flatten)]
    pub run: WorkflowRun,
    pub tasks: Vec<WorkflowRunTaskSummary>,
}

// ────────────────────────────────────────────────────────────────────────────
// 实体：Task
// ────────────────────────────────────────────────────────────────────────────

/// 任务实体（持久化在 `{project_dir}/tasks/.../{task_id}/task.json`）。
///
/// **关键**：不含 `parent_id` / `subtask_ids` / `subtask_count`，因为物理嵌套即权威。
///
/// Ownership is mutually exclusive (design 36 §2.5): either `project_id` is
/// set (classic project task) or both `workflow_id` and `run_id` are set
/// (materialised workflow-run task). Legacy rows only carry `project_id`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Task {
    // `doc_refs` was added to `TaskResult` (plan §7 G4) with
    // `serde(default)`: a pre-G4 `task.json` deserializes unchanged, and the
    // store's write path re-emits the field. The round-trip test in
    // `tests/g4_store.rs` is the gate that keeps this exemption honest.
    pub id: TaskId,
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    #[serde(default)]
    pub workflow_id: Option<WorkflowId>,
    #[serde(default)]
    pub run_id: Option<WorkflowRunId>,
    #[serde(default)]
    pub definition_node_id: Option<String>,
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(rename = "type")]
    pub task_type: TaskType,
    pub status: TaskStatus,
    #[serde(default = "default_review")]
    pub review_status: ReviewStatus,
    #[serde(default = "default_priority")]
    pub priority: Priority,
    /// 责任人：`human` 或 `agent_instance_id`（UUID，ADR-073 §1.3 不变量 1）。
    ///
    /// 解析为名字时，由调用方按 `instance_id` 查 agent directory 的 `meta.name`
    /// （实例名，ADR-111）；`meta.package_name` 是包名，两者不可互相 fallback。
    #[serde(default)]
    pub assignee: Option<String>,
    /// 审批人：`user_id`（人类账号 —— `MemberKind::User`，ADR-076 §决策 11）。
    ///
    /// `None` = **跟随容器 owner**（`Project::owner()` / `Workflow::owner()`），
    /// 这条默认值刻意**不物化**：把 owner 抄进每个任务，一次所有权转让就会
    /// 留下整批还指向旧 owner 的任务。`Some(id)` 才是显式指定，且必须是容器
    /// 的**人类**成员 —— 由 store 写路径强制（REST + MCP 共用同一条写路径）。
    ///
    /// 生效值（`reviewer_id` ?? 容器 owner）只有一处实现：
    /// [`crate::reviewer::effective`]；API 响应层把它作为派生字段
    /// [`TaskResponse::reviewer`] 返回，前端不再自己算一遍。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewer_id: Option<String>,
    /// 截止时间（可选）。
    #[serde(default)]
    pub due_at: Option<DateTime<Utc>>,
    /// 开始时间：派发扫描器**只在 `start_at <= now`** 时才向 assignee 推送
    /// intent。`None` = **未排期 = 不派发**（fail-closed）。创建时没给则缺省
    /// 填 `now`（见 `create_task_as`），所以 null 只可能是有人显式取消了排期。
    #[serde(default)]
    pub start_at: Option<DateTime<Utc>>,
    /// Idempotence marker for dispatch: written by the scanner after a
    /// successful delivery (design 27 §5.4 revision: the trigger moved from
    /// "assignment event" to "start_at reached", single trigger source).
    /// Cleared when the task leaves `pending`, so a rollback re-dispatches.
    #[serde(default)]
    pub dispatched_at: Option<DateTime<Utc>>,
    /// The dispatch generation's identity — the `message_id` the Gateway
    /// stamps on the dispatch chat row and the mailbox entry. The scanner
    /// persists it *before* the first delivery attempt (crash-safe) and
    /// replays it on every retry: both the chat store and the mailbox
    /// dedupe on it, so a failing retry loop can neither pile up
    /// duplicate rows nor re-burn the conversation's request budget.
    /// Cleared together with `dispatched_at` on a status transition or a
    /// reassignment — a new generation gets a fresh identity.
    #[serde(default)]
    pub dispatch_message_id: Option<String>,
    /// Consecutive dispatch failures within the current generation.
    /// Persisted so a PM restart cannot re-arm the bounded backoff (the
    /// in-process-only counter was the known ceiling in the scanner's
    /// `ponytail:` note); cleared with the generation.
    #[serde(default)]
    pub dispatch_attempts: u32,
    /// Last dispatch failure reason. Kept on the task record so "task
    /// never dispatched" is a visible condition on the task surface
    /// (REST / MCP / UI) instead of a scanner-only log line; cleared on a
    /// successful dispatch and with the generation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_error: Option<String>,
    /// 前置依赖（跨树/跨项目皆可）。
    ///
    /// **派生字段** `is_blocked` / `blocked_by` 在 API 响应层计算，**不**写入此结构。
    #[serde(default)]
    pub depends_on: Vec<Dependency>,
    /// The upstream versions this task started from (ADR-125 D8), written at
    /// claim. `serde(default)`: tasks claimed before ADR-125 stay readable and
    /// simply carry no evidence.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consumed_inputs: Vec<InputSnapshot>,
    /// Set by the rejection cascade when an upstream this task rests on was
    /// rejected (ADR-125 D9). Visible on every surface — a silent staleness is
    /// the failure mode this field exists to prevent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub basis_invalid: Option<BasisInvalid>,
    /// 附件元数据列表（**二进制不入此结构**，实际文件在 `attachments/{att_id}/` 下）。
    #[serde(default)]
    pub attachments: Vec<AttachmentMeta>,
    /// Agent 提交的结果（submit 时写入）。
    #[serde(default)]
    pub result: Option<TaskResult>,
    pub created_by: String,
    /// Execution session that called `pm_create_task` (Runtime → `X-MCP-Session`).
    /// Used by the reject receipt so the creating bot's planning turn learns
    /// the human's decision. Absent for human-created tasks and for tasks
    /// created before this field existed (`serde(default)` — props JSON, no
    /// schema migration).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_session_id: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(default)]
    pub claimed_at: Option<DateTime<Utc>>,
    #[serde(default)]
    pub submitted_at: Option<DateTime<Utc>>,
}

impl Task {
    /// End the current dispatch generation. Every path that clears
    /// `dispatched_at` (status transition, reassignment, claim, review)
    /// must go through here so the generation identity can never
    /// outlive the generation it belongs to — a stale id would make the
    /// next dispatch dedupe against the previous generation's chat row.
    pub fn clear_dispatch_generation(&mut self) {
        self.dispatched_at = None;
        self.dispatch_message_id = None;
        self.dispatch_attempts = 0;
        self.dispatch_error = None;
    }
}

fn default_review() -> ReviewStatus {
    ReviewStatus::NotRequired
}

fn default_priority() -> Priority {
    Priority::Normal
}

/// 任务优先级。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Low,
    #[default]
    Normal,
    High,
    Urgent,
}

impl DependencyKind {
    /// serde 表示的同一串（`blocks` / `relates` / `duplicates`）。错误信息里必须
    /// 用**调用方写的那串**，否则它看到 `Relates` 会以为自己写错了拼写。
    pub fn wire_name(self) -> &'static str {
        match self {
            DependencyKind::Blocks => "blocks",
            DependencyKind::Relates => "relates",
            DependencyKind::Duplicates => "duplicates",
        }
    }
}

/// 依赖声明。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Dependency {
    pub task_id: TaskId,
    /// 语义只有一个（阻塞）。`#[serde(default)]` 让**省略 `kind` 就等于
    /// `blocks`** —— MCP schema 从第一天起就是这么写的（`default: "blocks"`），
    /// 但 Rust 侧没有缺省值，省略 kind 其实会反序列化失败。两边现在说同一句话。
    #[serde(default)]
    pub kind: DependencyKind,
    /// When this edge stops blocking (ADR-125 D1/D2).
    ///
    /// `#[serde(default)]` = [`DependencyGate::Submitted`]: rows written before
    /// ADR-125 (no field) are read as "unblock on submit", which is the
    /// decision itself, not a compatibility gap (ADR-125 D2).
    #[serde(default)]
    pub unblocks_on: DependencyGate,
}

/// The upstream version a consumer actually started from (ADR-125 D8).
///
/// Written at **claim** time for every `unblocks_on = submitted` upstream.
/// `submitted_at` is refreshed on each submit and therefore acts as the
/// submission generation: without it, "did this consumer read upstream v1 or
/// v2?" is unanswerable after a rework, and the only remedy is re-reviewing
/// the whole chain. It is evidence, not a gate: the gate reads live statuses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputSnapshot {
    pub task_id: TaskId,
    pub submitted_at: DateTime<Utc>,
}

/// Why a task's output is known to rest on an invalidated upstream (ADR-125 D9).
///
/// Set by the rejection cascade, never by an agent: an agent that could write
/// this field could exempt itself from the rework. Cleared when the task is
/// re-driven by the upstream's resubmission (D10) or when it is re-claimed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BasisInvalid {
    /// The upstream whose rejection invalidated this task's basis.
    pub upstream: TaskId,
    /// The upstream's `submitted_at` value the consumer had consumed; `None`
    /// when the consumer never claimed it (marked from `submitted`/`done`,
    /// where no snapshot exists). Reported so the reviewer can tell which
    /// version was thrown away.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumed_submitted_at: Option<DateTime<Utc>>,
    pub at: DateTime<Utc>,
}

/// Agent 提交结果。
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TaskResult {
    pub text: String,
    #[serde(default)]
    pub attachment_ids: Vec<AttachmentId>,
    /// Structured references to doc-library artifacts (plan §7 G4).
    ///
    /// Each entry is a doc id (`doc-…`) or a library path
    /// (`Projects/p-…/技术方案/x.md`) **validated by the doc service at
    /// submit time** (`POST /refs/validate`) — a ref that does not resolve
    /// fails the submission instead of being dropped, because the desktop
    /// panel renders every entry as a link and a dead link is indistinguishable
    /// from a deleted document. `serde(default)`: results written before G4
    /// deserialize unchanged, so old `task.json` files stay readable.
    #[serde(default)]
    pub doc_refs: Vec<String>,
    /// 提交者：`agent_instance_id`（UUID，ADR-073），由 `X-MCP-Actor` 注入。
    pub submitted_by: String,
    pub submitted_at: DateTime<Utc>,
}

/// 任务活动类型（[`TaskActivity`] 的条目类别）。
///
/// 只收录**协作面上需要被人读到**的事件：提交、审核结论、回复。
/// 状态机自身的流转（拖动改 status、claim、取消）由 `Task` 字段与
/// `updated_at` 表达，不进活动流——否则同一事实出现两个真源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActivityKind {
    /// Agent 提交结果（REST `submit` / MCP `pm_submit_task`）。
    Submitted,
    /// 人类审核通过（`text` 可为空）。
    Approved,
    /// 人类审核拒绝（`text` = 拒绝理由）。
    Rejected,
    /// 追加回复（人类回复 Agent 的提交，或 Agent 补充说明）。
    Comment,
}

/// 任务活动条目（append-only，持久化在 `{task_dir}/activity.json`）。
///
/// **为什么独立于 `task.json`**：`Task` 是可变记录（每次 PATCH 全量重写），
/// 活动是只追加事件流（随提交次数增长）。塞进 `task.json` 会让每次字段编辑
/// 重写全部历史，并让看板列表响应（`find_tasks` 序列化每个 `task.json`）
/// 跟着线性膨胀。
///
/// **与 `Task::result` 的关系**：`result` 保留为"最后一次提交"（MCP
/// `pm_get_task` 与 Mobile 的既有契约），与最新一条 `Submitted` 在同一次
/// 写入中落盘，二者不可能漂移。历史全量以本结构为准。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskActivity {
    pub id: ActivityId,
    pub kind: ActivityKind,
    /// 身份：agent instance_id（UUID，ADR-073）或人类 user id（ADR-076，
    /// 含遗留常量 `human`）。
    pub actor: String,
    /// 身份类型。前端据此决定去 agent 目录还是登录账号解析显示名
    /// （与 [`ProjectMember::kind`] 同一套判别）。
    pub actor_kind: MemberKind,
    /// 正文：提交文本 / 拒绝理由 / 回复内容。审核通过可以只有结论没有正文。
    #[serde(default)]
    pub text: String,
    /// 提交引用的附件（仅 `Submitted` 有意义）。
    #[serde(default)]
    pub attachment_ids: Vec<AttachmentId>,
    /// 提交引用的文档库产物（仅 `Submitted` 有意义，plan §7 G4）。与
    /// [`TaskResult::doc_refs`] 同源：由 [`TaskActivity::submitted`] 从同一次
    /// 提交派生，两者不可能漂移。`serde(default)` 保证存量 activity 可读。
    #[serde(default)]
    pub doc_refs: Vec<String>,
    pub created_at: DateTime<Utc>,
}

impl TaskActivity {
    /// 构造一条活动记录（`actor_kind` 由 `actor` 推断，ADR-076 §决策 10/11）。
    pub fn new(kind: ActivityKind, actor: &str, text: impl Into<String>) -> Self {
        Self {
            id: ActivityId::generate(),
            kind,
            actor: actor.to_string(),
            actor_kind: MemberKind::from_actor(actor),
            text: text.into(),
            attachment_ids: Vec::new(),
            doc_refs: Vec::new(),
            created_at: Utc::now(),
        }
    }

    /// 由提交结果派生 `Submitted` 活动条目。
    ///
    /// `Task::result`（最后一次提交）与历史里那条 `Submitted` 的字段来源
    /// 同一个 `TaskResult`，"两者一致"这个不变量因此有唯一构造点。
    pub fn submitted(result: &TaskResult) -> Self {
        Self {
            id: ActivityId::generate(),
            kind: ActivityKind::Submitted,
            actor: result.submitted_by.clone(),
            actor_kind: MemberKind::from_actor(&result.submitted_by),
            text: result.text.clone(),
            attachment_ids: result.attachment_ids.clone(),
            doc_refs: result.doc_refs.clone(),
            created_at: result.submitted_at,
        }
    }

    /// 历史遗留数据补种用的**确定性** ID（见
    /// [`crate::store::rules::seeded_activity`]：同一个 `result`
    /// 无论被读多少次，衍生的那条提交记录 ID 恒定，前端 key 因此稳定。
    pub fn seeded_id(task_id: &TaskId) -> ActivityId {
        ActivityId(format!("act-seed-{}", &task_id.as_str()[2..]))
    }
}

/// `POST /api/pm/projects/:pid/tasks` 请求体。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateTask {
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(rename = "type", default = "default_task_type")]
    pub task_type: TaskType,
    #[serde(default = "default_priority")]
    pub priority: Priority,
    /// 父任务 ID（**不**接受 `parent_id` 字段——只能通过显式端点设置）。
    #[serde(default)]
    pub parent_task_id: Option<TaskId>,
    #[serde(default)]
    pub depends_on: Vec<Dependency>,
    /// 可选：在创建时上传的附件 ID 列表（附件需先调用 multipart 上传获取 ID）。
    #[serde(default)]
    pub attachment_ids: Vec<AttachmentId>,
    /// 指派 Agent（设计 PM-04 / §6 `pm_create_task` 的 `assignee` 参数）。
    ///
    /// **ADR-073**：`assignee` 存 `agent_instance_id`（UUID），不是 `agent_id`（包 ID）。
    /// **联动指派**：非空 assignee 必须是该项目成员（`project.members`），
    /// 由 store 层统一强制（REST + MCP 共用同一写路径）。
    #[serde(default)]
    pub assignee: Option<String>,
    /// 审批人（可选）：人类账号 id。不填 = 跟随容器 owner（见
    /// [`Task::reviewer_id`]）。非空时由 store 校验"是容器的**人类**成员"，
    /// 与 `assignee` 走同一条写路径、同一套 REST/MCP 强制点。
    #[serde(default)]
    pub reviewer_id: Option<String>,
    /// 截止时间（可选；`pm_create_task` 的 `due` 参数）。
    #[serde(default)]
    pub due_at: Option<DateTime<Utc>>,
    /// 开始时间（可选）：到期才派发 intent 给 assignee agent；没给则缺省
    /// 填 `now`（= 立即）。
    #[serde(default)]
    pub start_at: Option<DateTime<Utc>>,
    /// Calling execution session (MCP `X-MCP-Session`). Not an LLM argument —
    /// the Runtime stamps it; REST / human creates leave it `None`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_session_id: Option<String>,
}

fn default_task_type() -> TaskType {
    TaskType::Task
}

/// 反序列化"可清空"的三态可选字段（`Option<Option<T>>`）：
///
/// | JSON | 反序列化结果 | 语义 |
/// |------|------------|------|
/// | 字段缺失 | `None` | 不修改 |
/// | `null` | `Some(None)` | 清空为 null |
/// | 值 `v` | `Some(Some(v))` | 设为 v |
///
/// **为什么需要自定义反序列化器**：serde 默认把 JSON `null` 解析为 `Option<T>`
/// 的外层 `None`，与字段缺失无法区分，导致 `UpdateTask.assignee` / `due_at`
/// 的"清空"分支永远无法通过 wire 触发（P1 遗留缺陷）。此 helper 通过
/// `deserialize_option` 的 `visit_none` 分支显式返回 `Some(None)` 修复之。
///
/// 用于 `#[serde(default, deserialize_with = "deserialize_clearable")]`。
pub fn deserialize_clearable<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    struct ClearableVisitor<T>(std::marker::PhantomData<T>);

    impl<'de, T: serde::de::DeserializeOwned> serde::de::Visitor<'de> for ClearableVisitor<T> {
        type Value = Option<Option<T>>;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("a nullable value (null clears the field)")
        }

        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(Some(None))
        }

        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(Some(None))
        }

        fn visit_some<D2>(self, d: D2) -> Result<Self::Value, D2::Error>
        where
            D2: serde::Deserializer<'de>,
        {
            T::deserialize(d).map(|t| Some(Some(t)))
        }
    }

    d.deserialize_option(ClearableVisitor(std::marker::PhantomData))
}

/// `PATCH /api/pm/tasks/:tid` 请求体（**所有字段皆可选**，未提供则不修改）。
#[derive(Debug, Clone, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct UpdateTask {
    pub title: Option<String>,
    pub description: Option<String>,
    #[serde(rename = "type")]
    pub task_type: Option<TaskType>,
    pub status: Option<TaskStatus>,
    pub priority: Option<Priority>,
    #[serde(default, deserialize_with = "deserialize_clearable")]
    pub assignee: Option<Option<String>>, // `null` 表示清空
    /// 审批人三态：缺字段 = 不修改，`null` = **恢复默认**（跟随容器 owner），
    /// 值 = 显式指定（必须是容器的人类成员，store 写路径强制）。
    #[serde(default, deserialize_with = "deserialize_clearable")]
    pub reviewer_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_clearable")]
    pub due_at: Option<Option<DateTime<Utc>>>,
    /// `null` 表示清空（清空 = **未排期 = 不派发**，等人类重新排期）。
    #[serde(default, deserialize_with = "deserialize_clearable")]
    pub start_at: Option<Option<DateTime<Utc>>>,
    pub depends_on: Option<Vec<Dependency>>,
}

/// `PATCH /api/pm/tasks/:tid/parent` 请求体。
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReparentTask {
    /// 新的父任务 ID。`None` 表示提升为项目根任务。
    pub new_parent: Option<TaskId>,
}

// ────────────────────────────────────────────────────────────────────────────
// 实体：Attachment
// ────────────────────────────────────────────────────────────────────────────

/// 附件元数据（持久化在 `task.json` 的 `attachments` 数组中）。
///
/// **二进制文件不放在此结构**，实际文件位于 `{task_dir}/attachments/{id}/original.{ext}`。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttachmentMeta {
    pub id: AttachmentId,
    pub filename: String,
    pub kind: AttachmentKind,
    pub content_type: String,
    pub size: u64,
    pub sha256: String,
    /// 相对 `task.json` 所在目录的路径（用于回放/恢复）。
    pub storage_path: String,
    /// 仅图片有缩略图。
    #[serde(default)]
    pub thumb_path: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    pub uploaded_by: String,
    pub uploaded_at: DateTime<Utc>,
}

// ────────────────────────────────────────────────────────────────────────────
// 查询过滤器
// ────────────────────────────────────────────────────────────────────────────

/// `GET /api/pm/tasks?...` 查询参数。
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskFilter {
    pub project_id: Option<ProjectId>,
    /// Scope to tasks materialised from one workflow (any run). Design 36 §6.
    #[serde(default)]
    pub workflow_id: Option<WorkflowId>,
    pub status: Option<TaskStatus>,
    pub assignee: Option<String>,
    /// 设为 `true` 仅返回被依赖阻塞的任务。
    #[serde(default)]
    pub only_blocked: bool,
    /// Sort field (default `created_at`). Time-based sorts (`CreatedAt`,
    /// `UpdatedAt`) return newest first; `DueAt`/`Priority` return the
    /// queue-first order (soonest / highest).
    #[serde(default)]
    pub sort: Option<TaskSort>,
    /// Review gate filter. Index field → narrowed before any disk read.
    #[serde(default)]
    pub review_status: Option<ReviewStatus>,
    /// Task kind filter. Index field, same reason as `review_status`.
    #[serde(default)]
    pub task_type: Option<TaskType>,
    /// Case-insensitive substring over the title. Index field, same reason.
    #[serde(default)]
    pub query: Option<String>,
    /// Direct-parent filter, matched against the physical tree (`dir_path`),
    /// so it also narrows before a disk read. `None` = do not care — an
    /// explicit JSON null from an LLM caller means "unfiltered", which is why
    /// "roots only" is the separate `only_roots` flag rather than a null here.
    #[serde(default)]
    pub parent_task_id: Option<TaskId>,
    /// Restrict to root tasks (no parent). Mutually exclusive with
    /// `parent_task_id`, enforced by the caller-facing layer, not here.
    #[serde(default)]
    pub only_roots: bool,
    /// Delta query (plan §7 G6): keep only tasks whose `updated_at` is at
    /// or after this instant — "what changed since my last read". Index
    /// field, so the sweep stays in memory. Inclusive of the boundary
    /// value: a caller that re-sends its own last-seen timestamp loses
    /// nothing, and a duplicate row is cheaper than a silently dropped
    /// task.
    ///
    /// Coverage is exactly "the task record was rewritten": field edits,
    /// status transitions, submit/review, attachment register/delete all
    /// bump `updated_at`. Two mutations deliberately do NOT, and are
    /// invisible to this filter: a reparent is a positional directory
    /// move (0-file-write by design — the task content is unchanged), and
    /// an activity comment appends to the sidecar `activity.json`, not to
    /// the task. Callers that must see those poll `pm_list_activity` or
    /// read the tree, not this window.
    #[serde(default)]
    pub updated_since: Option<DateTime<Utc>>,
    /// 一页多少条（不传 = `api::page::DEFAULT_LIST_PAGE`，封顶
    /// `api::page::MAX_LIST_PAGE`）。**没有"不传就是全量"这回事**：那正是
    /// 一次请求把 161 个任务 958 KB 整个拖过 relay 的入口。
    ///
    /// 收窄发生在派生字段**之前**（见 `store::task_query::refine`）：`respond()` 每条
    /// 任务都要 `compute_blocked_by` + 生效审批人，那才是整份列表最贵的一段。
    #[serde(default)]
    pub limit: Option<usize>,
    /// 跳过的条数（默认 0）。
    #[serde(default)]
    pub offset: usize,
    /// 列根分页（看板语义）：`limit`/`offset` 数的是**列根** —— 父任务不在本次
    /// 结果集里、或与本任务不同列的任务 —— 每个列根连带它在本结果集里的整棵
    /// 子树一起返回。子树不计入分页计数，也不会在别的页里再出现一次。
    ///
    /// 这是桌面看板 `boardStore.columnRoots` + `childrenOf` 那条派生规则的服务端
    /// 版本：切页以后子任务仍然跟着父卡（否则卡片上的子任务计数和展开都会变成 0）。
    #[serde(default)]
    pub with_subtasks: bool,
    /// 自由文本过滤（大小写不敏感的子串）：标题 / id / 描述 / 责任人。
    ///
    /// 与 `query` 的分工：`query` 是索引字段（只打标题，能先收窄再读盘），
    /// `q` 是桌面列表视图那个"搜什么都能命中的搜索框"的服务端形态 —— 它要
    /// 覆盖描述，就只能读完整行。前端不再自己 filter，这是它唯一的去处。
    #[serde(default)]
    pub q: Option<String>,
    /// 多选过滤（逗号分隔）。单个值仍走 `status` / `task_type` 等字段 ——
    /// 那几条是索引字段，先收窄再读盘，多选是它们的超集。
    #[serde(default)]
    pub statuses: Option<String>,
    #[serde(default)]
    pub priorities: Option<String>,
    #[serde(default)]
    pub task_types: Option<String>,
    /// 责任人白名单（逗号分隔）。字面量 `unassigned` = 认领人为空的任务。
    #[serde(default)]
    pub assignees: Option<String>,
    /// 排序方向。`None` 保留各排序键原本的方向（时间降序 / 队列升序）。
    #[serde(default)]
    pub order: Option<SortOrder>,
    /// 分组键：先按它排，再按 `sort` 排 —— 同一组因此连续，分页不会把一组
    /// 切到两页上。分组本身（画组头）仍是展示层的事。
    #[serde(default)]
    pub group_by: Option<TaskSort>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortOrder {
    Asc,
    Desc,
}

/// 排序键。前半是 store 侧（`find_tasks` 直接实现），后半是桌面列表视图的
/// 任意列排序 —— 它们在 `store::task_query::refine` 里对结果集统一排序，REST 与
/// MCP 共用同一份语义。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskSort {
    #[default]
    CreatedAt,
    UpdatedAt,
    DueAt,
    Priority,
    Title,
    Description,
    Id,
    Status,
    Assignee,
    TaskType,
    Origin,
    ReviewStatus,
    StartAt,
    CreatedBy,
    SubmittedAt,
    Dispatch,
    Depends,
    Attachments,
    Blocked,
    Parent,
    Children,
}

impl TaskFilter {
    /// 拒绝"跨项目且不收窄"的那一句话。两个入口（MCP `pm_list_tasks` 与
    /// REST `GET /api/pm/tasks`）共用它 —— 同一个 store 查询，同一套契约，
    /// 不允许一个口子拦住、另一个口子放行。
    pub const CROSS_PROJECT_NEEDS_NARROWING: &'static str = "cross-project task list needs at least one narrowing filter (project_id / workflow_id / status / assignee / review_status / type / query / parent_task_id / only_roots / only_blocked / updated_since)";

    /// 是否至少有一个"收窄"条件（`project_id` / `workflow_id` 不算：它们本身就是作用域、
    /// 不是收窄）。没有收窄条件的跨项目查询 = 把整库任务扫一遍再全量返回，
    /// 对 agent 是上下文炸弹，对 Desktop 是一个几十 MB 的响应。
    pub fn is_narrowed(&self) -> bool {
        self.status.is_some()
            || self.assignee.is_some()
            || self.review_status.is_some()
            || self.task_type.is_some()
            || self.query.is_some()
            || self.parent_task_id.is_some()
            || self.only_roots
            || self.only_blocked
            // G6：增量窗口自己就是一个收窄条件 —— "X 之后改动的所有任务"
            // 正是跨项目问的那个问题。
            || self.updated_since.is_some()
    }

    /// True when the filter already scopes to a project or workflow container.
    pub fn has_container_scope(&self) -> bool {
        self.project_id.is_some() || self.workflow_id.is_some()
    }
}

// ────────────────────────────────────────────────────────────────────────────
// API 响应包装（响应层补充派生字段）
// ────────────────────────────────────────────────────────────────────────────

/// Per-project task tallies for the project list / navigation badge.
///
/// The desktop home screen needs exactly two integers per project
/// (`total`, `submitted`). Before this existed it called
/// `GET /projects/{pid}/tasks` once per project and did
/// `tasks.length` / `tasks.filter(...)` client-side — a 503 KB payload and
/// ~160 file opens for the biggest project, to render two numbers.
///
/// Computed with one grouped SQL query, so it never materialises full task
/// entities or opens per-task files.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectCounts {
    pub project_id: ProjectId,
    /// All tasks in the project, any status.
    pub total: usize,
    /// Tasks currently in `submitted` (awaiting review).
    pub submitted: usize,
    /// Per-status tallies. The mobile board's status tabs show a count per
    /// chip; with a paged task list that number can no longer be counted from
    /// the rows the client happens to hold, and this endpoint already walks
    /// every task for `total`/`submitted` — one extra increment per row.
    pub by_status: std::collections::HashMap<TaskStatus, usize>,
}

/// 任务完整响应（包含派生字段）。
///
/// 序列化时附带 `is_blocked` / `blocked_by` / `depth` / `parent_id`，
/// 便于前端展示与重建看板树，但不写入 `task.json`。
#[derive(Debug, Clone, Serialize)]
pub struct TaskResponse {
    #[serde(flatten)]
    pub task: Task,
    /// 当前是否被依赖阻塞。
    #[serde(skip_serializing_if = "is_false")]
    pub is_blocked: bool,
    /// 阻塞本任务的任务 ID 列表（仅 kind=Blocks 的依赖）。
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub blocked_by: Vec<TaskId>,
    /// 物理深度（根=0）。
    pub depth: u8,
    /// 父任务 ID（由物理目录位置推导，根任务为 `null`）。
    ///
    /// **P2 新增**：列表接口返回此字段，前端可一次拉取重建看板树，
    /// 无需逐个调用 `/tasks/:tid/children`。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<TaskId>,
    /// 生效审批人 = `reviewer_id` ?? 容器 owner（[`crate::reviewer::effective`]）。
    ///
    /// 派生字段：存储里只有"显式覆盖"，这里的值随 owner 转让自动变。前端
    /// 只渲染它、不再自己算一遍 —— 两处实现必然在"owner 是 agent"这类边界
    /// 上各说各话。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reviewer: Option<String>,
}

fn is_false(b: &bool) -> bool {
    !*b
}

// ────────────────────────────────────────────────────────────────────────────
// 单元测试
// ────────────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_generation_has_prefix() {
        let pid = ProjectId::generate();
        assert!(pid.as_str().starts_with("p-"));
        assert!(pid.as_str().len() >= 10);

        let tid = TaskId::generate();
        assert!(tid.as_str().starts_with("t-"));

        let aid = AttachmentId::generate();
        assert!(aid.as_str().starts_with("att-"));

        let wid = WorkflowId::generate();
        assert!(wid.as_str().starts_with("w-"));
        let rid = WorkflowRunId::generate();
        assert!(rid.as_str().starts_with("wr-"));
        let tpl = NodeTemplateId::generate();
        assert!(tpl.as_str().starts_with("tpl-"));
    }

    /// ADR-076 §决策 11：`POST /members` 请求体的 `kind` 字段——旧客户端
    /// 不发时缺省为 Agent（零破坏），发 `"user"` 时解析为人类账号。
    #[test]
    fn add_project_member_kind_defaults_to_agent() {
        let legacy: AddProjectMember =
            serde_json::from_str(r#"{"instance_id":"21a727ee-d2ac-4d7a-9bb1-a846cb34cf3c"}"#)
                .expect("legacy body without kind");
        assert_eq!(legacy.kind, MemberKind::Agent);

        let with_user: AddProjectMember = serde_json::from_str(
            r#"{"instance_id":"21a727ee-d2ac-4d7a-9bb1-a846cb34cf3c","kind":"user"}"#,
        )
        .expect("body with kind=user");
        assert_eq!(with_user.kind, MemberKind::User);
    }

    /// 依赖只有一种语义：**说不说 kind，都是 `blocks`**。
    ///
    /// MCP schema 从第一天起就写着 `default: "blocks"`，而 Rust 侧既没有
    /// `serde(default)` 也没有 `Default` 实现 —— 省略 `kind` 其实会**解析失败**，
    /// 两边说的不是同一句话。这条把承诺钉在类型上。
    #[test]
    fn dependency_kind_defaults_to_blocks() {
        let omitted: Dependency = serde_json::from_str(r#"{"task_id":"t-abc123"}"#)
            .expect("a dependency body without `kind` must parse");
        assert_eq!(omitted.kind, DependencyKind::Blocks);
        assert_eq!(omitted.kind.wire_name(), "blocks");
    }

    /// 存量 `relates` / `duplicates` 必须**读得懂**：迁移是在启动时跑的，而一行
    /// 读不出来的 `props` 会让 `load_task` 直接失败 —— 那等于迁移把卡锁死了。
    /// 写入侧拒绝它们（`store::rules::normalize_dependencies`），读侧宽容。
    #[test]
    fn legacy_dependency_kinds_still_deserialize() {
        for (json, expected) in [
            (
                r#"{"task_id":"t-abc123","kind":"relates"}"#,
                DependencyKind::Relates,
            ),
            (
                r#"{"task_id":"t-abc123","kind":"duplicates"}"#,
                DependencyKind::Duplicates,
            ),
        ] {
            let dep: Dependency = serde_json::from_str(json).expect("legacy kind must parse");
            assert_eq!(dep.kind, expected);
        }
    }

    #[test]
    fn id_parse_validates_format() {
        assert!(ProjectId::parse("p-abc123").is_ok());
        assert!(ProjectId::parse("p-").is_err()); // too short
        assert!(ProjectId::parse("p-abc/def").is_err()); // invalid char
        assert!(ProjectId::parse("x-abc").is_err()); // wrong prefix
        assert!(ProjectId::parse(&format!("p-{}", "x".repeat(70))).is_err()); // too long
    }

    /// PATCH workflow `schedule` is clearable: omit / null / value.
    #[test]
    fn update_workflow_schedule_tri_state() {
        let omit: UpdateWorkflow = serde_json::from_str(r#"{"status":"active"}"#).unwrap();
        assert_eq!(omit.schedule, None);

        let clear: UpdateWorkflow = serde_json::from_str(r#"{"schedule":null}"#).unwrap();
        assert_eq!(clear.schedule, Some(None));

        let set: UpdateWorkflow = serde_json::from_str(
            r#"{"schedule":{"start_at":"2026-01-01T00:00:00Z","period":"daily"}}"#,
        )
        .unwrap();
        assert!(matches!(
            set.schedule,
            Some(Some(WorkflowSchedule {
                period: WorkflowPeriod::Daily,
                ..
            }))
        ));
    }

    #[test]
    fn task_roundtrip_json_excludes_derived_fields() {
        let task = Task {
            id: TaskId::generate(),
            project_id: Some(ProjectId::generate()),
            workflow_id: None,
            run_id: None,
            definition_node_id: None,
            title: "test".to_string(),
            description: "".to_string(),
            task_type: TaskType::Task,
            status: TaskStatus::Pending,
            review_status: ReviewStatus::NotRequired,
            priority: Priority::Normal,
            assignee: None,
            reviewer_id: None,
            due_at: None,
            start_at: None,
            dispatched_at: None,
            dispatch_message_id: None,
            dispatch_attempts: 0,
            dispatch_error: None,
            depends_on: vec![],
            consumed_inputs: vec![],
            basis_invalid: None,
            attachments: vec![],
            result: None,
            created_by: "human".to_string(),
            source_session_id: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            claimed_at: None,
            submitted_at: None,
        };
        let json = serde_json::to_string(&task).unwrap();
        let parsed: Task = serde_json::from_str(&json).unwrap();
        assert_eq!(task.id, parsed.id);
        assert_eq!(task.project_id, parsed.project_id);
        // 确认关键字段不存在（冗余字段验证）
        assert!(!json.contains("parent_id"));
        assert!(!json.contains("subtask_ids"));
        assert!(!json.contains("subtask_count"));
        assert!(
            !json.contains("source_session_id"),
            "None source_session_id must skip_serializing"
        );
    }

    /// Pre-workflow `task.json` (required `project_id`, no workflow fields)
    /// must still deserialize with the new optional ownership columns.
    #[test]
    fn legacy_task_json_deserializes_with_optional_ownership() {
        let legacy = r#"{
            "id":"t-abc12345",
            "project_id":"p-abc12345",
            "title":"old",
            "type":"task",
            "status":"pending",
            "created_by":"human",
            "created_at":"2020-01-01T00:00:00Z",
            "updated_at":"2020-01-01T00:00:00Z"
        }"#;
        let task: Task = serde_json::from_str(legacy).expect("legacy task json");
        assert_eq!(task.project_id.as_ref().unwrap().as_str(), "p-abc12345");
        assert!(task.workflow_id.is_none());
        assert!(task.run_id.is_none());
        assert!(task.definition_node_id.is_none());
    }

    #[test]
    fn checkpoint_requires_review() {
        assert!(TaskType::Checkpoint.requires_review());
        assert!(TaskType::Bug.requires_review());
        assert!(!TaskType::Task.requires_review());
        assert!(!TaskType::Milestone.requires_review());
    }
}

// ────────────────────────────────────────────────────────────────────────────
// 任务统计（工作台 Dashboard，P1）
// ────────────────────────────────────────────────────────────────────────────

/// 统计窗口。
///
/// 「周」「月」都以**调用方时区**的自然周（周一起）/ 自然月为准，而不是
/// 滚动 7 / 30 天：卡片上写的是「本周」，用户数的也是本周。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatsWindow {
    Week,
    Month,
    All,
}

impl StatsWindow {
    /// 窗口起点（本地日期）；`All` 无起点。
    pub fn start_day(self, today: chrono::NaiveDate) -> Option<chrono::NaiveDate> {
        use chrono::{Datelike, Duration};
        match self {
            StatsWindow::All => None,
            StatsWindow::Week => {
                let since_monday = i64::from(today.weekday().num_days_from_monday());
                Some(today - Duration::days(since_monday))
            }
            // `with_day(1)` 对任何有效日期都成立（每月都有 1 号）。
            StatsWindow::Month => today.with_day(1),
        }
    }

    /// `All` 的趋势按**月**分桶：一天一根柱子在"全部"里没有意义。
    pub fn buckets_by_month(self) -> bool {
        matches!(self, StatsWindow::All)
    }
}

/// 统计口径：这一批数字算的是"谁的任务"。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum StatsScope {
    /// 指派给某个 actor（人类账号 id 或 agent 实例 id）。
    Assignee(String),
    /// 一个项目下的全部任务。
    Project(ProjectId),
    /// 一条工作流下的全部任务（任意 run）。
    Workflow(WorkflowId),
}

impl StatsScope {
    /// 容器列名的**唯一定义处**。`StatsScope` 与 `ContainerGroup` 都引用它：
    /// 同一个列被两处硬编码时，改名只需漏一处就是「统计静默变成 0」。
    pub const PROJECT_COLUMN: &'static str = "project_id";
    pub const WORKFLOW_COLUMN: &'static str = "workflow_id";

    /// 唯一允许进 SQL `WHERE` 的列名 —— 白名单写在这里，store 只负责拼。
    ///
    /// 把列名放在数据模型而不是 store 里：否则"哪些口径存在"这件事会同时
    /// 成立于两处（枚举 + store 的 match），加一个口径就得改两次。
    pub fn column(&self) -> &'static str {
        match self {
            StatsScope::Assignee(_) => "assignee",
            StatsScope::Project(_) => Self::PROJECT_COLUMN,
            StatsScope::Workflow(_) => Self::WORKFLOW_COLUMN,
        }
    }

    pub fn id(&self) -> String {
        match self {
            StatsScope::Assignee(id) => id.clone(),
            StatsScope::Project(id) => id.to_string(),
            StatsScope::Workflow(id) => id.to_string(),
        }
    }
}

/// 一次统计请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStatsQuery {
    pub scope: StatsScope,
    pub window: StatsWindow,
    /// 调用方时区（分钟，东八区 = 480）。日期边界按它切，否则"本周"会错一天。
    #[serde(default)]
    pub tz_offset_minutes: i32,
}

/// 一个趋势桶（周/月窗口 = 一天；全部窗口 = 一个月）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsBucket {
    /// `YYYY-MM-DD`（按天）或 `YYYY-MM`（按月）。
    pub bucket: String,
    pub done: usize,
    pub submitted: usize,
    pub rejected: usize,
}

/// 窗口内汇总 + 此刻在途数。
///
/// **两种量不混**：`done/submitted/rejected` 是窗口内的完成情况（按
/// `updated_at` 归集），`open` 是此刻尚未结束的任务数 —— 它没有窗口，
/// 也不该被窗口裁掉。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatsTotals {
    pub done: usize,
    pub submitted: usize,
    pub rejected: usize,
    pub open: usize,
}

/// 窗口内的「完成情况」三个数。
///
/// **status → 字段的映射只写在这一处**（[`StatusCounts::fold`]）。两个出口
/// （单口径 `/stats` 与按容器分组的 `/stats/containers`）都走它：新增一个
/// "算作完成"的状态时，只改这里就两边同时生效 —— 两个 `match` 是这种表最
/// 常见的漂移点，而漂移的结果是两张卡上的数对不上。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatusCounts {
    pub done: usize,
    pub submitted: usize,
    pub rejected: usize,
}

impl StatusCounts {
    /// 把一行 `(status, count)` 折进来。`pending` / `in_progress` /
    /// `cancelled` 不构成"完成情况"：前两个由 `open` 那一句统计，`cancelled`
    /// 两边都不算（取消不是完成，也不是在途）。
    pub fn fold(&mut self, status: &str, count: usize) {
        match status {
            "done" => self.done += count,
            "submitted" => self.submitted += count,
            "rejected" => self.rejected += count,
            _ => {}
        }
    }
}

/// 按容器分组时的维度：项目还是工作流。
///
/// 与 [`StatsScope`] 分开而不是加两个变体：`StatsScope::Project(id)` 回答
/// "这个容器里有多少"，这里回答"每个容器各有多少" —— 前者带 id、后者不带，
/// 塞进同一个枚举会让 `scope_id` 变成"有时必填"，解析和校验都得跟着变形。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContainerGroup {
    Projects,
    Workflows,
}

impl ContainerGroup {
    /// 允许进 SQL 的容器列名 —— 引用 [`StatsScope`] 的常量，不重复字符串。
    pub fn column(self) -> &'static str {
        match self {
            ContainerGroup::Projects => StatsScope::PROJECT_COLUMN,
            ContainerGroup::Workflows => StatsScope::WORKFLOW_COLUMN,
        }
    }
}

/// 一次按容器分组的统计请求。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerStatsQuery {
    pub group: ContainerGroup,
    pub window: StatsWindow,
    /// 调用方时区（分钟，东八区 = 480）。
    #[serde(default)]
    pub tz_offset_minutes: i32,
}

/// 一个容器的窗口内统计。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerStatRow {
    pub container_id: String,
    /// 窗口内完成 / 提交 / 驳回（按 `updated_at` 归集）。
    pub done: usize,
    pub submitted: usize,
    pub rejected: usize,
    /// 此刻未结束的任务数（**没有窗口**，与 `/stats.totals.open` 同一口径）。
    pub open: usize,
}

/// `GET /stats/containers` 的响应体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContainerStats {
    pub group: ContainerGroup,
    pub window: StatsWindow,
    /// 窗口起点的本地日期（`YYYY-MM-DD`）；`All` 为 `None`。
    pub since: Option<String>,
    /// 按 `container_id` 升序，字典序稳定 —— 前端按自己的排序规则重排，但
    /// 不依赖服务端顺序时也要有一个确定的顺序可断言。
    pub containers: Vec<ContainerStatRow>,
}

/// `GET /stats` 的响应体。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStats {
    pub window: StatsWindow,
    /// 窗口起点的本地日期（`YYYY-MM-DD`）；`All` 为 `None`。
    pub since: Option<String>,
    pub totals: StatsTotals,
    pub buckets: Vec<StatsBucket>,
}

#[cfg(test)]
mod stats_tests {
    use super::*;
    use chrono::NaiveDate;

    fn day(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn week_starts_on_monday() {
        // 2026-03-05 是周四 → 本周从 03-02（周一）起。
        assert_eq!(
            StatsWindow::Week.start_day(day("2026-03-05")),
            Some(day("2026-03-02"))
        );
        // 周一自己是起点。
        assert_eq!(
            StatsWindow::Week.start_day(day("2026-03-02")),
            Some(day("2026-03-02"))
        );
        // 周日属于**上一个**周一那一周。
        assert_eq!(
            StatsWindow::Week.start_day(day("2026-03-08")),
            Some(day("2026-03-02"))
        );
    }

    #[test]
    fn month_starts_on_the_first() {
        assert_eq!(
            StatsWindow::Month.start_day(day("2026-03-31")),
            Some(day("2026-03-01"))
        );
    }

    /// 容器列名只在 `StatsScope` 上定义一次，分组维度引用它 —— 两处各写一个
    /// 字符串时，改名漏一处就是"统计静默变成 0"，没人会当场发现。
    #[test]
    fn the_grouped_columns_match_the_scope_columns() {
        assert_eq!(ContainerGroup::Projects.column(), "project_id");
        assert_eq!(ContainerGroup::Workflows.column(), "workflow_id");
        assert_eq!(
            ContainerGroup::Projects.column(),
            StatsScope::Project(ProjectId::parse("p-abc123").unwrap()).column()
        );
        assert_eq!(
            ContainerGroup::Workflows.column(),
            StatsScope::Workflow(WorkflowId::parse("w-abc123").unwrap()).column()
        );
    }

    /// status → 字段的映射只写一次：pending / in_progress / cancelled 都不算
    /// 完成情况（前两个由 in-flight 那句统计，cancelled 两边都不算）。
    #[test]
    fn status_counts_fold_only_the_completed_states() {
        let mut counts = StatusCounts::default();
        counts.fold("done", 2);
        counts.fold("submitted", 3);
        counts.fold("rejected", 1);
        counts.fold("pending", 9);
        counts.fold("in_progress", 9);
        counts.fold("cancelled", 9);
        assert_eq!(
            counts,
            StatusCounts {
                done: 2,
                submitted: 3,
                rejected: 1,
            }
        );
    }

    #[test]
    fn all_has_no_start() {
        assert_eq!(StatsWindow::All.start_day(day("2026-03-05")), None);
        assert!(StatsWindow::All.buckets_by_month());
        assert!(!StatsWindow::Week.buckets_by_month());
    }
}
