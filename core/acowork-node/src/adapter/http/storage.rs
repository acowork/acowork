//! `GET /storage/report` + `POST /storage/cleanup` — the HTTP adapter for
//! the node's storage capability (ADR-123).
//!
//! Protocol translation only: the rows, the fan-out and the selection
//! rules live in [`crate::service::storage`] and its implementation. This
//! file owns the route table, the node-token guard and the error → status
//! mapping.
//!
//! Auth is the node's boundary: the router is guarded by the node-token
//! middleware ([`crate::middleware::common::auth`]), so a caller must
//! present the Gateway's node token (ADR-055 §6.8). Cleanup deletes
//! files, so it must not be reachable by anyone who can open the port.

use std::sync::Arc;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;

use acowork_core::storage::{CleanupRequest, CleanupResult, StorageReport};

use crate::middleware::domain::runtime_directory::StateRuntimePorts;
use crate::middleware::domain::storage::NodeStorageService;
use crate::service::storage::{StorageError, StorageService};
use crate::adapter::http::state::NodeHttpState;

/// The service handle the routes call.
type SharedStorage = Arc<dyn StorageService>;

/// The deterministic status for each refusal.
fn status_of(error: &StorageError) -> StatusCode {
    match error {
        StorageError::EmptySelection | StorageError::UnknownCategory(_) => StatusCode::BAD_REQUEST,
        StorageError::NotCleanable(_) => StatusCode::CONFLICT,
    }
}

/// `GET /storage/report`.
async fn storage_report(State(service): State<SharedStorage>) -> Json<StorageReport> {
    Json(service.report().await)
}

/// `POST /storage/cleanup`.
async fn storage_cleanup(
    State(service): State<SharedStorage>,
    Json(req): Json<CleanupRequest>,
) -> Result<Json<CleanupResult>, StatusCode> {
    service
        .cleanup(req)
        .await
        .map(Json)
        .map_err(|e| status_of(&e))
}

/// Routes for the node HTTP listener (`:19900`).
///
/// The composition root for this capability: it wires the process-table
/// port provider into the domain implementation and hands the routes a
/// trait object, so the handlers cannot reach around the service.
pub fn router(state: NodeHttpState) -> axum::Router {
    use axum::routing::{get, post};
    let identity = state.identity.clone();
    let service: SharedStorage = Arc::new(NodeStorageService::new(
        state.config.home.clone(),
        state.config.packages_dir(),
        Arc::new(StateRuntimePorts::new(state.node.clone())),
    ));
    let router = axum::Router::new()
        .route("/storage/report", get(storage_report))
        .route("/storage/cleanup", post(storage_cleanup))
        .with_state(service);
    crate::middleware::common::auth::guard(router, identity)
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use tower::ServiceExt;

    use super::*;

    fn request(method: &str, uri: &str, token: Option<&str>, body: Body) -> axum::http::Request<Body> {
        let mut builder = axum::http::Request::builder().uri(uri).method(method);
        if let Some(token) = token {
            builder = builder.header("X-ACowork-Node-Token", token);
        }
        builder
            .header("content-type", "application/json")
            .body(body)
            .unwrap()
    }

    /// Regression: this router used to be merged onto `:19900` without
    /// any token check — the module comment claimed the shared listener
    /// was the boundary, but mounting a router does not authenticate it.
    /// Cleanup deletes files, so the hole was a write hole.
    #[tokio::test]
    async fn report_and_cleanup_refuse_a_missing_or_wrong_token() {
        for token in [None, Some("wrong-token")] {
            let report = router(crate::test_support::http_state(Some("secret-token")))
                .oneshot(request("GET", "/storage/report", token, Body::empty()))
                .await
                .unwrap();
            assert_eq!(report.status(), StatusCode::FORBIDDEN);

            let cleanup = router(crate::test_support::http_state(Some("secret-token")))
                .oneshot(request(
                    "POST",
                    "/storage/cleanup",
                    token,
                    Body::from(r#"{"ids":["node-logs"]}"#),
                ))
                .await
                .unwrap();
            assert_eq!(cleanup.status(), StatusCode::FORBIDDEN);
        }
    }

    #[tokio::test]
    async fn both_routes_refuse_everything_before_enrollment() {
        let report = router(crate::test_support::http_state(None))
            .oneshot(request("GET", "/storage/report", Some("anything"), Body::empty()))
            .await
            .unwrap();
        assert_eq!(report.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn the_matching_token_reaches_the_handler() {
        let report = router(crate::test_support::http_state(Some("secret-token")))
            .oneshot(request(
                "GET",
                "/storage/report",
                Some("secret-token"),
                Body::empty(),
            ))
            .await
            .unwrap();
        assert_eq!(report.status(), StatusCode::OK);

        // An empty id list is the service's own refusal — proof the gate
        // let the request through to routing rather than answering for it.
        let cleanup = router(crate::test_support::http_state(Some("secret-token")))
            .oneshot(request(
                "POST",
                "/storage/cleanup",
                Some("secret-token"),
                Body::from(r#"{"ids":[]}"#),
            ))
            .await
            .unwrap();
        assert_eq!(cleanup.status(), StatusCode::BAD_REQUEST);
    }

    /// The error → status mapping is the adapter's own contract.
    #[test]
    fn refusals_map_to_the_documented_statuses() {
        assert_eq!(status_of(&StorageError::EmptySelection), StatusCode::BAD_REQUEST);
        assert_eq!(
            status_of(&StorageError::UnknownCategory("x".into())),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            status_of(&StorageError::NotCleanable("packages".into())),
            StatusCode::CONFLICT
        );
    }

    /// A data category is a 409 through the wire, not a 400.
    #[tokio::test]
    async fn cleaning_a_data_category_answers_conflict() {
        let resp = router(crate::test_support::http_state(Some("secret-token")))
            .oneshot(request(
                "POST",
                "/storage/cleanup",
                Some("secret-token"),
                Body::from(r#"{"ids":["packages"]}"#),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::CONFLICT);
    }
}
