//! `tasks` handlers（**P1 实现**）。内部路径不带 `/api` 前缀，
//! 公开路径为 `/api/pm/tasks/*`（见 [`routes::pm_router`]）。

use axum::Json;
use axum::extract::{Path, Query, State};

use crate::types::{
    AttachmentId, CreateTask, MemberKind, ProjectId, ReparentTask, ReviewStatus, Task, TaskActivity,
    TaskFilter, TaskId, TaskStatus, UpdateTask,
};

use super::ApiState;

// ────────────────────────────────────────────────────────────────────────────
// GET /projects/:pid/tasks   ·   GET /tasks
// ────────────────────────────────────────────────────────────────────────────

/// `Task` → `TaskResponse`：派生字段（is_blocked / blocked_by / depth /
/// parent_id）由 store 补齐。两个列表口子共用这一份，别再抄第二遍。
///
/// `reviewer`（生效审批人）也在这里派生，规则本体在 [`crate::reviewer`]：
/// 存储只留"显式覆盖"，默认值随容器 owner 现算 —— 前端与 MCP 都读这个值，
/// 谁也不再自己算一遍。
async fn respond(
    state: &ApiState,
    tasks: Vec<Task>,
) -> Result<Vec<crate::types::TaskResponse>, crate::error::PmError> {
    let mut out = Vec::with_capacity(tasks.len());
    for task in tasks {
        let tid = task.id.clone();
        let depth = state.store.task_depth(&tid);
        let parent_id = state.store.parent_of(&tid);
        let blocked_by = state.store.compute_blocked_by(&tid).await?;
        let reviewer = crate::reviewer::effective_for(state.store.as_ref(), &task).await?;
        out.push(crate::types::TaskResponse {
            task,
            is_blocked: !blocked_by.is_empty(),
            blocked_by,
            depth,
            parent_id,
            reviewer,
        });
    }
    Ok(out)
}

/// 一次查询 → 一页信封。两个列表口子（项目内 / 跨项目）共用，没有第二份分页。
///
/// 过滤 / 排序 / 切页的语义在 [`crate::store::task_query`]（业务层，MCP 用的是
/// 同一份）；这里只把这一页的行拼成响应 —— 派生字段要逐条算 `compute_blocked_by`
/// 与生效审批人（每条还要读一次容器），500 条就是 500 轮，所以切页必须在
/// [`respond`] **之前**。
async fn paginate(
    state: &ApiState,
    filter: &TaskFilter,
    tasks: Vec<Task>,
) -> Result<Json<crate::api::page::ListPage<crate::types::TaskResponse>>, crate::error::PmError> {
    let store = state.store.as_ref();
    let tasks = crate::store::task_query::refine(store, filter, tasks).await?;
    let (rows, total, has_more) = crate::store::task_query::page(store, filter, tasks);
    let items = respond(state, rows).await?;
    Ok(Json(crate::api::page::ListPage::with_has_more(
        items,
        total,
        filter.offset,
        crate::api::page::resolve_limit(filter.limit),
        has_more,
    )))
}

#[tracing::instrument(skip(state))]
pub async fn list(
    State(state): State<ApiState>,
    Path(pid): Path<String>,
    query: axum::extract::Query<TaskFilter>,
) -> Result<Json<crate::api::page::ListPage<crate::types::TaskResponse>>, crate::error::PmError>
{
    let pid = pid.parse::<ProjectId>()?;
    let mut filter = query.0;
    filter.project_id = Some(pid);
    let tasks = state.store.find_tasks(&filter).await?;
    paginate(&state, &filter, tasks).await
}

/// 跨项目任务列表。`?assignee=<instance_id>` 是主用法（单聊右侧的
/// "这个 bot 的任务"面板）；其余 `TaskFilter` 字段原样生效。
///
/// 不带 `project_id` 时必须带一个收窄条件（`TaskFilter::is_narrowed`），与
/// MCP 的 `pm_list_tasks` 同一条规则 —— 否则整库任务的响应体就是一次
/// 几十 MB 的上下文炸弹 + 每个任务一次 `compute_blocked_by` 扫描。
///
/// 不带 `project_id` 时 `find_tasks` 走一遍内存索引（与 `/projects/counts`
/// 同一代价），不会逐个去盘上捞。
#[tracing::instrument(skip(state))]
pub async fn list_all(
    State(state): State<ApiState>,
    query: axum::extract::Query<TaskFilter>,
) -> Result<Json<crate::api::page::ListPage<crate::types::TaskResponse>>, crate::error::PmError>
{
    let filter = query.0;
    if !filter.has_container_scope() && !filter.is_narrowed() {
        return Err(crate::error::PmError::BadRequest(
            TaskFilter::CROSS_PROJECT_NEEDS_NARROWING.to_string(),
        ));
    }
    let tasks = state.store.find_tasks(&filter).await?;
    paginate(&state, &filter, tasks).await
}

