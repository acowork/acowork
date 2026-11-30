//! `icon` handlers — project- and workflow-level icon image assets.
//!
//! Internal paths omit the `/api` prefix. Physical bytes live under
//! `{data_dir}/assets/{projects|workflows}/{id}/icon/icon-NN.{ext}`; the
//! relative `?path=` namespace mirrors that layout for serve-time checks.
//!
//! - `POST /projects/{pid}/icon` / `POST /workflows/{wid}/icon`
//! - `GET  …/icon-assets`
//! - `GET  …/icon-file?path=`

use std::collections::BTreeSet;

use axum::body::Body;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;

use super::ApiState;
use crate::error::{PmError, Result};
use crate::types::{ProjectId, WorkflowId};

/// Allowed upload extensions (must match store-side `icon_content_type`).
const ICON_EXTS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "svg"];

#[derive(Clone, Copy)]
enum IconOwner {
    Project,
    Workflow,
}

impl IconOwner {
    fn rel_prefix(self, id: &str) -> String {
        match self {
            IconOwner::Project => format!("projects/{id}/icon/"),
            IconOwner::Workflow => format!("workflows/{id}/icon/"),
        }
    }
}

fn is_allowed_ext(ext: &str) -> bool {
    ICON_EXTS.contains(&ext.to_ascii_lowercase().as_str())
}

fn next_icon_name(existing: &[String], ext: &str) -> String {
    let mut used = BTreeSet::new();
    for name in existing {
        if let Some(cap) = name.strip_prefix("icon-")
            && let Some(num) = cap.split('.').next()
            && let Ok(n) = num.parse::<u32>()
        {
            used.insert(n);
        }
    }
    let mut n = 1u32;
    while used.contains(&n) {
        n = n.saturating_add(1);
    }
    format!("icon-{:02}.{}", n, ext)
}

async fn ensure_project(state: &ApiState, pid: &ProjectId) -> Result<()> {
    state
        .store
        .get_project(pid)
        .await?
        .map(|_| ())
        .ok_or_else(|| PmError::ProjectNotFound(pid.to_string()))
}

async fn ensure_workflow(state: &ApiState, wid: &WorkflowId) -> Result<()> {
    state
        .store
        .get_workflow(wid)
        .await?
        .map(|_| ())
        .ok_or_else(|| PmError::WorkflowNotFound(wid.to_string()))
}

#[derive(Debug, serde::Serialize)]
pub struct IconAssetEntry {
    pub relative_path: String,
}

#[derive(Debug, serde::Serialize)]
pub struct IconAssetsResponse {
    pub assets: Vec<IconAssetEntry>,
}

#[derive(Debug, serde::Deserialize)]
pub struct IconFileQuery {
    pub path: String,
}

async fn read_multipart_file(
    state: &ApiState,
    mut multipart: Multipart,
) -> Result<(String, Vec<u8>)> {
    let mut filename: Option<String> = None;
    let mut bytes: Option<Vec<u8>> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| PmError::Multipart(format!("read field: {e}")))?
    {
        if field.name() == Some("file") {
            filename = field.file_name().map(|s| s.to_string());
            bytes = Some(
                field
                    .bytes()
                    .await
                    .map_err(|e| PmError::Multipart(format!("read bytes: {e}")))?
                    .to_vec(),
            );
            break;
        }
    }

    let bytes = bytes.ok_or_else(|| PmError::BadRequest("missing 'file' field".to_string()))?;
    if bytes.is_empty() {
        return Err(PmError::BadRequest("file is empty".to_string()));
    }

    let max = state.config.max_attachment_size;
    if bytes.len() as u64 > max {
        return Err(PmError::AttachmentTooLarge {
            size: bytes.len() as u64,
            max,
        });
    }

    let ext = std::path::Path::new(&filename.unwrap_or_default())
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "png".to_string());
    if !is_allowed_ext(&ext) {
        return Err(PmError::AttachmentMimeRejected(ext));
    }
    Ok((ext, bytes))
}

fn serve_bytes(content_type: String, bytes: Vec<u8>) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        CONTENT_TYPE,
        HeaderValue::from_str(&content_type)
            .unwrap_or_else(|_| HeaderValue::from_static("application/octet-stream")),
    );
    headers.insert(CACHE_CONTROL, HeaderValue::from_static("public, max-age=300"));
    (StatusCode::OK, headers, Body::from(bytes)).into_response()
}

// ── Project icons ─────────────────────────────────────────────────────

