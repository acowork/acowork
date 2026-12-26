//! `workflows` handlers — peer of [`super::projects`] (design 36 M1).
//! Internal paths omit the `/api` prefix; public URLs are `/api/pm/workflows/*`.

use axum::Json;
use axum::extract::{Path, Query, State};

use crate::types::{
    AddWorkflowMember, CreateWorkflow, MemberKind, UpdateWorkflow, Workflow, WorkflowDefinition,
    WorkflowId, WorkflowRun, WorkflowRunDetail, WorkflowRunId, WorkflowStatus,
};

use super::ApiState;

#[tracing::instrument(skip(state))]
pub async fn list(
    State(state): State<ApiState>,
    headers: axum::http::HeaderMap,
    Query(page): Query<super::page::PageQuery>,
) -> Result<Json<super::page::ListPage<Workflow>>, crate::error::PmError> {
    let workflows = state.store.list_workflows().await?;
    let (actor, is_admin) = super::caller(&headers);
    // 过滤先于分页，与 `/projects` 同一条规则。
    let visible = workflows
        .into_iter()
        .filter(|w| w.is_visible_to(actor, is_admin))
        .collect();
    Ok(Json(super::page::ListPage::of(
        visible,
        page.offset,
        page.limit,
    )))
}

#[tracing::instrument(skip(state))]
pub async fn counts(
    State(state): State<ApiState>,
) -> Result<Json<Vec<crate::types::WorkflowCounts>>, crate::error::PmError> {
    Ok(Json(state.store.workflow_counts().await?))
}

#[tracing::instrument(skip(state, input))]
pub async fn create(
    State(state): State<ApiState>,
    headers: axum::http::HeaderMap,
    Json(input): Json<CreateWorkflow>,
) -> Result<Json<Workflow>, crate::error::PmError> {
    let created_by = headers
        .get("x-actor")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unknown");
    let workflow = state
        .store
        .create_workflow_as(input, created_by, MemberKind::User)
        .await?;
    // Same group-chat provisioning as projects: workflow id is the group key.
    if let Some((gw_url, token)) = &state.gateway {
        let provisioner = crate::gateway_client::GatewayClient::new(gw_url.clone(), token.clone());
        let wid = workflow.id.as_str().to_string();
        let title = workflow.title.clone();
        let participants = group_participants(&workflow);
        let owner = workflow.owner().to_string();
        tokio::spawn(async move {
            provisioner
                .ensure_group(&wid, &title, &participants, &owner)
                .await;
        });
    }
    // The workflow's document directory (`Workflows/<id>`) is as automatic as
    // its group chat: created here so a member finds `doc_path` usable on the
    // first task, best-effort for the same reason.
    crate::workflow_docs::sync_for(&state.gateway, &workflow);
    Ok(Json(workflow))
}

/// 项目 / 工作流共用的群聊中间件（见 [`crate::group_chat`]）。
///
/// 这三个 wrapper 保留原签名，因为调用点（`dispatch` / `server` / 旧测试）仍按
/// 容器类型调用；**实现**只有一份，在中间件里 —— 两个面各写一份「参与者 =
/// owner ∪ members」的下场，是某天只有一边漏掉 owner，而 `sync_group` 是收敛
/// 语义，等于把人类 owner 从自己的群里踢出去。
pub(crate) fn group_participants(workflow: &Workflow) -> Vec<String> {
    crate::group_chat::GroupChatSpec::for_workflow(workflow).participants
}

/// 把工作流的群事实（名单 / owner / 标题）推给 chat 域。
///
/// 取 `gateway` 句柄而不是 `&ApiState`，因为 workflow MCP 面持有自己的 state
/// 类型；两个面必须走同一条同步路径（design 36 §6）。
pub(crate) fn sync_group_chat(gateway: &Option<(String, Option<String>)>, workflow: &Workflow) {
    // Same rule as the project twin (`api::projects::sync_group_chat`): an
    // archived container is not re-provisioned — its channel is the members'
    // to delete, and a push would resurrect it (and clear the delete stamp).
    if workflow.status == WorkflowStatus::Archived {
        return;
    }
    crate::group_chat::sync(
        gateway,
        crate::group_chat::GroupChatSpec::for_workflow(workflow),
    );
}

/// 告诉 chat 域「这个工作流已删除」（重试窗口见中间件文档）。
pub(crate) fn mark_group_deleted(gateway: &Option<(String, Option<String>)>, wid: &WorkflowId) {
    crate::group_chat::mark_deleted(gateway, wid.as_str());
}

fn require_governance(
    headers: &axum::http::HeaderMap,
    workflow: &Workflow,
    action: &str,
) -> Result<(), crate::error::PmError> {
    let (actor, is_admin) = super::caller(headers);
    if workflow.can_govern(actor, is_admin) {
        return Ok(());
    }
    Err(crate::error::PmError::Forbidden(format!(
        "only the workflow owner or an admin can {action}"
    )))
}

