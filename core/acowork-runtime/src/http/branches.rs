//! ADR-129 — the archive-card read surface (lazily loaded).
//!
//! ```text
//! L1  no request     the card is drawn by the `context_archive` tool row itself
//!                    (its arguments are the contract), so the timeline needs no
//!                    archive list endpoint at all
//! L2  GET /sessions/{sid}/branches/{id}                 kind + contract
//! L3  GET /sessions/{sid}/branches/{id}/raw?offset=&limit=   the original rows
//! ```
//!
//! A level is only fetched when the user opens it, which is the whole point: a
//! session with 200 archives must not send 200 details on open. L2 reads one
//! file (the id addresses its own contract), L3 pages the audit copy 50 rows at
//! a time.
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

/// L3 page size for the raw audit copy.
const RAW_PAGE: usize = 50;

fn err(status: StatusCode, message: impl Into<String>) -> (StatusCode, Json<serde_json::Value>) {
    (status, Json(serde_json::json!({ "error": message.into() })))
}

fn session_dir(state: &HttpState, sid: &str) -> PathBuf {
    layout::session_dir(&state.work_dir.join("conversations"), sid)
}

pub(crate) async fn get_branch(
    State(state): State<HttpState>,
    Path((sid, id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Json<serde_json::Value>, (StatusCode, Json<serde_json::Value>)> {
    let scope = scope_from_headers(&headers);
    authorize_read(&state, &sid, &scope)?;

    let Some((kind, contract)) = store::read_branch(
        &state.work_dir.join("conversations"),
        &sid,
        id.trim().to_uppercase().as_str(),
    ) else {
        // Same shape as the round endpoints: "no such branch" and "not yours"
        // are one answer, so this cannot become an existence oracle.
        return Err(err(StatusCode::NOT_FOUND, format!("branch not found: {id}")));
    };

    // Everything below comes from the contract itself: the card draws the pair
    // and the evidence list, and the timestamp is the tool row's own.
    Ok(Json(serde_json::json!({
        "id": id.trim().to_uppercase(),
        "kind": kind,
        "quality": contract.quality,
        "goal": contract.goal,
        "conclusion": contract.conclusion,
        "evidence": contract.evidence,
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
