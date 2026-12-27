//! Workspace HTTP — thin Axum adapters over Host
//! [`RuntimeWorkspaceQueryService`] / [`RuntimeWorkspaceMutationService`].

use std::sync::Arc;

use acowork_runtime::middleware::domain::workspace::workspace_mutation_impl::RuntimeWorkspaceMutationService;
use acowork_runtime::middleware::domain::workspace::workspace_query_impl::RuntimeWorkspaceQueryService;
use acowork_runtime::service::workspace_mutation::{
    CreateFileBody, FilePathQuery, PathOnlyBody, PromptFileBody, WorkspaceEntryInput,
    WorkspaceMutationService, WriteFileBody,
};
use acowork_runtime::service::workspace_query::{
    ListTreeParams, WorkspaceError, WorkspaceQueryService,
};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use tokio::sync::Mutex;

#[derive(Clone)]
pub struct WorkspaceState {
    pub query: Arc<Mutex<RuntimeWorkspaceQueryService>>,
    pub mutation: Arc<Mutex<RuntimeWorkspaceMutationService>>,
}

pub fn workspace_router(
    query: Arc<Mutex<RuntimeWorkspaceQueryService>>,
    mutation: Arc<Mutex<RuntimeWorkspaceMutationService>>,
) -> Router {
    let state = WorkspaceState { query, mutation };
    Router::new()
        // Host parity: list + create + update + delete (Desktop Add Workspace
        // POSTs here — without it the button appears to do nothing / 405).
        .route("/workspaces", get(list_workspaces).post(create_workspace))
        .route(
            "/workspaces/{ws_id}",
            axum::routing::put(update_workspace).delete(delete_workspace),
        )
        .route(
            "/workspaces/{ws_id}/prompt-file",
            axum::routing::put(set_prompt_file),
        )
        .route("/workspaces/tree", get(list_tree))
        .route(
            "/workspaces/file",
            get(read_file)
                .post(create_file)
                .put(write_file)
                .delete(delete_file),
        )
        .with_state(state)
}

fn workspace_err(err: WorkspaceError) -> (StatusCode, Json<serde_json::Value>) {
    let status =
        StatusCode::from_u16(err.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (
        status,
        Json(serde_json::json!({ "error": err.to_string() })),
    )
}

async fn list_workspaces(
    State(state): State<WorkspaceState>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let svc = state.query.lock().await;
    svc.list_workspaces()
        .await
        .map(Json)
        .map_err(workspace_err)
}

async fn create_workspace(
    State(state): State<WorkspaceState>,
    Json(body): Json<WorkspaceEntryInput>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let svc = state.mutation.lock().await;
    match svc.create_workspace(body).await {
        Ok(r) => Ok(Json(
            r.entry.unwrap_or(serde_json::json!({ "created": r.ok })),
        )),
        Err(e) => Err(workspace_err(e)),
    }
}

async fn update_workspace(
    State(state): State<WorkspaceState>,
    Path(ws_id): Path<String>,
    Json(body): Json<WorkspaceEntryInput>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let svc = state.mutation.lock().await;
    match svc.update_workspace(&ws_id, body).await {
        Ok(r) => Ok(Json(
            r.entry.unwrap_or(serde_json::json!({ "updated": r.ok })),
        )),
        Err(e) => Err(workspace_err(e)),
    }
}

async fn delete_workspace(
    State(state): State<WorkspaceState>,
    Path(ws_id): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let svc = state.mutation.lock().await;
    match svc.delete_workspace(&ws_id).await {
        Ok(_) => Ok(Json(serde_json::json!({ "deleted": true, "ws_id": ws_id }))),
        Err(e) => Err(workspace_err(e)),
    }
}

async fn set_prompt_file(
    State(state): State<WorkspaceState>,
    Path(ws_id): Path<String>,
    Json(body): Json<PromptFileBody>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let svc = state.mutation.lock().await;
    match svc.set_prompt_file(&ws_id, body).await {
        Ok(_) => Ok(Json(serde_json::json!({ "ok": true, "ws_id": ws_id }))),
        Err(e) => Err(workspace_err(e)),
    }
}

async fn list_tree(
    State(state): State<WorkspaceState>,
    Query(params): Query<ListTreeParams>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let svc = state.query.lock().await;
    svc.list_tree(&params).await.map(Json).map_err(workspace_err)
}

async fn read_file(
    State(state): State<WorkspaceState>,
    Query(params): Query<FilePathQuery>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let svc = state.query.lock().await;
    let read_params = (&params).into();
    svc.read_file(&read_params)
        .await
        .map(Json)
        .map_err(workspace_err)
}

async fn create_file(
    State(state): State<WorkspaceState>,
    Query(q): Query<FilePathQuery>,
    Json(body): Json<CreateFileBody>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let svc = state.mutation.lock().await;
    svc.create_file(
        body,
        q.workspace_id.as_deref(),
        if q.path.is_empty() {
            None
        } else {
            Some(q.path.as_str())
        },
    )
    .await
    .map(|r| (StatusCode::CREATED, Json(r)))
    .map_err(workspace_err)
}

async fn write_file(
    State(state): State<WorkspaceState>,
    Query(q): Query<FilePathQuery>,
    Json(body): Json<WriteFileBody>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let svc = state.mutation.lock().await;
    svc.write_file(q, body)
        .await
        .map(Json)
        .map_err(workspace_err)
}

async fn delete_file(
    State(state): State<WorkspaceState>,
    Query(q): Query<FilePathQuery>,
    body: Option<Json<PathOnlyBody>>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let mut body = body.map(|Json(b)| b).unwrap_or_default();
    let svc = state.mutation.lock().await;
    let ws = q
        .workspace_id
        .clone()
        .or_else(|| body.workspace_id.clone());
    if body.path.is_none() && !q.path.is_empty() {
        body.path = Some(q.path);
    }
    svc.delete_file(ws.as_deref(), body)
        .await
        .map(Json)
        .map_err(workspace_err)
}
