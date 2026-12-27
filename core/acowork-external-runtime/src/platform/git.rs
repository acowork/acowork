//! Git HTTP — thin Axum adapters over Host [`RuntimeGitQueryService`] (ADR-078).

use std::sync::Arc;

use acowork_runtime::middleware::domain::workspace::git_query_impl::RuntimeGitQueryService;
use acowork_runtime::service::git_query::{
    GitDiffParams, GitError, GitLogParams, GitQueryService, GitRevertParams, GitStatusParams,
};
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::{get, post};
use axum::{Json, Router};
use tokio::sync::Mutex;

#[derive(Clone)]
pub struct GitState {
    pub query: Arc<Mutex<RuntimeGitQueryService>>,
}

pub fn git_router(query: Arc<Mutex<RuntimeGitQueryService>>) -> Router {
    let state = GitState { query };
    Router::new()
        .route("/git/status", get(git_status))
        .route("/git/diff", get(git_diff))
        .route("/git/log", get(git_log))
        .route("/git/revert", post(git_revert))
        .with_state(state)
}

fn git_err(err: GitError) -> (StatusCode, Json<serde_json::Value>) {
    let status =
        StatusCode::from_u16(err.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (
        status,
        Json(serde_json::json!({ "error": err.to_string() })),
    )
}

async fn git_status(
    State(state): State<GitState>,
    Query(params): Query<GitStatusParams>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let svc = state.query.lock().await;
    svc.status(&params).await.map(Json).map_err(git_err)
}

async fn git_diff(
    State(state): State<GitState>,
    Query(params): Query<GitDiffParams>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let svc = state.query.lock().await;
    svc.diff(&params).await.map(Json).map_err(git_err)
}

async fn git_log(
    State(state): State<GitState>,
    Query(params): Query<GitLogParams>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let svc = state.query.lock().await;
    svc.log(&params).await.map(Json).map_err(git_err)
}

async fn git_revert(
    State(state): State<GitState>,
    Json(body): Json<GitRevertParams>,
) -> Result<impl IntoResponse, (StatusCode, Json<serde_json::Value>)> {
    let svc = state.query.lock().await;
    svc.revert(&body).await.map(Json).map_err(git_err)
}
