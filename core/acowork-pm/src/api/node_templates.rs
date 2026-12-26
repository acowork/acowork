//! Shared node-library handlers (`/node-templates` — design 36 §5.2).

use axum::Json;
use axum::extract::{Path, Query, State};

use crate::types::{CreateNodeTemplate, NodeTemplate, NodeTemplateId, UpdateNodeTemplate};

use super::ApiState;

#[tracing::instrument(skip(state))]
pub async fn list(
    State(state): State<ApiState>,
    Query(page): Query<super::page::PageQuery>,
) -> Result<Json<super::page::ListPage<NodeTemplate>>, crate::error::PmError> {
    let all = state.store.list_node_templates().await?;
    Ok(Json(super::page::ListPage::of(all, page.offset, page.limit)))
}

#[tracing::instrument(skip(state, input))]
pub async fn create(
    State(state): State<ApiState>,
    headers: axum::http::HeaderMap,
    Json(input): Json<CreateNodeTemplate>,
) -> Result<Json<NodeTemplate>, crate::error::PmError> {
    let created_by = headers
        .get("x-actor")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unknown");
    let tpl = state
        .store
        .create_node_template(input, created_by)
        .await?;
    Ok(Json(tpl))
}

#[tracing::instrument(skip(state))]
pub async fn get(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<Json<NodeTemplate>, crate::error::PmError> {
    let id = id.parse::<NodeTemplateId>()?;
    let tpl = state
        .store
        .get_node_template(&id)
        .await?
        .ok_or(crate::error::PmError::NodeTemplateNotFound(id.to_string()))?;
    Ok(Json(tpl))
}

#[tracing::instrument(skip(state, input))]
pub async fn update(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(input): Json<UpdateNodeTemplate>,
) -> Result<Json<NodeTemplate>, crate::error::PmError> {
    let id = id.parse::<NodeTemplateId>()?;
    Ok(Json(state.store.update_node_template(&id, input).await?))
}

#[tracing::instrument(skip(state))]
pub async fn delete(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Result<axum::http::StatusCode, crate::error::PmError> {
    let id = id.parse::<NodeTemplateId>()?;
    state.store.delete_node_template(&id).await?;
    Ok(axum::http::StatusCode::NO_CONTENT)
}
