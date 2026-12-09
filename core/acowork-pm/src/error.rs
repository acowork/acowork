//! acowork-pm 统一错误类型。
//!
//! 所有 API handler / MCP tool 返回 `Result<T, PmError>`。
//! HTTP 层通过 `From<PmError> for axum::http::StatusCode` + JSON body 映射到 REST 状态码。
//!
//! 设计参考：[`docs/design/zh/21-pm-project-management.md`](../../docs/design/zh/21-pm-project-management.md) §5 错误码表。

use thiserror::Error;

/// PM 服务所有错误的统一枚举。
///
/// 实现原则：
/// - 每个错误变体携带**结构化上下文**（如 task_id），便于日志聚合与前端展示
/// - **不**实现 `Display` 的 `{}` 时打印敏感信息（task_id / path 都是非敏感的）
/// - HTTP 状态码映射见 [`http_status`] 方法
#[derive(Debug, Error)]
pub enum PmError {
    // ── 资源不存在 ────────────────────────────────────────────────────
    #[error("project not found: {0}")]
    ProjectNotFound(String),

    #[error("workflow not found: {0}")]
    WorkflowNotFound(String),

    #[error("node template not found: {0}")]
    NodeTemplateNotFound(String),

    #[error("workflow run not found: {0}")]
    WorkflowRunNotFound(String),

    #[error("task not found: {0}")]
    TaskNotFound(String),

    #[error("attachment not found: {0}")]
    AttachmentNotFound(String),

    #[error("project member not found: {0}")]
    MemberNotFound(String),

    // ── 输入校验 ──────────────────────────────────────────────────────
    #[error("invalid id: {0}")]
    InvalidId(String),

    /// The class word lives in `error_code()`; repeating it in `Display`
    /// produced `bad_request: bad request: ...` at every MCP boundary.
    #[error("{0}")]
    BadRequest(String),

    #[error("path traversal detected for id: {0}")]
    PathTraversal(String),

    #[error("reserved name cannot be used as task id: {0}")]
    ReservedId(String),

    /// 联动指派：非空 assignee 必须是该项目成员（`assignee ∈ project.members`）。
    #[error("assignee `{assignee}` is not a member of project {project_id}")]
    AssigneeNotProjectMember {
        assignee: String,
        project_id: String,
    },

    /// 收养/改派的存在性闸：新 assignee 必须存在于 Gateway Agent 目录
    /// （ADR-073 §9.1，与 `pm_create_task` 同一道闸）。G1-c 特意给了
    /// `assignee_not_project_member` 一个兄弟码：manifest 早已把两道闸分别
    /// 命名为 `assignee_not_found` / `assignee_not_project_member`，收养路径
    /// 必须让调用方**从错误码就能分辨**是"去邀请"还是"名字拼错"。
    #[error("assignee instance `{assignee}` not found in agent directory")]
    AssigneeNotFound { assignee: String },

    /// 作者身份：任务作者必须是项目 owner 或成员。任务的第一次投递是一句
    /// 项目群聊里的话（ADR-106 D15：派单以作者身份发言），没有声音的作者
    /// 既写不出那行、也就派不出去——所以这条权限在**创建**处判，而不是
    /// 让任务建成功后卡在派单重试里。
    #[error("author `{author}` is not a member of project {project_id}")]
    AuthorNotProjectMember { author: String, project_id: String },

    /// 审批人必须是**该容器**（项目或工作流）的成员。与
    /// [`Self::AssigneeNotProjectMember`] 同一条联动指派不变量的一半：
    /// 审批人要能在群里看到这条提交、并在卡片上点到"验收"，才不是一个
    /// 只在数据库里存在的人。
    #[error("reviewer `{reviewer}` is not a member of {container_id}")]
    ReviewerNotContainerMember {
        reviewer: String,
        container_id: String,
    },

    /// 审批人必须是**人类**账号（`MemberKind::User`）。验收是一道人工闸
    /// （ADR-125 D6）：一个 agent 身份既没有界面点"批准"，`review_task` 的
    /// 授权模型也不为它存在。这条闸只判**显式**指定的值 —— 默认值（容器
    /// owner）是用户的选择，不做猜测性改写。
    #[error("reviewer `{reviewer}` is not a human account")]
    ReviewerNotHuman { reviewer: String },

