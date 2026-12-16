//! Search REST handler (design §4: `GET /api/search?keyword=`).

use axum::extract::Query;
use axum::http::HeaderMap;
use axum::Json;
use serde::Deserialize;

use crate::api::{actor_from, ApiError, ApiResult, ApiState};
use crate::service::search::{SearchMode, SearchQuery, SearchService};
use crate::types::SearchHit;

#[derive(Debug, Deserialize)]
pub struct SearchParams {
    pub keyword: String,
    #[serde(default = "default_limit")]
    pub limit: usize,
    /// Scope to one library (top-level dir id). Omit = whole tree.
    #[serde(default)]
    pub library_id: Option<String>,
    /// `title` | `content` | `both` (default) | `vector`.
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub case_sensitive: Option<bool>,
    #[serde(default)]
    pub whole_word: Option<bool>,
}

fn default_limit() -> usize {
    20
}

/// `GET /search?keyword=...&limit=...&library_id=...&mode=...`
pub async fn search(
    state: ApiState,
    headers: HeaderMap,
    Query(q): Query<SearchParams>,
) -> ApiResult<Json<Vec<SearchHit>>> {
    let actor = actor_from(&headers);
    let query = SearchQuery {
        keyword: q.keyword,
        limit: q.limit,
        library_id: q.library_id.filter(|s| !s.is_empty()),
        mode: SearchMode::parse(q.mode.as_deref()),
        case_sensitive: q.case_sensitive.unwrap_or(false),
        whole_word: q.whole_word.unwrap_or(false),
    };
    let hits = state
        .search
        .search(&query)
        .await
        .map_err(ApiError::from)?;
    // A hit leaks title + snippet, so it must be `view`-visible (design §9).
    let mut visible = Vec::with_capacity(hits.len());
    for h in hits {
        if state.acl.can_view_doc(&actor, &h.doc_id).await {
            visible.push(h);
        }
    }
    Ok(Json(visible))
}
