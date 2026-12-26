//! Search REST handler (design §4: `GET /api/search?keyword=`).

use axum::extract::Query;
use axum::http::HeaderMap;
use axum::Json;
use serde::Deserialize;

use crate::api::{actor_from, ApiError, ApiResult, ApiState};
use crate::service::search::{SearchMode, SearchQuery, SearchService};
use crate::types::SearchHit;
use acowork_core::list_page::{ListPage, MAX_LIST_PAGE};

#[derive(Debug, Deserialize)]
pub struct SearchParams {
    pub keyword: String,
    #[serde(default = "default_limit")]
    pub limit: usize,
    /// 跳过的命中数（命中已在服务层排序，切页在这里做）。
    #[serde(default)]
    pub offset: usize,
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
) -> ApiResult<Json<ListPage<SearchHit>>> {
    let actor = actor_from(&headers);
    let limit = q.limit.clamp(1, MAX_LIST_PAGE);
    let query = SearchQuery {
        keyword: q.keyword,
        // 服务层只按上限取：`offset + limit` 才够切出这一页，再多要一条 ——
        // 多出来的那条就是"还有没有下一页"。只要 `offset + limit` 的话，
        // 取满时 `total` 恰好等于取回的条数，`has_more` 恒假，翻不动第二页。
        limit: q.offset.saturating_add(limit).saturating_add(1),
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
    // 命中的总数服务层不报（向量检索给不出），所以信封的 `total` 只是
    // "这一轮拿到、且看得见的条数" —— 它是下界，页数以 `has_more` 为准（多要的
    // 那一条让 `has_more` 是准的：取满 `offset+limit+1` 就说明后面还有）。
    Ok(Json(ListPage::of(visible, q.offset, Some(limit))))
}
