//! `workflows` handlers — peer of [`super::projects`] (design 36 M1).
//! Internal paths omit the `/api` prefix; public URLs are `/api/pm/workflows/*`.

use axum::Json;
use axum::extract::{Path, State};

use crate::types::{
    AddWorkflowMember, CreateWorkflow, MemberKind, UpdateWorkflow, Workflow, WorkflowDefinition,
    WorkflowId, WorkflowRun, WorkflowRunDetail, WorkflowRunId,
};

use super::ApiState;

#[tracing::instrument(skip(state))]
pub async fn list(
    State(state): State<ApiState>,
) -> Result<Json<Vec<Workflow>>, crate::error::PmError> {
    Ok(Json(state.store.list_workflows().await?))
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
    Ok(Json(workflow))
}

pub(crate) fn group_participants(workflow: &Workflow) -> Vec<String> {
    let mut participants: Vec<String> = std::iter::once(workflow.owner().to_string())
        .chain(workflow.members.iter().map(|m| m.instance_id.clone()))
        .collect();
    participants.sort();
    participants.dedup();
    participants
}

pub(crate) fn sync_group_chat(gateway: &Option<(String, Option<String>)>, workflow: &Workflow) {
    let Some((gw_url, token)) = gateway else {
        return;
    };
    let provisioner = crate::gateway_client::GatewayClient::new(gw_url.clone(), token.clone());
    let wid_str = workflow.id.as_str().to_string();
    let title = workflow.title.clone();
    let participants = group_participants(workflow);
    let owner = workflow.owner().to_string();
    tokio::spawn(async move {
        provisioner
            .sync_group(&wid_str, &title, &participants, &owner)
            .await;
    });
}

/// Tell the Gateway to drop the group chat of a deleted workflow.
///
/// Takes the `gateway` handle rather than `&ApiState` so the workflow MCP face
/// (`workflow_delete`) can share it: both delete paths must leave the same
/// state behind — a group chat attached to a workflow that no longer exists is
/// owner-undeletable, and only the Gateway can remove it.
pub(crate) fn mark_group_deleted(gateway: &Option<(String, Option<String>)>, wid: &WorkflowId) {
    let Some((gw_url, token)) = gateway else {
        return;
    };
    let client = crate::gateway_client::GatewayClient::new(gw_url.clone(), token.clone());
    let wid_str = wid.as_str().to_string();
    tokio::spawn(async move {
        let backoffs = [0u64, 10, 20, 30, 40];
        for (attempt, &delay) in backoffs.iter().enumerate() {
            if delay > 0 {
                tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
            }
            if client.mark_group_deleted(&wid_str).await {
                return;
            }
            tracing::warn!(workflow_id = %wid_str, attempt, "group delete-mark push failed — retrying");
        }
        tracing::error!(
            workflow_id = %wid_str,
            "group delete-mark never landed — the workflow's group chat stays owner-undeletable"
        );
    });
}

fn require_governance(
    headers: &axum::http::HeaderMap,
    workflow: &Workflow,
    action: &str,
) -> Result<(), crate::error::PmError> {
    let actor = headers
        .get("x-actor")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unknown");
    let is_admin = headers.get("x-actor-admin").and_then(|v| v.to_str().ok()) == Some("true");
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
    if workflow.title != before.title {
        sync_group_chat(&state.gateway, &workflow);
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
) -> Result<Json<Vec<WorkflowRun>>, crate::error::PmError> {
    let wid = wid.parse::<WorkflowId>()?;
    Ok(Json(state.store.list_workflow_runs(&wid).await?))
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