// ────────────────────────────────────────────────────────────────────────────
// POST /projects/:pid/tasks
// ────────────────────────────────────────────────────────────────────────────

#[tracing::instrument(skip(state, input))]
pub async fn create(
    State(state): State<ApiState>,
    Path(pid): Path<String>,
    headers: axum::http::HeaderMap,
    Json(input): Json<CreateTask>,
) -> Result<Json<Task>, crate::error::PmError> {
    let pid = pid.parse::<ProjectId>()?;
    let created_by = headers
        .get("x-actor")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unknown");
    // ADR-076 §决策 11: REST 面 = 人类操作面 → creator 恒为 User。
    // Dispatch is no longer triggered from here by an event hook (the old
    // Design 27 §5.4 behavior): the single trigger source is
    // `dispatch::spawn_scanner`, scanning for `start_at` due — see that
    // module's docs.
    let task = state
        .store
        .create_task_as(&pid, input, created_by, MemberKind::User)
        .await?;
    Ok(Json(task))
}

// ────────────────────────────────────────────────────────────────────────────
// GET /tasks/:tid
// ────────────────────────────────────────────────────────────────────────────

/// 获取任务详情（响应中自动补 `is_blocked` / `blocked_by` / `depth`）。
#[tracing::instrument(skip(state))]
pub async fn get(
    State(state): State<ApiState>,
    Path(tid): Path<String>,
) -> Result<Json<crate::types::TaskResponse>, crate::error::PmError> {
    let tid = tid.parse::<TaskId>()?;
    let task = state
        .store
        .get_task(&tid)
        .await?
        .ok_or(crate::error::PmError::TaskNotFound(tid.to_string()))?;
    let depth = state.store.task_depth(&tid);
    let parent_id = state.store.parent_of(&tid);
    let blocked_by = state.store.compute_blocked_by(&tid).await?;
    let reviewer = crate::reviewer::effective_for(state.store.as_ref(), &task).await?;

    Ok(Json(crate::types::TaskResponse {
        task,
        is_blocked: !blocked_by.is_empty(),
        blocked_by,
        depth,
        parent_id,
        reviewer,
    }))
}

// ────────────────────────────────────────────────────────────────────────────
// PATCH /tasks/:tid
// ────────────────────────────────────────────────────────────────────────────

#[tracing::instrument(skip(state, input))]
pub async fn update(
    State(state): State<ApiState>,
    Path(tid): Path<String>,
    Json(input): Json<UpdateTask>,
) -> Result<Json<Task>, crate::error::PmError> {
    let tid = tid.parse::<TaskId>()?;
    let before = state.store.get_task(&tid).await?;
    let task = state.store.update_task(&tid, input).await?;
    // Design 27 §2.1 T2-a: a manual PATCH into a terminal status ends the
    // target agent's logical execution context for this task.
    if let Some(before) = before {
        close_task_context_if_terminal(&state.gateway, &before, &task).await;
    }
    Ok(Json(task))
}

// ────────────────────────────────────────────────────────────────────────────
// DELETE /tasks/:tid
// ────────────────────────────────────────────────────────────────────────────

