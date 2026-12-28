//! Chunked session / workspace uploads (ADR-122) — Host-compatible routes.
//!
//! Desktop `upload_file` / Add-to-Chat hit `POST /sessions/{sid}/uploads` then
//! PUT chunks + complete. Without these routes the attachment chip spins forever.

use std::collections::HashMap;
use std::sync::Arc;

use acowork_core::upload::{CHUNK_BYTES, Completion, UploadError, UploadStore};
use acowork_runtime::middleware::domain::RuntimeAttachmentService;
use acowork_runtime::middleware::domain::workspace::workspace_mutation_impl::RuntimeWorkspaceMutationService;
use acowork_runtime::service::attachment::{AttachmentService, StagedUploadParams};
use acowork_runtime::service::workspace_mutation::{FilePathQuery, WorkspaceMutationService};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{head, post, put};
use axum::{Json, Router};
use serde::Deserialize;
use tokio::sync::Mutex;

/// Chunk body ceiling — same as Host (`CHUNK_BYTES + 64 KiB`).
pub const CHUNK_BODY_LIMIT: usize = CHUNK_BYTES as usize + 64 * 1024;

struct UploadStores {
    sessions: UploadStore,
    workspaces: UploadStore,
}

impl UploadStores {
    fn new(work_dir: &std::path::Path) -> Self {
        let root = work_dir.join(".uploads");
        Self {
            sessions: UploadStore::new(root.join("sessions")),
            workspaces: UploadStore::new(root.join("workspaces")),
        }
    }
}

#[derive(Clone)]
struct UploadState {
    stores: Arc<UploadStores>,
    attachment: Arc<RuntimeAttachmentService>,
    workspace_mutation: Arc<Mutex<RuntimeWorkspaceMutationService>>,
}

#[derive(Debug, Deserialize)]
struct CreateUploadBody {
    #[serde(default)]
    name: String,
    size: u64,
    sha256: String,
}

fn extension_of(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or(name);
    match base.rfind('.') {
        Some(i) if i > 0 => base[i + 1..].to_ascii_lowercase(),
        _ => String::new(),
    }
}