#[tracing::instrument(skip(state))]
pub async fn get(
    State(state): State<ApiState>,
    Path(wid): Path<String>,
) -> Result<Json<Workflow>, crate::error::PmError> {
    let wid = wid.parse::<WorkflowId>()?;
    let workflow = state
        .store
        .get_workflow(&wid)
        .await?
        .ok_or(crate::error::PmError::WorkflowNotFound(wid.to_string()))?;
    Ok(Json(workflow))
}

#[tracing::instrument(skip(state, input))]
pub async fn update(
    State(state): State<ApiState>,
    Path(wid): Path<String>,
    headers: axum::http::HeaderMap,
    Json(input): Json<UpdateWorkflow>,
) -> Result<Json<Workflow>, crate::error::PmError> {
    let wid = wid.parse::<WorkflowId>()?;
    let before = state
        .store
        .get_workflow(&wid)
        .await?
        .ok_or_else(|| crate::error::PmError::WorkflowNotFound(wid.to_string()))?;
    require_governance(&headers, &before, "update the workflow")?;
    let workflow = state.store.update_workflow(&wid, input).await?;
    // Same §4.4 rule as `api::projects::update`: archiving makes the channel
    // deletable (the stamp travels on the transition, not only on DELETE) and
    // un-archiving makes it live again (the roster push clears the stamp).
    if workflow.status != before.status {
        if workflow.status == WorkflowStatus::Archived {
            mark_group_deleted(&state.gateway, &wid);
        } else {
            sync_group_chat(&state.gateway, &workflow);
        }
    }
    if workflow.title != before.title {
        sync_group_chat(&state.gateway, &workflow);
        crate::workflow_docs::sync_for(&state.gateway, &workflow);
    }
    Ok(Json(workflow))
}