    // ── 结构冲突 ──────────────────────────────────────────────────────
    #[error("cycle detected: cannot move {task_id} under {parent_id} (would create cycle)")]
    CycleDetected { task_id: String, parent_id: String },

    #[error("max task depth exceeded: {depth} (max {max})")]
    MaxDepthExceeded { depth: u8, max: u8 },

    #[error("too many children for task {0} (max 1000)")]
    TooManyChildren(String),

    #[error("instance `{0}` is already a member of this project")]
    MemberAlreadyExists(String),

    #[error(
        "cannot remove member `{instance_id}` from project {project_id}: instance still has open tasks (pending/in_progress/submitted)"
    )]
    MemberHasOpenTasks {
        instance_id: String,
        project_id: String,
    },

    /// A delete would destroy existing children. The caller must opt in with
    /// `cascade=true`; 409 tells the client to retry deliberately.
    #[error("{0}")]
    Conflict(String),

    // ── 依赖图 ────────────────────────────────────────────────────────
    #[error("dependency cycle detected via task {0}")]
    DependencyCycle(String),

    /// `depends_on` 只有一种语义（阻塞）。这条错误的存在是为了**不静默**：
    /// 调用方写了 `relates` / `duplicates` 时若被悄悄改写成 `blocks`，它会继续
    /// 以为那条边"不拦事"，依赖缺口就又被藏起来了。
    #[error(
        "dependency kind `{kind}` is not accepted: depends_on only carries blocking dependencies —          use `blocks` (omit `kind` and you get `blocks`)"
    )]
    UnsupportedDependencyKind { kind: String },

    /// 指向一个不存在的任务。`dispatch_blocked` 对悬挂引用是 fail-closed
    /// （永远拦着），所以放它进来等于给这张卡挂一把打不开的锁。
    #[error("dependency target `{0}` does not exist")]
    DependencyTargetNotFound(String),

    #[error("dependency not satisfied: task {task_id} is blocked by {blocker}")]
    DependencyNotSatisfied { task_id: String, blocker: String },

    /// Agent 创建的任务尚未经人类批准开工（`status=pending` 且
    /// `review_status=pending`），试图 `claim` / 改状态进入 `in_progress`。
    ///
    /// 与 [`Self::InvalidStateTransition`] 的区别：状态机本身允许该流转
    /// （`pending → in_progress` 合法），拦住它的是**创建审批闸门**——语义上
    /// 是"要重试"（先请人类点批准），故映射 409 而非 400。
    /// ADR-125 修订（2026-12）：创建闸门恢复，本变体随之恢复。
    #[error(
        "task {task_id} is awaiting human approval (review_status=pending); a human must approve it before it can be claimed or moved to in_progress"
    )]
    ReviewNotApproved { task_id: String },

    /// ADR-125 D11 — the brake that replaces the creation gate (D5). A 409 with
    /// its own code, not a silent truncation: the agent must be able to tell
    /// "you are looping" from "the server is unhappy".
    #[error("task quota exceeded: project {project_id} already has {count} agent-created tasks in the last 24h (max {limit})")]
    TaskQuotaExceeded {
        project_id: String,
        count: usize,
        limit: usize,
    },

    // ── 附件 ──────────────────────────────────────────────────────────
    #[error("attachment too large: {size} bytes (max {max})")]
    AttachmentTooLarge { size: u64, max: u64 },

    #[error("attachment mime type not allowed: {0}")]
    AttachmentMimeRejected(String),

    #[error("too many attachments for task {0}")]
    TooManyAttachments(String),

    /// 一段**会被原样投递给另一个 agent Reader** 的文本超长
    /// （`store::rules::BRIEF_MAX_CHARS` / `NOTE_MAX_CHARS`）。
    ///
    /// 独立变体而不是 `BadRequest(format!(...))`：上限是内容契约，
    /// 调用方（PM agent）要能从错误码认出"去缩短"，而不是从英文句子里猜；
    /// 与本文件其余上限（`AttachmentTooLarge` / `MaxDepthExceeded`）
    /// 保持同一形状：字段名 + 实际长度 + 上限，全部结构化。
    #[error("{field} is {len} characters, over the {max} cap")]
    TextTooLong {
        /// 请求字段名（`description` / `text`），与 MCP schema 同名。
        field: &'static str,
        /// 实际长度，按 **字符**（码点）计——与 JSON Schema `maxLength` 同义，
        /// 一段中文不能按 UTF-8 的 3 倍算。
        len: usize,
        max: usize,
    },

    // ── 状态机 ────────────────────────────────────────────────────────
    #[error(
        "invalid state transition for task {task_id}: {from} → {to}; from {from} you may go to: {allowed}"
    )]
    InvalidStateTransition {
        task_id: String,
        from: String,
        to: String,
        /// Comma-separated legal successors of `from` (`"(none — terminal)"`
        /// when there are none). Quoted in the message so a caller does not
        /// have to rediscover the state machine by trial and error.
        allowed: String,
    },

    /// A dependency edge asked for [`crate::types::DependencyGate::Submitted`]
    /// on an upstream that must be human-accepted first (ADR-125 D7).
    ///
    /// `checkpoint` / `bug` exist because a human has to look at them, so an
    /// edge that would let a consumer start on their raw submission is a
    /// request-shape error: fix the edge, no retry can succeed unchanged.
    #[error(
        "dependency on task {upstream} cannot set `unblocks_on: submitted`: its type ({task_type}) requires human acceptance first; use `unblocks_on: approved`"
    )]
    DependencyGateNotAllowed { upstream: String, task_type: String },

    // ── MCP 鉴权（设计 §9.2 / §9.3）──────────────────────────────────
    /// 调用者不是任务 assignee，或匿名调用被禁止的工具。
    #[error("{0}")]
    Forbidden(String),

    /// MCP 匿名连接调用需要身份的工具（无 `X-MCP-Actor`）。
    #[error("authentication required: {0}")]
    Unauthenticated(String),

    /// An upstream dependency (the Gateway agent directory) has no usable data
    /// yet.
    ///
    /// This MUST stay distinguishable from "the query succeeded and the result
    /// is empty": if `pm_list_agents` reports an unready directory as an empty
    /// roster, the caller (an LLM) concludes "there is nobody on this platform
    /// to dispatch to" and abandons dispatch — a false negative far more
    /// expensive than one explicit retry (design 32 §3.3). HTTP 503: transient,
    /// retry later.
    #[error("directory unavailable: {0}")]
    DirectoryUnavailable(String),

    /// Plan §7 G4: `pm_submit_task` carried `doc_refs` but the doc service
    /// (through the Gateway) could not validate them — unreachable, refused,
    /// or simply not connected (dev mode). Distinct from
    /// [`PmError::BadRequest`]: the refs may be perfectly fine, the platform
    /// just could not check them, and the correct caller action is "retry
    /// later", not "fix the path". HTTP 503, transient.
    #[error("doc service unavailable: {0}")]
    DocServiceUnavailable(String),

    // ── 基础设施（自动 From 转换）───────────────────────────────────
    #[error("io: {0}")]
    Io(#[from] std::io::Error),

    #[error("json: {0}")]
    Json(#[from] serde_json::Error),

    #[error("multipart: {0}")]
    Multipart(String),

    #[error("image processing: {0}")]
    Image(String),

    // ── 兜底 ──────────────────────────────────────────────────────────
    #[error("internal error: {0}")]
    Internal(String),
}

pub type Result<T> = std::result::Result<T, PmError>;

impl PmError {
    /// 映射到 HTTP 状态码。
    ///
    /// 与 [`docs/design/zh/21-pm-project-management.md`](../../docs/design/zh/21-pm-project-management.md) §5 错误码表 对齐。
    pub fn http_status(&self) -> u16 {
        match self {
            PmError::ProjectNotFound(_)
            | PmError::WorkflowNotFound(_)
            | PmError::NodeTemplateNotFound(_)
            | PmError::WorkflowRunNotFound(_)
            | PmError::TaskNotFound(_)
            | PmError::AttachmentNotFound(_)
            | PmError::MemberNotFound(_) => 404,

            PmError::InvalidId(_)
            | PmError::BadRequest(_)
            | PmError::PathTraversal(_)
            | PmError::ReservedId(_)
            | PmError::MaxDepthExceeded { .. }
            | PmError::TooManyChildren(_)
            | PmError::TooManyAttachments(_)
            | PmError::TextTooLong { .. }
            | PmError::AttachmentTooLarge { .. }
            | PmError::AttachmentMimeRejected(_)
            | PmError::InvalidStateTransition { .. }
            | PmError::AssigneeNotProjectMember { .. }
            | PmError::AssigneeNotFound { .. }
            | PmError::ReviewerNotContainerMember { .. }
            | PmError::ReviewerNotHuman { .. } => 400,

            // 作者身份是**访问控制**，不是请求形状：指派错了一个人，调用者改
            // 参数就能过；作者不在项目里，参数怎么改都过不了，只能去申请成员
            // 资格。非成员对项目是只读的，创建任务不在只读权限里（ADR-106
            // D15：任务的第一次投递就是作者在项目群里说的一句话）。
            PmError::AuthorNotProjectMember { .. } => 403,

            PmError::CycleDetected { .. }
            | PmError::DependencyCycle(_)
            | PmError::MemberAlreadyExists(_)
            | PmError::MemberHasOpenTasks { .. }
            | PmError::Conflict(_) => 409,

            PmError::DependencyNotSatisfied { .. } => 409,
            PmError::ReviewNotApproved { .. } => 409,
            PmError::TaskQuotaExceeded { .. } => 429,

            // 依赖的种类与目标都是**请求形状**：调用方改参数就能过，不是权限
            // 也不是冲突，所以 400 / 404，不是 409。
            PmError::UnsupportedDependencyKind { .. } => 400,
            PmError::DependencyGateNotAllowed { .. } => 400,
            PmError::DependencyTargetNotFound(_) => 404,

            PmError::Unauthenticated(_) => 401,

            PmError::DirectoryUnavailable(_) => 503,

            PmError::DocServiceUnavailable(_) => 503,

            PmError::Forbidden(_) => 403,

            PmError::Io(_) | PmError::Json(_) | PmError::Multipart(_) | PmError::Image(_) => 500,

            PmError::Internal(_) => 500,
        }
    }

    /// 客户端可见的机器可读错误码（snake_case，用于 API JSON body）。
    pub fn error_code(&self) -> &'static str {
        match self {
            PmError::ProjectNotFound(_) => "project_not_found",
            PmError::WorkflowNotFound(_) => "workflow_not_found",
            PmError::NodeTemplateNotFound(_) => "node_template_not_found",
            PmError::WorkflowRunNotFound(_) => "workflow_run_not_found",
            PmError::TaskNotFound(_) => "task_not_found",
            PmError::AttachmentNotFound(_) => "attachment_not_found",
            PmError::MemberNotFound(_) => "member_not_found",
            PmError::InvalidId(_) => "invalid_id",
            PmError::BadRequest(_) => "bad_request",
            PmError::PathTraversal(_) => "path_traversal",
            PmError::ReservedId(_) => "reserved_id",
            PmError::AssigneeNotProjectMember { .. } => "assignee_not_project_member",
            PmError::AssigneeNotFound { .. } => "assignee_not_found",
            PmError::AuthorNotProjectMember { .. } => "author_not_project_member",
            PmError::ReviewerNotContainerMember { .. } => "reviewer_not_member",
            PmError::ReviewerNotHuman { .. } => "reviewer_not_human",
            PmError::CycleDetected { .. } => "cycle_detected",
            PmError::MaxDepthExceeded { .. } => "max_depth_exceeded",
            PmError::TooManyChildren(_) => "too_many_children",
            PmError::MemberAlreadyExists(_) => "member_already_exists",
            PmError::MemberHasOpenTasks { .. } => "member_has_open_tasks",
            PmError::Conflict(_) => "conflict",
            PmError::DependencyCycle(_) => "dependency_cycle",
            PmError::DependencyNotSatisfied { .. } => "dependency_not_satisfied",
            PmError::ReviewNotApproved { .. } => "review_not_approved",
            PmError::TaskQuotaExceeded { .. } => "task_quota_exceeded",
            PmError::UnsupportedDependencyKind { .. } => "unsupported_dependency_kind",
            PmError::DependencyGateNotAllowed { .. } => "dependency_gate_not_allowed",
            PmError::DependencyTargetNotFound(_) => "dependency_target_not_found",
            PmError::AttachmentTooLarge { .. } => "attachment_too_large",
            PmError::AttachmentMimeRejected(_) => "attachment_mime_rejected",
            PmError::TooManyAttachments(_) => "too_many_attachments",
            PmError::TextTooLong { .. } => "text_too_long",
            PmError::InvalidStateTransition { .. } => "invalid_state_transition",
            PmError::Unauthenticated(_) => "unauthenticated",
            PmError::DirectoryUnavailable(_) => "directory_unavailable",
            PmError::DocServiceUnavailable(_) => "doc_service_unavailable",
            PmError::Forbidden(_) => "forbidden",
            PmError::Io(_) => "io_error",
            PmError::Json(_) => "json_error",
            PmError::Multipart(_) => "multipart_error",
            PmError::Image(_) => "image_error",
            PmError::Internal(_) => "internal_error",
        }
    }
}

