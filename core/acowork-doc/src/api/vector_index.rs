//! Vector index status + catch-up trigger (Docs settings card).

use axum::extract::Query;
use axum::http::HeaderMap;
use axum::Json;
use serde::Deserialize;

use crate::api::{actor_from, ApiError, ApiResult, ApiState};
use crate::service::vector_index::VectorIndexStatus;

#[derive(Debug, Deserialize)]
pub struct StatusParams {
    /// Scope coverage counts to one library. Omit = whole tree.
    #[serde(default)]
    pub library_id: Option<String>,
}

/// `GET /vector-index/status?library_id=`
pub async fn status(
    state: ApiState,
    headers: HeaderMap,
    Query(q): Query<StatusParams>,
) -> ApiResult<Json<VectorIndexStatus>> {
    let _actor = actor_from(&headers);
    let library_id = q.library_id.filter(|s| !s.is_empty());
    let snap = state
        .vectors
        .status(&state.store, library_id.as_deref())
        .await
        .map_err(ApiError::from)?;
    Ok(Json(snap))
}

#[derive(Debug, Deserialize)]
pub struct CatchUpBody {
    #[serde(default)]
    pub library_id: Option<String>,
}

/// `POST /vector-index/catch-up` — enqueue a background catch-up pass.
pub async fn catch_up(
    state: ApiState,
    headers: HeaderMap,
    Json(body): Json<CatchUpBody>,
) -> ApiResult<Json<serde_json::Value>> {
    let _actor = actor_from(&headers);
    let library_id = body.library_id.filter(|s| !s.is_empty());
    state.vectors.enqueue_catch_up(library_id.clone());
    Ok(Json(serde_json::json!({
        "queued": true,
        "library_id": library_id,
    })))
}
