//! `GET /fs/browse` — the HTTP adapter for node-local browsing
//! (ADR-055 L7-1).
//!
//! Protocol translation only: query parsing, the node-token guard and the
//! error → status/body mapping. The listing rules live behind
//! [`crate::service::fs_browse`].
//!
//! Guarded by the node-token middleware like every other node route:
//! browsing reads the whole machine's directory tree, which ADR-087
//! classifies as node-manage sensitive.

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::{Json, Router};
use serde::Deserialize;

use crate::middleware::domain::fs_browse::NodeFsBrowseService;
use crate::service::fs_browse::{BrowseRequest, FsBrowseError, FsBrowseResponse, FsBrowseService};
use crate::adapter::http::state::NodeHttpState;

/// Query parameters for node-local filesystem browsing.
#[derive(Debug, Deserialize, Default)]
pub struct FsBrowseQuery {
    /// Directory path to browse. Empty or "/" = root (home + common dirs).
    #[serde(default)]
    pub path: Option<String>,
    /// Include hidden entries (names starting with '.'). Forwarded by the
    /// Gateway's reverse proxy so one Desktop switch cascades to both the
    /// gateway-machine and remote-node listings.
    #[serde(default)]
    pub show_hidden: Option<bool>,
}

type SharedBrowse = Arc<dyn FsBrowseService>;

type FsError = (StatusCode, Json<serde_json::Value>);

/// The shared error body: `{"error": msg, "code": n}`.
fn error_response(status: StatusCode, msg: &str) -> FsError {
    (
        status,
        Json(serde_json::json!({ "error": msg, "code": status.as_u16() })),
    )
}

fn map_error(error: FsBrowseError) -> FsError {
    let status = match error {
        FsBrowseError::Traversal | FsBrowseError::NotADirectory(_) => StatusCode::BAD_REQUEST,
        FsBrowseError::ReadFailed(_) => StatusCode::INTERNAL_SERVER_ERROR,
    };
    error_response(status, &error.to_string())
}

/// `GET /fs/browse` — browse THIS node's filesystem directories.
async fn browse_fs(
    State(service): State<SharedBrowse>,
    Query(query): Query<FsBrowseQuery>,
) -> Result<impl IntoResponse, FsError> {
    let req = BrowseRequest {
        path: query.path.unwrap_or_default(),
        show_hidden: query.show_hidden.unwrap_or(false),
    };
    service
        .browse(req)
        .await
        .map(Json::<FsBrowseResponse>)
        .map_err(map_error)
}

/// Node-local filesystem browsing routes (ADR-055 L7-1).
pub fn router(state: NodeHttpState) -> Router {
    let identity = state.identity.clone();
    let service: SharedBrowse = Arc::new(NodeFsBrowseService::new());
    let router = Router::new()
        .route("/fs/browse", get(browse_fs))
        .with_state(service);
    crate::middleware::common::auth::guard(router, identity)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use tower::ServiceExt;

    fn browse_request(path: &str, token: Option<&str>) -> axum::http::Request<Body> {
        let mut builder = axum::http::Request::builder()
            .uri(format!("/fs/browse?path={path}"))
            .method("GET");
        if let Some(token) = token {
            builder = builder.header("X-ACowork-Node-Token", token);
        }
        builder.body(Body::empty()).unwrap()
    }

    // ── Auth boundary (ADR-055 §6.8) ──────────────────────────────────
    //
    // Regression: this router used to be merged onto `:19900` without any
    // token check, so the whole machine's directory tree was enumerable
    // by anyone who could reach `proxy_bind` (default `0.0.0.0`).

    #[tokio::test]
    async fn browse_refuses_a_missing_or_wrong_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().replace('\\', "/");
        for token in [None, Some("wrong-token")] {
            let resp = router(crate::test_support::http_state(Some("secret-token")))
                .oneshot(browse_request(&path, token))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        }
    }

    #[tokio::test]
    async fn browse_refuses_everything_before_enrollment() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_string_lossy().replace('\\', "/");
        let resp = router(crate::test_support::http_state(None))
            .oneshot(browse_request(&path, Some("anything")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn browse_with_the_matching_token_lists_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("visible.txt"), b"x").unwrap();
        let path = dir.path().to_string_lossy().replace('\\', "/");
        let resp = router(crate::test_support::http_state(Some("secret-token")))
            .oneshot(browse_request(&path, Some("secret-token")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    /// A traversal attempt is the service's refusal, rendered as the
    /// shared 400 body — not the guard answering for it.
    #[tokio::test]
    async fn a_traversal_path_answers_the_shared_error_body() {
        let resp = router(crate::test_support::http_state(Some("secret-token")))
            .oneshot(browse_request("/tmp/../etc", Some("secret-token")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
        let body = axum::body::to_bytes(resp.into_body(), 64 * 1024).await.unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["code"], 400);
        assert_eq!(json["error"], "Path traversal (..) not allowed");
    }

    #[test]
    fn read_failures_map_to_500() {
        let (status, _) = map_error(FsBrowseError::ReadFailed("boom".into()));
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
    }
}