fn error_response(e: UploadError) -> Response {
    let status = match &e {
        UploadError::NotFound(_) => StatusCode::NOT_FOUND,
        UploadError::BadRequest(_) => StatusCode::BAD_REQUEST,
        UploadError::TooLarge { .. } => StatusCode::PAYLOAD_TOO_LARGE,
        UploadError::Conflict(_) => StatusCode::CONFLICT,
        UploadError::Checksum { .. } => StatusCode::UNPROCESSABLE_ENTITY,
        UploadError::Io(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    let mut body = serde_json::json!({ "error": e.to_string() });
    if matches!(e, UploadError::Checksum { .. }) {
        body["retry"] = serde_json::Value::String("re-put".into());
    }
    (status, Json(body)).into_response()
}

pub fn uploads_router(
    work_dir: &std::path::Path,
    workspace_mutation: Arc<Mutex<RuntimeWorkspaceMutationService>>,
) -> Router {
    let state = UploadState {
        stores: Arc::new(UploadStores::new(work_dir)),
        attachment: Arc::new(RuntimeAttachmentService::new(work_dir.to_path_buf())),
        workspace_mutation,
    };
    Router::new()
        .route("/sessions/{sid}/uploads", post(session_create))
        .route(
            "/sessions/{sid}/uploads/{upload_id}",
            head(session_head).delete(session_abort),
        )
        .route(
            "/sessions/{sid}/uploads/{upload_id}/complete",
            post(session_complete),
        )
        .route(
            "/sessions/{sid}/uploads/{upload_id}/{offset}",
            put(session_put).layer(DefaultBodyLimit::max(CHUNK_BODY_LIMIT)),
        )
        .route("/workspaces/uploads", post(workspace_create))
        .route(
            "/workspaces/uploads/{upload_id}",
            head(workspace_head).delete(workspace_abort),
        )
        .route(
            "/workspaces/uploads/{upload_id}/complete",
            post(workspace_complete),
        )
        .route(
            "/workspaces/uploads/{upload_id}/{offset}",
            put(workspace_put).layer(DefaultBodyLimit::max(CHUNK_BODY_LIMIT)),
        )
        .route("/files/{document_id}", axum::routing::get(read_file))
        .with_state(state)
}

async fn create(store: &UploadStore, body: CreateUploadBody) -> Response {
    match store.create(&body.name, body.size, &body.sha256).await {
        Ok(id) => (
            StatusCode::CREATED,
            Json(serde_json::json!({ "uploadId": id, "chunkBytes": CHUNK_BYTES })),
        )
            .into_response(),
        Err(e) => error_response(e),
    }
}

async fn put_chunk(store: &UploadStore, upload_id: &str, offset: u64, body: &[u8]) -> Response {
    match store.put(upload_id, offset, body).await {
        Ok(received) => Json(serde_json::json!({ "received": received })).into_response(),
        Err(e) => error_response(e),
    }
}

async fn head_upload(store: &UploadStore, upload_id: &str) -> Response {
    match store.head(upload_id).await {
        Ok(progress) => {
            let mut resp = Json(&progress).into_response();
            if let Ok(v) = progress.received.to_string().parse() {
                resp.headers_mut().insert(
                    axum::http::header::HeaderName::from_static("upload-offset"),
                    v,
                );
            }
            resp
        }
        Err(e) => error_response(e),
    }
}

async fn abort_upload(store: &UploadStore, upload_id: &str) -> Response {
    match store.discard(upload_id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error_response(e),
    }
}

async fn session_create(
    State(state): State<UploadState>,
    Path(_sid): Path<String>,
    Json(body): Json<CreateUploadBody>,
) -> Response {
    create(&state.stores.sessions, body).await
}

async fn session_put(
    State(state): State<UploadState>,
    Path((_sid, upload_id, offset)): Path<(String, String, u64)>,
    body: Bytes,
) -> Response {
    put_chunk(&state.stores.sessions, &upload_id, offset, &body).await
}

async fn session_head(
    State(state): State<UploadState>,
    Path((_sid, upload_id)): Path<(String, String)>,
) -> Response {
    head_upload(&state.stores.sessions, &upload_id).await
}

async fn session_abort(
    State(state): State<UploadState>,
    Path((_sid, upload_id)): Path<(String, String)>,
) -> Response {
    abort_upload(&state.stores.sessions, &upload_id).await
}

async fn session_complete(
    State(state): State<UploadState>,
    Path((_sid, upload_id)): Path<(String, String)>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let completion = match state.stores.sessions.complete(&upload_id).await {
        Ok(c) => c,
        Err(e) => return error_response(e),
    };
    let completer = match completion {
        Completion::Replay(v) => return Json(v).into_response(),
        Completion::Staged(c) => c,
    };
    let width = q.get("width").and_then(|v| v.parse().ok());
    let height = q.get("height").and_then(|v| v.parse().ok());
    let params = StagedUploadParams {
        filename: completer.name().to_string(),
        format: extension_of(completer.name()),
        staged: completer.path().to_path_buf(),
        sha256: completer.sha256().to_string(),
        size: completer.size(),
        width,
        height,
    };
    match state.attachment.adopt_staged_file(params).await {
        Ok(landed) => match serde_json::to_value(&landed) {
            Ok(json) => match completer.commit(json).await {
                Ok(result) => Json(result).into_response(),
                Err(e) => error_response(e),
            },
            Err(e) => {
                completer.abandon().await;
                error_response(UploadError::Io(e.to_string()))
            }
        },
        Err(e) => {
            completer.abandon().await;
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response()
        }
    }
}

async fn workspace_create(
    State(state): State<UploadState>,
    Json(body): Json<CreateUploadBody>,
) -> Response {
    create(&state.stores.workspaces, body).await
}

async fn workspace_put(
    State(state): State<UploadState>,
    Path((upload_id, offset)): Path<(String, u64)>,
    body: Bytes,
) -> Response {
    put_chunk(&state.stores.workspaces, &upload_id, offset, &body).await
}

async fn workspace_head(
    State(state): State<UploadState>,
    Path(upload_id): Path<String>,
) -> Response {
    head_upload(&state.stores.workspaces, &upload_id).await
}

async fn workspace_abort(
    State(state): State<UploadState>,
    Path(upload_id): Path<String>,
) -> Response {
    abort_upload(&state.stores.workspaces, &upload_id).await
}

async fn workspace_complete(
    State(state): State<UploadState>,
    Path(upload_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
) -> Response {
    let completion = match state.stores.workspaces.complete(&upload_id).await {
        Ok(c) => c,
        Err(e) => return error_response(e),
    };
    let completer = match completion {
        Completion::Replay(v) => return Json(v).into_response(),
        Completion::Staged(c) => c,
    };
    let query = FilePathQuery {
        workspace_id: q.get("workspace_id").cloned(),
        path: q.get("path").cloned().unwrap_or_default(),
        subagent: q.get("subagent").cloned(),
    };
    let staged = completer.path().to_path_buf();
    let svc = state.workspace_mutation.lock().await;
    match svc.write_file_from_staged(query, staged).await {
        Ok(resp) => {
            let json = resp
                .entry
                .unwrap_or(serde_json::json!({"written": resp.ok}));
            match completer.commit(json).await {
                Ok(result) => Json(result).into_response(),
                Err(e) => error_response(e),
            }
        }
        Err(e) => {
            completer.abandon().await;
            (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response()
        }
    }
}

async fn read_file(
    State(state): State<UploadState>,
    Path(document_id): Path<String>,
) -> Response {
    match state.attachment.read_file(&document_id).await {
        Ok(bytes) => (
            StatusCode::OK,
            [(axum::http::header::CONTENT_TYPE, "application/octet-stream")],
            bytes,
        )
            .into_response(),
        Err(e) => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}