#[tracing::instrument(skip(state))]
pub async fn delete(
    State(state): State<ApiState>,
    Path(wid): Path<String>,
    headers: axum::http::HeaderMap,
    query: axum::extract::Query<DeleteWorkflowQuery>,
) -> Result<axum::http::StatusCode, crate::error::PmError> {
    let wid = wid.parse::<WorkflowId>()?;
    let workflow = state
        .store
        .get_workflow(&wid)
        .await?
        .ok_or_else(|| crate::error::PmError::WorkflowNotFound(wid.to_string()))?;
    require_governance(&headers, &workflow, "delete the workflow")?;
    state.store.delete_workflow(&wid, query.cascade).await?;
    mark_group_deleted(&state.gateway, &wid);
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[derive(Debug, serde::Deserialize)]
pub struct DeleteWorkflowQuery {
    #[serde(default)]
    pub cascade: bool,
}

#[tracing::instrument(skip(state, input))]
pub async fn add_member(
    State(state): State<ApiState>,
    Path(wid): Path<String>,
    headers: axum::http::HeaderMap,
    Json(input): Json<AddWorkflowMember>,
) -> Result<Json<Workflow>, crate::error::PmError> {
    let wid = wid.parse::<WorkflowId>()?;
    let current = state
        .store
        .get_workflow(&wid)
        .await?
        .ok_or_else(|| crate::error::PmError::WorkflowNotFound(wid.to_string()))?;
    require_governance(&headers, &current, "add a member")?;
    if input.kind == MemberKind::Agent && !state.agent_dir.agent_exists(&input.instance_id).await {
        return Err(crate::error::PmError::BadRequest(format!(
            "agent instance not found in agent directory: {}",
            input.instance_id
        )));
    }
    let workflow = state
        .store
        .add_workflow_member(&wid, &input.instance_id, input.kind)
        .await?;
    sync_group_chat(&state.gateway, &workflow);
    crate::workflow_docs::sync_for(&state.gateway, &workflow);
    Ok(Json(workflow))
}

#[tracing::instrument(skip(state))]
pub async fn remove_member(
    State(state): State<ApiState>,
    Path((wid, instance_id)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
) -> Result<Json<Workflow>, crate::error::PmError> {
    let wid = wid.parse::<WorkflowId>()?;
    let current = state
        .store
        .get_workflow(&wid)
        .await?
        .ok_or_else(|| crate::error::PmError::WorkflowNotFound(wid.to_string()))?;
    require_governance(&headers, &current, "remove a member")?;
    let workflow = state
        .store
        .remove_workflow_member(&wid, &instance_id)
        .await?;
    sync_group_chat(&state.gateway, &workflow);
    crate::workflow_docs::sync_for(&state.gateway, &workflow);
    Ok(Json(workflow))
}

#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferOwner {
    pub new_owner: String,
}

#[tracing::instrument(skip(state))]
pub async fn get_definition(
    State(state): State<ApiState>,
    Path(wid): Path<String>,
) -> Result<Json<WorkflowDefinition>, crate::error::PmError> {
    let wid = wid.parse::<WorkflowId>()?;
    let workflow = state
        .store
        .get_workflow(&wid)
        .await?
        .ok_or(crate::error::PmError::WorkflowNotFound(wid.to_string()))?;
    Ok(Json(workflow.definition))
}

#[tracing::instrument(skip(state, input))]
pub async fn put_definition(
    State(state): State<ApiState>,
    Path(wid): Path<String>,
    headers: axum::http::HeaderMap,
    Json(input): Json<WorkflowDefinition>,
) -> Result<Json<WorkflowDefinition>, crate::error::PmError> {
    let wid = wid.parse::<WorkflowId>()?;
    let before = state
        .store
        .get_workflow(&wid)
        .await?
        .ok_or_else(|| crate::error::PmError::WorkflowNotFound(wid.to_string()))?;
    require_governance(&headers, &before, "edit the workflow canvas")?;
    let workflow = state.store.replace_workflow_definition(&wid, input).await?;
    Ok(Json(workflow.definition))
}

#[tracing::instrument(skip(state, input))]
pub async fn transfer_owner(
    State(state): State<ApiState>,
    Path(wid): Path<String>,
    headers: axum::http::HeaderMap,
    Json(input): Json<TransferOwner>,
) -> Result<Json<Workflow>, crate::error::PmError> {
    let wid = wid.parse::<WorkflowId>()?;
    let current = state
        .store
        .get_workflow(&wid)
        .await?
        .ok_or_else(|| crate::error::PmError::WorkflowNotFound(wid.to_string()))?;
    require_governance(&headers, &current, "transfer group ownership")?;
    let workflow = state
        .store
        .transfer_workflow_owner(&wid, &input.new_owner)
        .await?;
    sync_group_chat(&state.gateway, &workflow);
    crate::workflow_docs::sync_for(&state.gateway, &workflow);
    Ok(Json(workflow))
}

/// Manual spawn (design 36 §5.3): ignore `next_run_at`, still refuse when a
/// run is already `running` (409 Conflict).
#[tracing::instrument(skip(state))]
pub async fn run_now(
    State(state): State<ApiState>,
    Path(wid): Path<String>,
    headers: axum::http::HeaderMap,
) -> Result<Json<WorkflowRun>, crate::error::PmError> {
    let wid = wid.parse::<WorkflowId>()?;
    let workflow = state
        .store
        .get_workflow(&wid)
        .await?
        .ok_or_else(|| crate::error::PmError::WorkflowNotFound(wid.to_string()))?;
    require_governance(&headers, &workflow, "start a workflow run")?;
    let run = state
        .store
        .spawn_workflow_run(&wid, chrono::Utc::now())
        .await?;
    Ok(Json(run))
}

#[tracing::instrument(skip(state))]
pub async fn list_runs(
    State(state): State<ApiState>,
    Path(wid): Path<String>,
    Query(page): Query<super::page::PageQuery>,
) -> Result<Json<super::page::ListPage<WorkflowRun>>, crate::error::PmError> {
    let wid = wid.parse::<WorkflowId>()?;
    let runs = state.store.list_workflow_runs(&wid).await?;
    Ok(Json(super::page::ListPage::of(runs, page.offset, page.limit)))
}

#[tracing::instrument(skip(state))]
pub async fn get_run(
    State(state): State<ApiState>,
    Path((wid, rid)): Path<(String, String)>,
) -> Result<Json<WorkflowRunDetail>, crate::error::PmError> {
    let wid = wid.parse::<WorkflowId>()?;
    let rid = rid.parse::<WorkflowRunId>()?;
    let detail = state
        .store
        .get_workflow_run(&wid, &rid)
        .await?
        .ok_or_else(|| crate::error::PmError::WorkflowRunNotFound(rid.to_string()))?;
    Ok(Json(detail))
}

#[tracing::instrument(skip(state))]
pub async fn cancel_run(
    State(state): State<ApiState>,
    Path((wid, rid)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
) -> Result<Json<WorkflowRun>, crate::error::PmError> {
    let wid = wid.parse::<WorkflowId>()?;
    let rid = rid.parse::<WorkflowRunId>()?;
    let workflow = state
        .store
        .get_workflow(&wid)
        .await?
        .ok_or_else(|| crate::error::PmError::WorkflowNotFound(wid.to_string()))?;
    require_governance(&headers, &workflow, "cancel a workflow run")?;
    let run = state.store.cancel_workflow_run(&wid, &rid).await?;
    Ok(Json(run))
}
