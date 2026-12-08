//! `GET /shell/sessions` and `DELETE /shell/sessions/{sid}` (ADR-130 §5).
//!
//! Protocol only: the service decides what a disabled node answers and
//! what counts as "no such session"; this module maps that to a status
//! code and the shell error body.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};

use crate::service::shell::{ShellError, ShellService};

#[derive(Clone)]
struct ShellHttpState {
    service: std::sync::Arc<dyn ShellService>,
}

pub fn routes(service: std::sync::Arc<dyn ShellService>) -> Router {
    Router::new()
        .route("/shell/sessions", get(list_sessions))
        .route("/shell/sessions/{sid}", delete(kill_session))
        .with_state(ShellHttpState { service })
}

fn error_response(err: ShellError) -> Response {
    let (status, code, message) = match err {
        ShellError::Disabled => (
            StatusCode::CONFLICT,
            "shell_not_supported",
            "this node does not offer a shell",
        ),
        ShellError::NotFound => (
            StatusCode::NOT_FOUND,
            "session_not_found",
            "no such session",
        ),
    };
    (
        status,
        Json(serde_json::json!({ "error": message, "code": code })),
    )
        .into_response()
}

async fn list_sessions(State(state): State<ShellHttpState>) -> Response {
    match state.service.list().await {
        Ok(sessions) => Json(sessions).into_response(),
        Err(e) => error_response(e),
    }
}

async fn kill_session(
    State(state): State<ShellHttpState>,
    Path(sid): Path<String>,
) -> Response {
    match state.service.kill(&sid).await {
        Ok(id) => Json(serde_json::json!({ "killed": true, "session_id": id })).into_response(),
        Err(e) => error_response(e),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::middleware::domain::shell::NodeShellService;
    use crate::shell::session::ShellMeta;
    use crate::shell::ShellRegistry;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    fn app(enabled: bool, registry: crate::shell::SharedShellRegistry) -> Router {
        routes(std::sync::Arc::new(NodeShellService::new(registry, enabled)))
    }

    async fn call(router: Router, method: &str, uri: &str) -> (StatusCode, serde_json::Value) {
        let response = router
            .oneshot(
                Request::builder()
                    .method(method)
                    .uri(uri)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        let body = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, body)
    }

    #[tokio::test]
    async fn a_node_without_a_shell_answers_conflict_for_both_operations() {
        let registry = ShellRegistry::disabled_shared();
        let (status, body) = call(
            app(false, registry.clone()),
            "GET",
            "/shell/sessions",
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["code"], "shell_not_supported");

        let (status, body) = call(
            app(false, registry),
            "DELETE",
            "/shell/sessions/0f0e0d0c-0b0a-4009-8007-060504030201",
        )
        .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(body["code"], "shell_not_supported");
    }

    #[tokio::test]
    async fn an_unknown_or_malformed_session_id_is_not_found() {
        let registry = std::sync::Arc::new(ShellRegistry::new(2));
        for sid in ["not-a-uuid", "0f0e0d0c-0b0a-4009-8007-060504030201"] {
            let (status, body) =
                call(app(true, registry.clone()), "DELETE", &format!("/shell/sessions/{sid}")).await;
            assert_eq!(status, StatusCode::NOT_FOUND);
            assert_eq!(body["code"], "session_not_found");
        }
    }

    #[tokio::test]
    async fn killing_a_live_session_echoes_the_canonical_id() {
        let registry = std::sync::Arc::new(ShellRegistry::new(2));
        let guard = registry
            .try_acquire(ShellMeta {
                subject: Some("tester".to_string()),
                cols: 80,
                rows: 24,
            })
            .expect("a fresh table has room");
        let id = guard.arc().id;

        let (status, body) = call(
            app(true, registry.clone()),
            "DELETE",
            &format!("/shell/sessions/{}", id.to_string().to_uppercase()),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["killed"], true);
        assert_eq!(body["session_id"], id.to_string());
    }

    #[tokio::test]
    async fn the_list_carries_the_audit_fields_and_the_phase() {
        let registry = std::sync::Arc::new(ShellRegistry::new(2));
        let _guard = registry
            .try_acquire(ShellMeta {
                subject: Some("tester".to_string()),
                cols: 120,
                rows: 40,
            })
            .expect("a fresh table has room");
        let (status, body) = call(app(true, registry), "GET", "/shell/sessions").await;
        assert_eq!(status, StatusCode::OK);
        let rows = body.as_array().expect("a list");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["subject"], "tester");
        assert_eq!(rows[0]["cols"], 120);
        assert_eq!(rows[0]["rows"], 40);
        assert_eq!(rows[0]["state"], "spawning");
    }
}