pub async fn upload(
    State(state): State<ApiState>,
    Path(pid): Path<String>,
    multipart: Multipart,
) -> Result<Json<IconAssetEntry>> {
    let pid = pid.parse::<ProjectId>()?;
    ensure_project(&state, &pid).await?;
    let (ext, bytes) = read_multipart_file(&state, multipart).await?;
    let existing = state.store.list_project_icons(&pid).await?;
    let name = next_icon_name(&existing, &ext);
    state.store.write_project_icon(&pid, &name, &bytes).await?;
    let relative_path = format!("{}{}", IconOwner::Project.rel_prefix(pid.as_str()), name);
    tracing::info!(path = %relative_path, "project icon uploaded");
    Ok(Json(IconAssetEntry { relative_path }))
}

pub async fn list_assets(
    State(state): State<ApiState>,
    Path(pid): Path<String>,
) -> Result<Json<IconAssetsResponse>> {
    let pid = pid.parse::<ProjectId>()?;
    ensure_project(&state, &pid).await?;
    let prefix = IconOwner::Project.rel_prefix(pid.as_str());
    let names = state.store.list_project_icons(&pid).await?;
    let assets = names
        .into_iter()
        .map(|n| IconAssetEntry {
            relative_path: format!("{prefix}{n}"),
        })
        .collect();
    Ok(Json(IconAssetsResponse { assets }))
}

pub async fn serve(
    State(state): State<ApiState>,
    Path(pid): Path<String>,
    Query(q): Query<IconFileQuery>,
) -> Result<Response> {
    let pid = pid.parse::<ProjectId>()?;
    let relative = q.path.trim_start_matches('/');
    let prefix = IconOwner::Project.rel_prefix(pid.as_str());
    let name = relative
        .strip_prefix(prefix.as_str())
        .ok_or_else(|| PmError::BadRequest("icon path outside project namespace".to_string()))?;
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(PmError::PathTraversal(name.to_string()));
    }
    let (content_type, bytes) = state
        .store
        .read_project_icon(&pid, name)
        .await?
        .ok_or_else(|| PmError::AttachmentNotFound(name.to_string()))?;
    Ok(serve_bytes(content_type, bytes))
}

// ── Workflow icons ────────────────────────────────────────────────────

pub async fn upload_workflow(
    State(state): State<ApiState>,
    Path(wid): Path<String>,
    multipart: Multipart,
) -> Result<Json<IconAssetEntry>> {
    let wid = wid.parse::<WorkflowId>()?;
    ensure_workflow(&state, &wid).await?;
    let (ext, bytes) = read_multipart_file(&state, multipart).await?;
    let existing = state.store.list_workflow_icons(&wid).await?;
    let name = next_icon_name(&existing, &ext);
    state
        .store
        .write_workflow_icon(&wid, &name, &bytes)
        .await?;
    let relative_path = format!("{}{}", IconOwner::Workflow.rel_prefix(wid.as_str()), name);
    tracing::info!(path = %relative_path, "workflow icon uploaded");
    Ok(Json(IconAssetEntry { relative_path }))
}

pub async fn list_workflow_assets(
    State(state): State<ApiState>,
    Path(wid): Path<String>,
) -> Result<Json<IconAssetsResponse>> {
    let wid = wid.parse::<WorkflowId>()?;
    ensure_workflow(&state, &wid).await?;
    let prefix = IconOwner::Workflow.rel_prefix(wid.as_str());
    let names = state.store.list_workflow_icons(&wid).await?;
    let assets = names
        .into_iter()
        .map(|n| IconAssetEntry {
            relative_path: format!("{prefix}{n}"),
        })
        .collect();
    Ok(Json(IconAssetsResponse { assets }))
}

pub async fn serve_workflow(
    State(state): State<ApiState>,
    Path(wid): Path<String>,
    Query(q): Query<IconFileQuery>,
) -> Result<Response> {
    let wid = wid.parse::<WorkflowId>()?;
    let relative = q.path.trim_start_matches('/');
    let prefix = IconOwner::Workflow.rel_prefix(wid.as_str());
    let name = relative
        .strip_prefix(prefix.as_str())
        .ok_or_else(|| PmError::BadRequest("icon path outside workflow namespace".to_string()))?;
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(PmError::PathTraversal(name.to_string()));
    }
    let (content_type, bytes) = state
        .store
        .read_workflow_icon(&wid, name)
        .await?
        .ok_or_else(|| PmError::AttachmentNotFound(name.to_string()))?;
    Ok(serve_bytes(content_type, bytes))
}
