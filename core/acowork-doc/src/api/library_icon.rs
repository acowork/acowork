//! Library custom-icon handlers — upload / list / serve image assets.
//!
//! Physical bytes live at `{data_dir}/{dir_id}/.icon/icon-NN.{ext}`; the
//! relative `?path=` / `DirMeta.icon` namespace is `{dir_id}/icon/icon-NN.{ext}`.
//!
//! - `POST /libraries/{dir_id}/icon`
//! - `GET  /libraries/{dir_id}/icon-assets`
//! - `GET  /libraries/{dir_id}/icon-file?path=`

use std::collections::BTreeSet;

use axum::body::Body;
use axum::extract::{Multipart, Path, Query};
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE};
use axum::http::{HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};

use crate::api::{actor_from, ApiError, ApiResult, ApiState};
use crate::error::DocError;
use crate::limit::UPLOAD_CEILING;
use crate::path::validate_dir_id;
use crate::service::acl::AclTarget;
use crate::types::{AclRole, ROOT_DIR_ID};

/// Allowed upload extensions (must match store-side `icon_content_type`).
const ICON_EXTS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp", "svg"];

/// Soft ceiling for a single icon upload (well under the import ceiling).
const ICON_MAX_BYTES: usize = 2 * 1024 * 1024;

fn rel_prefix(dir_id: &str) -> String {
    format!("{dir_id}/icon/")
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

fn ensure_library_id(dir_id: &str) -> ApiResult<()> {
    validate_dir_id(dir_id)?;
    if dir_id == ROOT_DIR_ID {
        return Err(ApiError::from(DocError::BadRequest(String::from(
            "the root is not a library",
        ))));
    }
    Ok(())
}

#[derive(Debug, Serialize)]
pub struct IconAssetEntry {
    pub relative_path: String,
}

#[derive(Debug, Serialize)]
pub struct IconAssetsResponse {
    pub assets: Vec<IconAssetEntry>,
}

#[derive(Debug, Deserialize)]
pub struct IconFileQuery {
    pub path: String,
}

async fn read_multipart_file(mut multipart: Multipart) -> ApiResult<(String, Vec<u8>)> {
    let mut filename: Option<String> = None;
    let mut bytes: Option<Vec<u8>> = None;

    while let Some(field) = multipart
        .next_field()
        .await
        .map_err(|e| ApiError::from(DocError::BadRequest(format!("read field: {e}"))))?
    {
        if field.name() == Some("file") {
            filename = field.file_name().map(|s| s.to_string());
            bytes = Some(
                field
                    .bytes()
                    .await
                    .map_err(|e| ApiError::from(DocError::BadRequest(format!("read bytes: {e}"))))?
                    .to_vec(),
            );
            break;
        }
    }

    let bytes = bytes.ok_or_else(|| {
        ApiError::from(DocError::BadRequest(String::from("missing 'file' field")))
    })?;
    if bytes.is_empty() {
        return Err(ApiError::from(DocError::BadRequest(String::from(
            "file is empty",
        ))));
    }
    if bytes.len() > ICON_MAX_BYTES {
        return Err(ApiError::from(DocError::PayloadTooLarge {
            size: Some(bytes.len()),
            max: ICON_MAX_BYTES,
        }));
    }
    // Keep a hard stop even if someone raises ICON_MAX_BYTES later.
    if bytes.len() > UPLOAD_CEILING {
        return Err(ApiError::from(DocError::PayloadTooLarge {
            size: Some(bytes.len()),
            max: UPLOAD_CEILING,
        }));
    }

    let ext = std::path::Path::new(&filename.unwrap_or_default())
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_else(|| "png".to_string());
    if !is_allowed_ext(&ext) {
        return Err(ApiError::from(DocError::BadRequest(format!(
            "unsupported icon extension: {ext}"
        ))));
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

/// `POST /libraries/{dir_id}/icon` — upload a custom icon image.
pub async fn upload(
    state: ApiState,
    headers: HeaderMap,
    Path(dir_id): Path<String>,
    multipart: Multipart,
) -> ApiResult<Json<IconAssetEntry>> {
    let actor = actor_from(&headers);
    ensure_library_id(&dir_id)?;
    state
        .acl
        .check(&actor, AclTarget::Dir(&dir_id), AclRole::Edit)
        .await
        .map_err(ApiError::from)?;

    let (ext, bytes) = read_multipart_file(multipart).await?;
    // `list_library_icons` loads the index first → missing dir is a 404.
    let existing = state
        .dirs
        .list_library_icons(&dir_id)
        .await
        .map_err(ApiError::from)?;
    let name = next_icon_name(&existing, &ext);
    state
        .dirs
        .write_library_icon(&dir_id, &name, &bytes)
        .await
        .map_err(ApiError::from)?;
    let relative_path = format!("{}{name}", rel_prefix(&dir_id));
    tracing::info!(path = %relative_path, "library icon uploaded");
    Ok(Json(IconAssetEntry { relative_path }))
}

/// `GET /libraries/{dir_id}/icon-assets` — list uploaded custom icons.
pub async fn list_assets(
    state: ApiState,
    headers: HeaderMap,
    Path(dir_id): Path<String>,
) -> ApiResult<Json<IconAssetsResponse>> {
    let actor = actor_from(&headers);
    ensure_library_id(&dir_id)?;
    state
        .acl
        .check(&actor, AclTarget::Dir(&dir_id), AclRole::View)
        .await
        .map_err(ApiError::from)?;

    let prefix = rel_prefix(&dir_id);
    let names = state
        .dirs
        .list_library_icons(&dir_id)
        .await
        .map_err(ApiError::from)?;
    let assets = names
        .into_iter()
        .map(|n| IconAssetEntry {
            relative_path: format!("{prefix}{n}"),
        })
        .collect();
    Ok(Json(IconAssetsResponse { assets }))
}

/// `GET /libraries/{dir_id}/icon-file?path=` — serve a custom icon's bytes.
pub async fn serve(
    state: ApiState,
    headers: HeaderMap,
    Path(dir_id): Path<String>,
    Query(q): Query<IconFileQuery>,
) -> ApiResult<Response> {
    let actor = actor_from(&headers);
    ensure_library_id(&dir_id)?;
    state
        .acl
        .check(&actor, AclTarget::Dir(&dir_id), AclRole::View)
        .await
        .map_err(ApiError::from)?;

    let relative = q.path.trim_start_matches('/');
    let prefix = rel_prefix(&dir_id);
    let name = relative
        .strip_prefix(prefix.as_str())
        .ok_or_else(|| {
            ApiError::from(DocError::BadRequest(String::from(
                "icon path outside library namespace",
            )))
        })?;
    if name.is_empty() || name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err(ApiError::from(DocError::PathTraversal(name.to_string())));
    }
    let (content_type, bytes) = state
        .dirs
        .read_library_icon(&dir_id, name)
        .await
        .map_err(ApiError::from)?
        .ok_or_else(|| ApiError::from(DocError::BadRequest(format!("icon not found: {name}"))))?;
    Ok(serve_bytes(content_type, bytes))
}