/// 删除任务。
///
/// Query: `?cascade=true` 强制级联删除子树（默认 false，有子任务时返回 409）。
#[tracing::instrument(skip(state))]
pub async fn delete(
    State(state): State<ApiState>,
    Path(tid): Path<String>,
    query: axum::extract::Query<DeleteTaskQuery>,
) -> Result<axum::http::StatusCode, crate::error::PmError> {
    let tid = tid.parse::<TaskId>()?;
    // Design 27 §2.1 T2-a: deletion ends the task's logical execution
    // context like a terminal status would — snapshot the subtree first
    // (the snapshot is taken before the delete removes the rows).
    let closing = state
        .store
        .closing_task_contexts(&tid)
        .await
        .unwrap_or_default();
    state.store.delete_task(&tid, query.cascade).await?;
    close_task_contexts(&state.gateway, closing).await;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[derive(Debug, serde::Deserialize)]
pub struct DeleteTaskQuery {
    #[serde(default)]
    pub cascade: bool,
}

// ────────────────────────────────────────────────────────────────────────────
// PATCH /tasks/:tid/parent
// ────────────────────────────────────────────────────────────────────────────

#[tracing::instrument(skip(state, input))]
pub async fn reparent(
    State(state): State<ApiState>,
    Path(tid): Path<String>,
    Json(input): Json<ReparentTask>,
) -> Result<axum::http::StatusCode, crate::error::PmError> {
    let tid = tid.parse::<TaskId>()?;
    state.store.reparent_task(&tid, input).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}

// ────────────────────────────────────────────────────────────────────────────
// POST /tasks/:tid/claim
// ────────────────────────────────────────────────────────────────────────────

/// Agent 认领任务（pending → in_progress）。
///
/// Header `X-Actor` 携带身份（Gateway 反代覆盖为可信值；REST 路径默认
/// `human`，MCP 路径经 `X-MCP-Actor` 注入 `agent_instance_id`，ADR-073）。
/// 返回 409 若被依赖阻塞。
#[tracing::instrument(skip(state))]
pub async fn claim(
    State(state): State<ApiState>,
    Path(tid): Path<String>,
    headers: axum::http::HeaderMap,
) -> Result<Json<Task>, crate::error::PmError> {
    let tid = tid.parse::<TaskId>()?;
    let actor = headers.get("x-actor").and_then(|v| v.to_str().ok()).ok_or(
        crate::error::PmError::Internal("missing X-Actor header".to_string()),
    )?;
    // Design 27 §5.4: no dispatch here — the claimer is the assignee itself
    // (it is already awake, doing the claiming). Push dispatch happens at
    // the moment of *assignment* (`create` with an agent assignee, or
    // approval of an agent-created task).
    let task = state.store.claim_task(&tid, actor).await?;
    Ok(Json(task))
}

// ────────────────────────────────────────────────────────────────────────────
// POST /tasks/:tid/dispatch/retry
// ────────────────────────────────────────────────────────────────────────────

/// 重派：把一张被扫描器放弃（`dispatch_attempts >= MAX`）的任务放回候选集。
///
/// 只结束当前派发代次（`dispatch_attempts` / `dispatch_error` /
/// `dispatch_message_id` 清空），任务仍是 `pending`：真正的投递由扫描器下一
/// 个 tick 完成，与首次派发走同一条路径。人类在任务详情面点「重派」，不再需
/// 要先把状态改出去再改回来绕过放弃闸门。
#[tracing::instrument(skip(state))]
pub async fn retry_dispatch(
    State(state): State<ApiState>,
    Path(tid): Path<String>,
    headers: axum::http::HeaderMap,
) -> Result<Json<Task>, crate::error::PmError> {
    let tid = tid.parse::<TaskId>()?;
    // 与 claim / review 同一条约定：写路径必须有操作者（Gateway 反代注入
    // 可信值，Desktop 客户端固定带 `X-Actor`）。重派会留一条活动流，缺身份
    // 就不是"未知人做了件事"，而是调用方接错了线。
    let actor = headers.get("x-actor").and_then(|v| v.to_str().ok()).ok_or(
        crate::error::PmError::Internal("missing X-Actor header".to_string()),
    )?;
    // One store call: the reset and its activity entry share a write, so a
    // 500 here can never mean "re-armed but nobody knows who".
    let task = state.store.retry_dispatch(&tid, actor).await?;
    Ok(Json(task))
}

// ────────────────────────────────────────────────────────────────────────────
// POST /tasks/:tid/submit
// ────────────────────────────────────────────────────────────────────────────

/// Agent 提交结果（in_progress → submitted）。
///
/// Header `X-Actor` 携带身份（见 `claim` 注释；MCP 路径下为 instance_id）。
#[tracing::instrument(skip(state, input))]
pub async fn submit(
    State(state): State<ApiState>,
    Path(tid): Path<String>,
    headers: axum::http::HeaderMap,
    Json(input): Json<SubmitTaskRequest>,
) -> Result<Json<Task>, crate::error::PmError> {
    let tid = tid.parse::<TaskId>()?;
    let actor = headers.get("x-actor").and_then(|v| v.to_str().ok()).ok_or(
        crate::error::PmError::Internal("missing X-Actor header".to_string()),
    )?;
    let task = state
        .store
        .submit_task(&tid, &input.text, input.attachment_ids, vec![], actor)
        .await?;
    Ok(Json(task))
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SubmitTaskRequest {
    pub text: String,
    #[serde(default)]
    pub attachment_ids: Vec<AttachmentId>,
}

// ────────────────────────────────────────────────────────────────────────────
// POST /tasks/:tid/review
// ────────────────────────────────────────────────────────────────────────────

/// 人类审核（仅 `type=checkpoint/bug` 等 requires_review=true 的任务）。
#[tracing::instrument(skip(state, input))]
pub async fn review(
    State(state): State<ApiState>,
    Path(tid): Path<String>,
    headers: axum::http::HeaderMap,
    Json(input): Json<ReviewTaskRequest>,
) -> Result<Json<Task>, crate::error::PmError> {
    let tid = tid.parse::<TaskId>()?;
    let reviewer = headers.get("x-actor").and_then(|v| v.to_str().ok()).ok_or(
        crate::error::PmError::Internal("missing X-Actor header".to_string()),
    )?;
    // review 可由 human 完成（REST 路径默认 X-Actor=human）或 instance 完成（MCP 路径）
    let before = state.store.get_task(&tid).await?;
    let task = state
        .store
        .review_task(&tid, input.approved, reviewer, input._comment.as_deref())
        .await?;
    // Reject receipt first (creator source session + assignee task session),
    // then close the assignee context. Order matters: a close that races
    // ahead of the notice leaves the assignee with nothing to read.
    if !input.approved {
        notify_task_review_receipt(&state.gateway, &task, "rejected", input._comment.as_deref())
            .await;
    }
    // Design 27 §5.4 (revised): creation approval does **not** dispatch
    // immediately here — dispatch is triggered solely by
    // `dispatch::spawn_scanner` on `start_at` due (the task stays `pending`
    // after approval and the scanner picks it up on the next tick). A
    // terminal transition still closes the execution context.
    if let Some(before) = before {
        close_task_context_if_terminal(&state.gateway, &before, &task).await;
    }
    Ok(Json(task))
}

/// Best-effort Gateway push for a human review decision. Failures are logged
/// only — the review row is already durable.
async fn notify_task_review_receipt(
    gateway: &Option<(String, Option<String>)>,
    task: &Task,
    result: &str,
    review_note: Option<&str>,
) {
    let Some(client) = provisioner(gateway) else {
        return;
    };
    let Some(project_id) = task.project_id.as_ref() else {
        return;
    };
    client
        .notify_task_review(
            project_id.as_str(),
            task.id.as_str(),
            result,
            review_note,
            &task.created_by,
            task.source_session_id.as_deref(),
            task.assignee.as_deref(),
            &task.title,
        )
        .await;
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewTaskRequest {
    pub approved: bool,
    /// 审核正文（拒绝理由 / 批准附言）。字段名沿用既有客户端契约
    /// （Desktop `reviewTask()`、Mobile），服务端把它落到活动流而不是丢弃。
    #[serde(default)]
    pub _comment: Option<String>,
}

// ────────────────────────────────────────────────────────────────────────────
// GET|POST /tasks/:tid/activity
// ────────────────────────────────────────────────────────────────────────────

/// 任务活动历史（提交 / 审核 / 回复），按时间升序。
#[tracing::instrument(skip(state))]
pub async fn list_activity(
    State(state): State<ApiState>,
    Path(tid): Path<String>,
    Query(page): Query<crate::api::page::PageQuery>,
) -> Result<Json<crate::api::page::ListPage<TaskActivity>>, crate::error::PmError> {
    let tid = tid.parse::<TaskId>()?;
    let entries = state.store.list_activity(&tid).await?;
    Ok(Json(crate::api::page::ListPage::of(
        entries,
        page.offset,
        page.limit,
    )))
}

/// 追加一条回复（人类在任务面上回复 Agent 的提交）。
///
/// 回复**不是**状态变更：不动 `status` / `review_status`，只进活动流，
/// 所以它和审核是两个动作——批准/拒绝走 `/review`，纯回复走这里。
#[tracing::instrument(skip(state, input))]
pub async fn add_activity(
    State(state): State<ApiState>,
    Path(tid): Path<String>,
    headers: axum::http::HeaderMap,
    Json(input): Json<AddActivityRequest>,
) -> Result<Json<TaskActivity>, crate::error::PmError> {
    let tid = tid.parse::<TaskId>()?;
    let actor = headers.get("x-actor").and_then(|v| v.to_str().ok()).ok_or(
        crate::error::PmError::Internal("missing X-Actor header".to_string()),
    )?;
    let entry = state
        .store
        .add_task_comment(&tid, &input.text, actor)
        .await?;
    Ok(Json(entry))
}

#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AddActivityRequest {
    pub text: String,
}

// ────────────────────────────────────────────────────────────────────────────
// GET /tasks/:tid/children
// ────────────────────────────────────────────────────────────────────────────

#[tracing::instrument(skip(state))]
pub async fn list_children(
    State(state): State<ApiState>,
    Path(tid): Path<String>,
    Query(page): Query<crate::api::page::PageQuery>,
) -> Result<Json<crate::api::page::ListPage<Task>>, crate::error::PmError> {
    let tid = tid.parse::<TaskId>()?;
    let children = state.store.list_children(&tid).await?;
    Ok(Json(crate::api::page::ListPage::of(
        children,
        page.offset,
        page.limit,
    )))
}

/// 待导出辅助：review_status 类型别名（避免 handler 引用未使用项）。
#[allow(dead_code)]
pub type _ReviewStatus = ReviewStatus;

// ────────────────────────────────────────────────────────────────────────────
// Design 27 §5.4 / §2.1 T2-a — group-chat dispatch & context close
// ────────────────────────────────────────────────────────────────────────────

/// Provisioner from the Gateway config; `None` when PM runs without
/// `--gateway-url` (single-component dev) — every dispatch/close hook
/// degrades to a no-op there.
pub(crate) fn provisioner(
    gateway: &Option<(String, Option<String>)>,
) -> Option<crate::gateway_client::GatewayClient> {
    gateway
        .as_ref()
        .map(|(url, token)| crate::gateway_client::GatewayClient::new(url.clone(), token.clone()))
}

/// End the assignee agents' logical execution contexts for `tasks`
/// (§2.1 T2-a). Only agent-assigned tasks have a context to close.
pub(crate) async fn close_task_contexts(
    gateway_infra: &Option<(String, Option<String>)>,
    tasks: impl IntoIterator<Item = (ProjectId, Task)>,
) {
    let Some(gateway) = provisioner(gateway_infra) else {
        return;
    };
    for (pid, task) in tasks {
        let Some(assignee) = task.assignee.as_deref() else {
            continue;
        };
        if assignee == "human" {
            continue;
        }
        gateway
            .close_task_context(pid.as_str(), task.id.as_str(), assignee)
            .await;
    }
}

/// PATCH/review convenience: only a *transition into* a terminal status
/// ends the context (`done` / `rejected` / `cancelled`).
async fn close_task_context_if_terminal(
    gateway: &Option<(String, Option<String>)>,
    before: &Task,
    after: &Task,
) {
    if before.status == after.status {
        return;
    }
    let Some(pid) = after.project_id.clone() else {
        return;
    };
    if matches!(
        after.status,
        TaskStatus::Done | TaskStatus::Rejected | TaskStatus::Cancelled
    ) {
        close_task_contexts(gateway, [(pid, after.clone())]).await;
    }
}

// ── Tests ──────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PmConfig;
    use crate::mcp::NoopAgentDirectory;
    use crate::store::contract::PmStore;
    use crate::store::sqlite::SqlitePmStore;
    use crate::types::{CreateProject, Priority, SortOrder, TaskSort, TaskType};
    use std::sync::Arc;
    use tempfile::tempdir;

    fn test_config() -> PmConfig {
        let dir = tempdir().unwrap();
        PmConfig {
            data_dir: dir.path().to_path_buf(),
            ..Default::default()
        }
    }

    /// 两个项目、各一条任务，分别指派给两个 agent —— 跨项目查询只有
    /// `assignee` 能把它们分开。
    async fn seed(store: &SqlitePmStore) {
        for (pid_title, assignee) in [("P-a", "agent-1"), ("P-b", "agent-2")] {
            let p = store
                .create_project(
                    CreateProject {
                        title: pid_title.into(),
                        description: String::new(),
                        metadata: Default::default(),
                    },
                    "human",
                )
                .await
                .unwrap();
            // assignee 必须是项目成员（store 的 `assignee_not_project_member` 规则）。
            store
                .add_project_member(&p.id, assignee, MemberKind::Agent)
                .await
                .unwrap();
            store
                .create_task(
                    &p.id,
                    CreateTask {
                        title: format!("task for {assignee}"),
                        description: String::new(),
                        task_type: TaskType::Task,
                        priority: Priority::Normal,
                        parent_task_id: None,
                        depends_on: vec![],
                        attachment_ids: vec![],
                        assignee: Some(assignee.into()),
                        reviewer_id: None,
                        due_at: None,
                        start_at: None,
                        source_session_id: None,
                    },
                    "human",
                )
                .await
                .unwrap();
        }
    }

    fn state_with(store: SqlitePmStore) -> ApiState {
        ApiState {
            store: Arc::new(store),
            config: test_config(),
            agent_dir: Arc::new(NoopAgentDirectory),
            gateway: None,
        }
    }

    #[tokio::test]
    async fn cross_project_list_refuses_an_unfiltered_dump() {
        let store = SqlitePmStore::open(test_config()).unwrap();
        seed(&store).await;

        // 没有收窄条件 → 400，而不是把整库任务吐出来（与 MCP 同一条规则）。
        let err = list_all(State(state_with(store)), axum::extract::Query(TaskFilter::default()))
            .await
            .unwrap_err();
        assert!(
            matches!(err, crate::error::PmError::BadRequest(ref m)
                if m.contains("narrowing filter")),
            "unfiltered cross-project list must be refused: {err:?}"
        );
    }

    #[tokio::test]
    async fn assignee_filter_spans_projects() {
        let store = SqlitePmStore::open(test_config()).unwrap();
        seed(&store).await;

        let Json(tasks) = list_all(
            State(state_with(store)),
            axum::extract::Query(TaskFilter {
                assignee: Some("agent-1".into()),
                ..Default::default()
            }),
        )
        .await
        .unwrap();

        // 一个 agent 的任务散落在多个项目里，跨项目一次取回。
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks[0].task.assignee.as_deref(), Some("agent-1"));
        assert_eq!(tasks[0].task.title, "task for agent-1");
    }

    /// 两个列表口子都按 `limit`/`offset` 切片，且**不传也有默认页** —— 一页
    /// 之外的东西由 `total`/`has_more` 交代，不再靠"不传就全量"。
    #[tokio::test]
    async fn project_list_pages_and_reports_the_envelope() {
        let store = Arc::new(SqlitePmStore::open(test_config()).unwrap());
        let p = store
            .create_project(
                CreateProject {
                    title: "P".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
            )
            .await
            .unwrap();
        for i in 0..5 {
            store
                .create_task(
                    &p.id,
                    CreateTask {
                        title: format!("t-{i}"),
                        description: String::new(),
                        task_type: TaskType::Task,
                        priority: Priority::Normal,
                        parent_task_id: None,
                        depends_on: vec![],
                        attachment_ids: vec![],
                        assignee: None,
                        reviewer_id: None,
                        due_at: None,
                        start_at: None,
                        source_session_id: None,
                    },
                    "human",
                )
                .await
                .unwrap();
        }

        let state = || ApiState {
            store: store.clone(),
            config: test_config(),
            agent_dir: Arc::new(NoopAgentDirectory),
            gateway: None,
        };
        let page = |limit: Option<usize>, offset: usize| {
            let pid = p.id.as_str().to_string();
            let state = state();
            async move {
                let Json(tasks) = list(
                    State(state),
                    Path(pid),
                    axum::extract::Query(TaskFilter {
                        limit,
                        offset,
                        ..Default::default()
                    }),
                )
                .await
                .unwrap();
                tasks
            }
        };

        let all = page(None, 0).await;
        assert_eq!(
            (all.returned, all.total, all.offset, all.limit, all.has_more),
            (5, 5, 0, crate::api::page::DEFAULT_LIST_PAGE, false),
            "默认页够用时就是一页，total 仍是全集"
        );

        let first = page(Some(2), 0).await;
        assert_eq!((first.total, first.has_more), (5, true), "total 是切页前的全集");
        assert_eq!(first.len(), 2);
        let second = page(Some(2), 2).await;
        assert_eq!(second.len(), 2);
        assert!(
            first
                .iter()
                .all(|a| second.iter().all(|b| a.task.id != b.task.id)),
            "offset must move past the first page, not repeat it"
        );
        assert_eq!(page(Some(2), 4).await.len(), 1, "the tail page is short");
        assert!(!page(Some(2), 4).await.has_more);
        assert!(page(Some(2), 5).await.is_empty());
    }

    /// `with_subtasks`：`limit`/`offset` 数的是列根，子任务跟着父根整棵走 ——
    /// 桌面看板按列翻页后卡片的子任务计数与展开不能变成 0。
    #[tokio::test]
    async fn with_subtasks_pages_roots_and_carries_the_whole_subtree() {
        let store = Arc::new(SqlitePmStore::open(test_config()).unwrap());
        let p = store
            .create_project(
                CreateProject {
                    title: "P".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
            )
            .await
            .unwrap();
        let mut parent = None;
        for i in 0..3 {
            let parent_id = if i == 0 {
                None
            } else {
                parent.as_ref().map(|t: &Task| t.id.clone())
            };
            let t = store
                .create_task(
                    &p.id,
                    CreateTask {
                        title: format!("t-{i}"),
                        description: String::new(),
                        task_type: TaskType::Task,
                        priority: Priority::Normal,
                        parent_task_id: parent_id,
                        depends_on: vec![],
                        attachment_ids: vec![],
                        assignee: None,
                        reviewer_id: None,
                        due_at: None,
                        start_at: None,
                        source_session_id: None,
                    },
                    "human",
                )
                .await
                .unwrap();
            if i == 0 {
                parent = Some(t);
            }
        }

        let pid = p.id.as_str().to_string();
        let state = || ApiState {
            store: store.clone(),
            config: test_config(),
            agent_dir: Arc::new(NoopAgentDirectory),
            gateway: None,
        };
        let pid2 = pid.clone();
        let state2 = state();
        let Json(page) = list(
            State(state2),
            Path(pid2),
            axum::extract::Query(TaskFilter {
                limit: Some(1),
                with_subtasks: true,
                ..Default::default()
            }),
        )
        .await
        .unwrap();

        assert_eq!(page.total, 1, "三个任务只有一个是列根");
        assert_eq!(page.returned, 3, "整棵子树都在这一页里（不计入分页计数）");
        assert_eq!(page.items[0].task.title, "t-0");
        assert_eq!(
            page.items.iter().filter(|t| t.parent_id.is_some()).count(),
            2,
            "两个子任务跟着父根一起回来"
        );
        let _ = pid;
    }

    /// 桌面 `pm-api.ts::listProjectTaskPage` 拼出来的那条 query（`URLSearchParams`
    /// 把逗号编成 `%2C`，这里照抄）必须原样落进 `TaskFilter` —— 字段名或枚举
    /// 拼写一改这里就红。`TaskFilter` 是 `deny_unknown_fields`：客户端写错名字
    /// 在线上是 400，不会被当成"没筛"。
    #[test]
    fn desktop_list_query_maps_onto_task_filter() {
        let uri: axum::http::Uri = "http://x/tasks?limit=20&offset=40&with_subtasks=true\
&q=relay&statuses=pending%2Cin_progress&priorities=high%2Curgent&task_types=task%2Cbug\
&assignees=unassigned%2Ci-1&sort=task_type&order=desc&group_by=status&review_status=pending"
            .parse()
            .unwrap();
        let axum::extract::Query(f) =
            axum::extract::Query::<TaskFilter>::try_from_uri(&uri).unwrap();
        assert_eq!(f.limit, Some(20));
        assert_eq!(f.offset, 40);
        assert!(f.with_subtasks);
        assert_eq!(f.q.as_deref(), Some("relay"));
        assert_eq!(f.statuses.as_deref(), Some("pending,in_progress"));
        assert_eq!(f.priorities.as_deref(), Some("high,urgent"));
        assert_eq!(f.task_types.as_deref(), Some("task,bug"));
        assert_eq!(f.assignees.as_deref(), Some("unassigned,i-1"));
        assert_eq!(f.sort, Some(crate::types::TaskSort::TaskType));
        assert_eq!(f.order, Some(crate::types::SortOrder::Desc));
        assert_eq!(f.group_by, Some(crate::types::TaskSort::Status));
        assert_eq!(f.review_status, Some(ReviewStatus::Pending));
    }

    /// `with_subtasks` 的 `total` / `has_more` 必须数**列根**：本页 `returned`
    /// 是列根 + 子树，比列根总数大，拿它算 `has_more` 会得出「没有下一页」——
    /// 看板于是只能停在第 1 页，列头计数恒等于页大小。
    #[tokio::test]
    async fn with_subtasks_total_and_has_more_count_roots_not_rows() {
        let store = Arc::new(SqlitePmStore::open(test_config()).unwrap());
        let p = store
            .create_project(
                CreateProject {
                    title: "P".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
            )
            .await
            .unwrap();
        let mk = |title: String, parent: Option<TaskId>| CreateTask {
            title,
            description: String::new(),
            task_type: TaskType::Task,
            priority: Priority::Normal,
            parent_task_id: parent,
            depends_on: vec![],
            attachment_ids: vec![],
            assignee: None,
            reviewer_id: None,
            due_at: None,
            start_at: None,
            source_session_id: None,
        };
        // 3 个列根，第 1 个带一个子任务 → 4 行，列根只有 3 个。
        let root0 = store
            .create_task(&p.id, mk("r0".into(), None), "human")
            .await
            .unwrap();
        store
            .create_task(&p.id, mk("r0-child".into(), Some(root0.id.clone())), "human")
            .await
            .unwrap();
        for i in 1..3 {
            store
                .create_task(&p.id, mk(format!("r{i}"), None), "human")
                .await
                .unwrap();
        }

        let pid = p.id.as_str().to_string();
        let page = |offset: usize| {
            let pid = pid.clone();
            let store = store.clone();
            async move {
                let Json(page) = list(
                    State(ApiState {
                        store,
                        config: test_config(),
                        agent_dir: Arc::new(NoopAgentDirectory),
                        gateway: None,
                    }),
                    Path(pid),
                    axum::extract::Query(TaskFilter {
                        limit: Some(2),
                        offset,
                        with_subtasks: true,
                        ..Default::default()
                    }),
                )
                .await
                .unwrap();
                page
            }
        };

        // store 默认时间降序 → r0（带子任务）落在第 2 页，所以两页的 `returned`
        // 都是 2 但含义不同：第 1 页是两个光列根，第 2 页是一个列根 + 它的子树。
        let first = page(0).await;
        assert_eq!(first.total, 3, "total 是列根数，不是本页行数（3 根 + 1 子）");
        assert!(first.has_more, "3 个列根取 2 个，还有下一页");

        let second = page(2).await;
        assert_eq!(second.total, 3);
        assert!(!second.has_more, "列根取完了 —— 虽然 returned=2 > 剩下的 1 个根");
        let mut ids: Vec<String> = first
            .items
            .iter()
            .chain(second.items.iter())
            .map(|t| t.task.id.as_str().to_string())
            .collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), 4, "两页合起来正好是 3 根 + 1 子，没有漏也没有重");
    }

    /// 过滤/排序在**切页之前**发生：`total` 是过滤后的条数，排序键任意一列，
    /// 分组键把同组排到一起（分页因此不会把一组劈成两页）。
    #[tokio::test]
    async fn refine_filters_and_sorts_before_slicing() {
        let store = Arc::new(SqlitePmStore::open(test_config()).unwrap());
        let p = store
            .create_project(
                CreateProject {
                    title: "P".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
            )
            .await
            .unwrap();
        // 标题序（alpha < beta < gamma）与优先级序（Low < High < Urgent）刻意错开，
        // 否则"按标题排"与"按优先级分组"看起来一样，测不出是哪一条在起作用。
        for (title, description, priority) in [
            ("alpha", "needle in the body", Priority::Low),
            ("beta", "", Priority::Urgent),
            ("gamma", "", Priority::High),
        ] {
            store
                .create_task(
                    &p.id,
                    CreateTask {
                        title: title.into(),
                        description: description.into(),
                        task_type: TaskType::Task,
                        priority,
                        parent_task_id: None,
                        depends_on: vec![],
                        attachment_ids: vec![],
                        assignee: None,
                        reviewer_id: None,
                        due_at: None,
                        start_at: None,
                        source_session_id: None,
                    },
                    "human",
                )
                .await
                .unwrap();
        }

        let state = || ApiState {
            store: store.clone(),
            config: test_config(),
            agent_dir: Arc::new(NoopAgentDirectory),
            gateway: None,
        };
        let query = |filter: TaskFilter| {
            let pid = p.id.as_str().to_string();
            let state = state();
            async move {
                let Json(page) = list(State(state), Path(pid), axum::extract::Query(filter))
                    .await
                    .unwrap();
                page
            }
        };
        let titles = |page: &crate::api::page::ListPage<crate::types::TaskResponse>| {
            page.items
                .iter()
                .map(|t| t.task.title.clone())
                .collect::<Vec<_>>()
        };

        // 1) 自由文本打描述（不只是标题）：total 跟着过滤后的集合走。
        let page = query(TaskFilter {
            q: Some("needle".into()),
            ..Default::default()
        })
        .await;
        assert_eq!(titles(&page), vec!["alpha"]);
        assert_eq!(page.total, 1, "total 是过滤之后的条数");

        // 2) 多选过滤（逗号分隔）。
        let page = query(TaskFilter {
            priorities: Some("high,urgent".into()),
            ..Default::default()
        })
        .await;
        assert_eq!(page.total, 2);
        assert_eq!(
            titles(&page).len(),
            2,
            "high + urgent 两条，Low 那条不在里面"
        );

        // 3) 任意列排序 + 方向。
        let page = query(TaskFilter {
            sort: Some(TaskSort::Title),
            order: Some(SortOrder::Desc),
            limit: Some(2),
            ..Default::default()
        })
        .await;
        assert_eq!(titles(&page), vec!["gamma", "beta"], "标题降序的前两页");
        assert_eq!(page.total, 3);
        assert!(page.has_more);

        // 4) 分组键先排：不传 order 时优先级沿用缺省方向（高的在前），于是
        //    beta(Urgent) → gamma(High) → alpha(Low) —— 与纯标题序
        //    alpha/beta/gamma 不同，说明分组键真的排在 `sort` 前面。
        let page = query(TaskFilter {
            group_by: Some(TaskSort::Priority),
            sort: Some(TaskSort::Title),
            ..Default::default()
        })
        .await;
        assert_eq!(titles(&page), vec!["beta", "gamma", "alpha"]);
    }
}