// ─── axum integration ─────────────────────────────────────────────────────

impl axum::response::IntoResponse for PmError {
    fn into_response(self) -> axum::response::Response {
        use axum::Json;
        use serde_json::json;

        let status = axum::http::StatusCode::from_u16(self.http_status())
            .unwrap_or(axum::http::StatusCode::INTERNAL_SERVER_ERROR);

        let body = json!({
            "error": {
                "code": self.error_code(),
                "message": self.to_string(),
            }
        });

        (status, Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 单点断言：每个 `PmError` 变体 → 期望的 (http_status, error_code)。
    ///
    /// 与 README §3 错误码表 & OpenAPI 一一对应。改一个错误必须同步改这里，
    /// 否则 handler 与文档漂移。
    #[test]
    fn http_status_and_code_mapping_table() {
        // (构造表达式, 期望 status, 期望 code)
        let cases: Vec<(PmError, u16, &'static str)> = vec![
            // ── 404 not found ─────────────────────────────────────────
            (
                PmError::ProjectNotFound("p-x".into()),
                404,
                "project_not_found",
            ),
            (
                PmError::WorkflowNotFound("w-x".into()),
                404,
                "workflow_not_found",
            ),
            (
                PmError::NodeTemplateNotFound("tpl-x".into()),
                404,
                "node_template_not_found",
            ),
            (
                PmError::WorkflowRunNotFound("wr-x".into()),
                404,
                "workflow_run_not_found",
            ),
            (PmError::TaskNotFound("t-x".into()), 404, "task_not_found"),
            (
                PmError::AttachmentNotFound("att-x".into()),
                404,
                "attachment_not_found",
            ),
            (
                PmError::MemberNotFound("inst-1".into()),
                404,
                "member_not_found",
            ),
            // ── 400 input validation ─────────────────────────────────
            (PmError::InvalidId("foo".into()), 400, "invalid_id"),
            (
                PmError::BadRequest("missing field".into()),
                400,
                "bad_request",
            ),
            (
                PmError::PathTraversal("../etc".into()),
                400,
                "path_traversal",
            ),
            (PmError::ReservedId("task.json".into()), 400, "reserved_id"),
            (
                PmError::MaxDepthExceeded { depth: 5, max: 4 },
                400,
                "max_depth_exceeded",
            ),
            (
                PmError::TooManyChildren("t-x".into()),
                400,
                "too_many_children",
            ),
            (
                PmError::TooManyAttachments("t-x".into()),
                400,
                "too_many_attachments",
            ),
            (
                PmError::TextTooLong {
                    field: "description",
                    len: 4001,
                    max: 4000,
                },
                400,
                "text_too_long",
            ),
            (
                PmError::AttachmentTooLarge { size: 1, max: 0 },
                400,
                "attachment_too_large",
            ),
            (
                PmError::AttachmentMimeRejected("exe".into()),
                400,
                "attachment_mime_rejected",
            ),
            (
                PmError::AssigneeNotProjectMember {
                    assignee: "inst-9".into(),
                    project_id: "p-x".into(),
                },
                400,
                "assignee_not_project_member",
            ),
            (
                PmError::AssigneeNotFound {
                    assignee: "inst-9".into(),
                },
                400,
                "assignee_not_found",
            ),
            (
                PmError::ReviewerNotContainerMember {
                    reviewer: "u-bob".into(),
                    container_id: "p-x".into(),
                },
                400,
                "reviewer_not_member",
            ),
            (
                PmError::ReviewerNotHuman {
                    reviewer: "inst-9".into(),
                },
                400,
                "reviewer_not_human",
            ),
            // ── 403 access control ────────────────────────────────────
            (
                PmError::AuthorNotProjectMember {
                    author: "u-bob".into(),
                    project_id: "p-x".into(),
                },
                403,
                "author_not_project_member",
            ),
            (
                PmError::InvalidStateTransition {
                    task_id: "t-x".into(),
                    from: "done".into(),
                    to: "pending".into(),
                    allowed: "pending, in_progress".into(),
                },
                400,
                "invalid_state_transition",
            ),
            // ── 409 conflicts ─────────────────────────────────────────
            (
                PmError::DependencyGateNotAllowed {
                    upstream: "t-z".into(),
                    task_type: "checkpoint".into(),
                },
                400,
                "dependency_gate_not_allowed",
            ),
            (
                PmError::CycleDetected {
                    task_id: "a".into(),
                    parent_id: "b".into(),
                },
                409,
                "cycle_detected",
            ),
            (
                PmError::DependencyCycle("t-x".into()),
                409,
                "dependency_cycle",
            ),
            (
                PmError::DependencyNotSatisfied {
                    task_id: "t-y".into(),
                    blocker: "t-z".into(),
                },
                409,
                "dependency_not_satisfied",
            ),
            (
                PmError::ReviewNotApproved {
                    task_id: "t-z".into(),
                },
                409,
                "review_not_approved",
            ),
            (
                PmError::UnsupportedDependencyKind {
                    kind: "relates".into(),
                },
                400,
                "unsupported_dependency_kind",
            ),
            (
                PmError::DependencyTargetNotFound("t-missing".into()),
                404,
                "dependency_target_not_found",
            ),
            (
                PmError::MemberAlreadyExists("inst-1".into()),
                409,
                "member_already_exists",
            ),
            (
                PmError::MemberHasOpenTasks {
                    instance_id: "inst-1".into(),
                    project_id: "p-x".into(),
                },
                409,
                "member_has_open_tasks",
            ),
            (
                PmError::Conflict("project still has tasks".into()),
                409,
                "conflict",
            ),
            // ── 500 internal ──────────────────────────────────────────
            (
                PmError::Io(std::io::Error::new(std::io::ErrorKind::NotFound, "x")),
                500,
                "io_error",
            ),
            (
                PmError::Json(serde_json::from_str::<i32>("not json").unwrap_err()),
                500,
                "json_error",
            ),
            (
                PmError::Multipart("boundary missing".into()),
                500,
                "multipart_error",
            ),
            (PmError::Image("decode failed".into()), 500, "image_error"),
            // ── MCP auth（P3）────────────────────────────────────────
            (
                PmError::Unauthenticated("anonymous write".into()),
                401,
                "unauthenticated",
            ),
            (PmError::Forbidden("not assignee".into()), 403, "forbidden"),
            (
                PmError::Internal("x-actor missing".into()),
                500,
                "internal_error",
            ),
        ];

        let mut seen_codes = std::collections::HashSet::new();
        for (err, expected_status, expected_code) in &cases {
            assert_eq!(
                err.http_status(),
                *expected_status,
                "wrong status for {:?}",
                err
            );
            assert_eq!(err.error_code(), *expected_code, "wrong code for {:?}", err);
            // 防止同一 status 出现重复 code（不会发生，但显式断言更稳）
            assert!(
                seen_codes.insert(*expected_code),
                "duplicate error_code in test: {}",
                expected_code
            );
        }
        // 40 error codes (prior 39 + the restored `review_not_approved`,
        // ADR-125 revision 2026-12).
        assert_eq!(seen_codes.len(), 40);
    }

    /// `IntoResponse` 生成的 JSON body 包含 code 与 message。
    #[tokio::test]
    async fn into_response_body_shape() {
        use axum::body::to_bytes;
        use axum::http::StatusCode;
        use axum::response::IntoResponse;

        let resp = PmError::TaskNotFound("t-abc".into()).into_response();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);

        let body_bytes = to_bytes(resp.into_body(), 1024).await.unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
        assert_eq!(body["error"]["code"], "task_not_found");
        assert!(body["error"]["message"].as_str().unwrap().contains("t-abc"));
    }

    /// 显式断言 `axum::http::StatusCode::from_u16(self.http_status())` 不会失败。
    /// 防御性测试：如果将来有人把 http_status 改成返回 0 或 1000，这个测试会立即报警。
    #[test]
    fn http_status_is_valid_status_code() {
        use std::io;
        let all: Vec<PmError> = vec![
            PmError::ProjectNotFound("x".into()),
            PmError::WorkflowNotFound("x".into()),
            PmError::NodeTemplateNotFound("x".into()),
            PmError::WorkflowRunNotFound("x".into()),
            PmError::TaskNotFound("x".into()),
            PmError::AttachmentNotFound("x".into()),
            PmError::MemberNotFound("x".into()),
            PmError::InvalidId("x".into()),
            PmError::BadRequest("x".into()),
            PmError::PathTraversal("x".into()),
            PmError::ReservedId("x".into()),
            PmError::AssigneeNotProjectMember {
                assignee: "x".into(),
                project_id: "p".into(),
            },
            PmError::AssigneeNotFound {
                assignee: "x".into(),
            },
            PmError::ReviewerNotContainerMember {
                reviewer: "x".into(),
                container_id: "p".into(),
            },
            PmError::ReviewerNotHuman {
                reviewer: "x".into(),
            },
            PmError::CycleDetected {
                task_id: "a".into(),
                parent_id: "b".into(),
            },
            PmError::MaxDepthExceeded { depth: 1, max: 0 },
            PmError::TooManyChildren("x".into()),
            PmError::DependencyCycle("x".into()),
            PmError::DependencyNotSatisfied {
                task_id: "a".into(),
                blocker: "b".into(),
            },
            PmError::ReviewNotApproved {
                task_id: "t".into(),
            },
            PmError::UnsupportedDependencyKind {
                kind: "relates".into(),
            },
            PmError::DependencyTargetNotFound("x".into()),
            PmError::MemberAlreadyExists("x".into()),
            PmError::MemberHasOpenTasks {
                instance_id: "x".into(),
                project_id: "p".into(),
            },
            PmError::Conflict("still has children".into()),
            PmError::AttachmentTooLarge { size: 1, max: 0 },
            PmError::AttachmentMimeRejected("x".into()),
            PmError::TooManyAttachments("x".into()),
            PmError::InvalidStateTransition {
                task_id: "t".into(),
                from: "a".into(),
                to: "b".into(),
                allowed: "c".into(),
            },
            PmError::DependencyGateNotAllowed {
                upstream: "t".into(),
                task_type: "checkpoint".into(),
            },
            PmError::Io(io::Error::other("x")),
            PmError::Multipart("x".into()),
            PmError::Image("x".into()),
            PmError::Internal("x".into()),
        ];
        for e in &all {
            let s = axum::http::StatusCode::from_u16(e.http_status());
            assert!(
                s.is_ok(),
                "PmError::{:?} mapped to invalid StatusCode {:?}",
                e,
                s
            );
        }
    }
}
