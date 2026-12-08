//! ADR-129 — the archive-card read surface (three levels, lazily loaded).
//!
//! The chat renders an archived stretch as a card, and the card has three levels:
//!
//! ```text
//! L1  GET /sessions/{sid}/branches?limit=&before=   goal + conclusion bubbles
//! L2  GET /sessions/{sid}/branches/{id}             the evidence list
//! L3  GET /sessions/{sid}/branches/{id}/raw?offset=&limit=   the original rows
//! ```
//!
//! Level N is only fetched when the user opens it, which is the whole point: a
//! session with 200 archives must not send 200 details on open. L1 is paged by
//! the viewport (newest first, `before` cursor), L2 is one row cached by the
//! frontend per id, L3 pages the audit copy 50 rows at a time.
//!
//! Everything here reads disk only ([`crate::branch::store`]), so a `Closed` or
//! non-resident session projects exactly like a live one — the same property
//! ADR-106 D4 relies on for rounds.
//!
//! Authorization is the round endpoints' (`authorize_read`): an archive is
//! session content and gets the session's read scope, no new rule.

use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use std::path::PathBuf;

use crate::branch::layout;
use crate::branch::store;
use crate::http::server::HttpState;
use crate::http::session_control::{authorize_read, scope_from_headers};

/// Default number of cards one L1 page holds. The viewport shows a handful; 20
/// leaves room for a scroll without making the first paint heavy.
const PAGE_DEFAULT: usize = 20;
/// Hard cap on one L1 page.
const PAGE_MAX: usize = 100;
/// L3 page size for the raw audit copy.
const RAW_PAGE: usize = 50;

fn err(status: StatusCode, message: impl Into<String>) -> (StatusCode, Json<serde_json::Value>) {
    (status, Json(serde_json::json!({ "error": message.into() })))
}

/// The `[start, end)` slice one page covers, paging toward older rows from
/// `end`. Extracted because it is the only arithmetic here and the cursor rule is
/// easy to get subtly wrong (an off-by-one either repeats a card forever or drops
/// one silently).
fn page_window(end: usize, limit: usize) -> (usize, usize) {
    (end.saturating_sub(limit), end)
}

fn session_dir(state: &HttpState, sid: &str) -> PathBuf {
    layout::session_dir(&state.work_dir.join("conversations"), sid)
}

/// `GET /sessions/{sid}/branches?limit=&before=`
///
/// Newest first. Each row carries only what an L1 card draws: id, kind, the
/// bubble pair (`goal`, `conclusion`), the round count and the timestamp. The
/// evidence list deliberately stays out — it is L2's job, and this is the
/// response that grows with the session.
#[derive(Debug, serde::Deserialize)]
pub(crate) struct ListBranchesQuery {
    #[serde(default)]
    limit: Option<usize>,
    /// Return rows older than this id (the id of the oldest card already drawn).
    /// A cursor, not an offset: the index is append-only, so an offset would
    /// shift under a concurrent archive.
    #[serde(default)]
    before: Option<String>,
}

pub(crate) async fn list_branches(
    State(state): State<HttpState>,
    Path(sid): Path<String>,
    Query(query): Query<ListBranchesQuery>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let scope = scope_from_headers(&headers);
    authorize_read(&state, &sid, &scope)?;

    let index = layout::read_index(&session_dir(&state, &sid));
    let limit = query.limit.unwrap_or(PAGE_DEFAULT).clamp(1, PAGE_MAX);

    // `before` walks toward older rows: the catalog is chronological, so
    // everything after the named id is newer and is dropped.
    let end = match query.before.as_deref() {
        Some(before) => index
            .iter()
            .position(|e| e.id == before)
            .unwrap_or(index.len()),
        None => index.len(),
    };
    let (start, end) = page_window(end, limit);
    let page = &index[start..end];

    let cards: Vec<serde_json::Value> = page
        .iter()
        .map(|entry| {
            serde_json::json!({
                "id": entry.id,
                "kind": entry.kind,
                "brief": entry.brief,
                "quality": entry.quality,
                "messages": entry.messages,
                "tokens": entry.tokens,
                "at": entry.at,
            })
        })
        .collect();

    Ok(Json(serde_json::json!({
        "cards": cards,
        // `None` means there is nothing older — the frontend stops paging.
        "next": if start > 0 { Some(page[0].id.clone()) } else { None },
        "total": index.len(),
    })))
}

/// `GET /sessions/{sid}/branches/{id}` — L2: the evidence list, one card.
pub(crate) async fn get_branch(
    State(state): State<HttpState>,
    Path((sid, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let scope = scope_from_headers(&headers);
    authorize_read(&state, &sid, &scope)?;

    let Some((entry, contract)) = store::read_branch(
        &state.work_dir.join("conversations"),
        &sid,
        id.trim().to_uppercase().as_str(),
    ) else {
        // Same shape as the round endpoints: "no such branch" and "not yours"
        // are one answer, so this cannot become an existence oracle.
        return Err(err(StatusCode::NOT_FOUND, format!("branch not found: {id}")));
    };

    Ok(Json(serde_json::json!({
        "id": entry.id,
        "kind": entry.kind,
        "quality": entry.quality,
        "goal": contract.goal,
        "conclusion": contract.conclusion,
        "evidence": contract.evidence,
        "messages": entry.messages,
        "at": entry.at,
    })))
}

/// `GET /sessions/{sid}/branches/{id}/raw?offset=&limit=` — L3: the original rows.
#[derive(Debug, serde::Deserialize)]
pub(crate) struct RawQuery {
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    limit: Option<usize>,
}

pub(crate) async fn get_branch_raw(
    State(state): State<HttpState>,
    Path((sid, id)): Path<(String, String)>,
    Query(query): Query<RawQuery>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let scope = scope_from_headers(&headers);
    authorize_read(&state, &sid, &scope)?;

    let offset = query.offset.unwrap_or(0);
    let limit = query.limit.unwrap_or(RAW_PAGE).clamp(1, RAW_PAGE);
    let Some((rows, eof)) = store::read_raw(
        &state.work_dir.join("conversations"),
        &sid,
        id.trim().to_uppercase().as_str(),
        offset,
        limit,
    ) else {
        return Err(err(StatusCode::NOT_FOUND, format!("branch not found: {id}")));
    };

    // Rows are the archived log lines verbatim (a JSON string each): L3 is the
    // "show me the original" level, so re-shaping them here would be a chance to
    // drop a field the transcript depends on.
    Ok(Json(serde_json::json!({
        "rows": rows,
        "offset": offset,
        "eof": eof,
    })))
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_walks_toward_older_rows_without_repeating_or_dropping() {
        // Newest page: the last `limit` rows.
        assert_eq!(page_window(10, 4), (6, 10));
        // `before` = position 6, so the next page ends at 6: no overlap.
        assert_eq!(page_window(6, 4), (2, 6));
        // Short catalog: the whole thing, and `start == 0` tells the caller to
        // stop paging.
        assert_eq!(page_window(3, 20), (0, 3));
        // Empty catalog.
        assert_eq!(page_window(0, 20), (0, 0));
    }
}
