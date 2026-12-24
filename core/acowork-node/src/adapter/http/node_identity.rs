//! `PATCH /node/name` and `GET /node/info` — the HTTP adapter for the node
//! identity (ADR-075 D4).
//!
//! Why HTTP and not MQTT: the rename is a user-initiated, permission-gated
//! write (ADR-087 node-manage). The Gateway checks ownership on
//! `PATCH /api/nodes/{id}` and only then forwards here with the node
//! token. The offline equivalent is the CLI (`acowork-node rename <name>`).
//! `/node/info` lets a local controller (the Desktop) tell which node — and
//! which Gateway identity bucket — owns the loopback proxy port, so it
//! never spawns a duplicate or mistakes another Gateway's node for its own.
//!
//! Auth: the shared fail-closed node-token middleware
//! ([`crate::middleware::common::auth`]) — one policy for every node-local
//! route.

use std::sync::Arc;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, patch};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::middleware::domain::node_identity::DaemonNodeIdentityService;
use crate::service::node_identity::{NodeIdentityService, RenameError};
use crate::adapter::http::state::NodeHttpState;

/// Body of `PATCH /node/name`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenameNodeBody {
    /// New `node_name` slug. An invalid name never reaches `identity.json`.
    pub node_name: String,
}

#[derive(Debug, Serialize)]
struct RenameNodeResponse {
    node_name: String,
}

/// Response body of `GET /node/info`.
#[derive(Debug, Serialize)]
struct NodeInfoResponse {
    node_id: String,
    node_name: String,
    /// Canonical Gateway address of the identity bucket this node belongs to.
    gateway_addr: Option<String>,
}

type SharedIdentity = Arc<dyn NodeIdentityService>;

/// Routes for the node HTTP listener (`:19900`).
pub fn router(state: NodeHttpState) -> Router {
    let identity = state.identity.clone();
    let service: SharedIdentity = Arc::new(DaemonNodeIdentityService::new(
        state.identity.clone(),
        state.config.clone(),
        state.config.home.clone(),
        state.node.clone(),
    ));
    let router = Router::new()
        .route("/node/name", patch(rename_node))
        .with_state(service)
        .merge(
            Router::new()
                .route("/node/info", get(node_info))
                .with_state(identity.clone()),
        );
    crate::middleware::common::auth::guard(router, identity)
}

/// `GET /node/info` — the live identity facts a local controller needs to
/// tell which node (and which Gateway bucket) owns the proxy port. Never
/// includes `node_token` or `device_seed`.
async fn node_info(
    State(identity): State<crate::middleware::common::auth::SharedIdentity>,
) -> Response {
    let identity = identity.read().await;
    Json(NodeInfoResponse {
        node_id: identity.node_id.clone(),
        node_name: identity.node_name.clone(),
        gateway_addr: identity.gateway_addr.clone(),
    })
    .into_response()
}

/// `PATCH /node/name` — `{ "nodeName": "gpu-2" }`.
async fn rename_node(
    State(service): State<SharedIdentity>,
    Json(body): Json<RenameNodeBody>,
) -> Response {
    match service.rename(&body.node_name).await {
        Ok(outcome) => Json(RenameNodeResponse { node_name: outcome.node_name }).into_response(),
        Err(RenameError::InvalidName) => (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": RenameError::InvalidName.to_string() })),
        )
            .into_response(),
        Err(RenameError::PersistFailed(msg)) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": msg })),
        )
            .into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tower::ServiceExt;

    use crate::model::config::NodeConfig;
    use crate::model::identity::{EnrollmentState, NodeIdentity};
    use crate::state::NodeState;

    const TEST_TOKEN: &str = "test-token";

    fn state(home: &std::path::Path) -> NodeHttpState {
        NodeHttpState {
            node: Arc::new(NodeState::new(8)),
            config: NodeConfig {
                home: home.to_path_buf(),
                ..NodeConfig::default()
            },
            identity: Arc::new(tokio::sync::RwLock::new(NodeIdentity {
                node_id: "0f0e0d0c-0b0a-4009-8007-060504030201".to_string(),
                node_name: "node-1".to_string(),
                node_token: Some(TEST_TOKEN.to_string()),
                gateway_addr: Some("127.0.0.1:19875".to_string()),
                enrollment: EnrollmentState::Enrolled,
                created_at: chrono::Utc::now(),
                enrolled_at: None,
                device_seed: None,
                gateway_id: None,
            })),
            // Not under test here: an empty registry over the fixture home
            // and a relay handle on an unused port.
            lsp: crate::middleware::domain::lsp_registry::for_tests(home, None),
            lsp_relay: crate::adapter::http::state::LspRelayControl::detached("127.0.0.1", 1),
            // ADR-130: no shell in these tests.
            shell: crate::shell::ShellRegistry::disabled_shared(),
            gateway_link: None,
        }
    }

    fn patch(uri: &str, body: serde_json::Value, token: Option<&str>) -> axum::http::Request<axum::body::Body> {
        let mut b = axum::http::Request::builder()
            .uri(uri)
            .method("PATCH")
            .header("Content-Type", "application/json");
        if let Some(t) = token {
            b = b.header("X-ACowork-Node-Token", t);
        }
        b.body(axum::body::Body::from(body.to_string())).unwrap()
    }

    /// The route still persists through to disk after the split.
    #[tokio::test]
    async fn rename_persists_and_updates_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let state = state(tmp.path());
        let app = router(state.clone());

        let resp = app
            .clone()
            .oneshot(patch(
                "/node/name",
                serde_json::json!({ "nodeName": "gpu-2" }),
                Some(TEST_TOKEN),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        assert_eq!(state.identity.read().await.node_name, "gpu-2");
        let disk = NodeIdentity::load_for(tmp.path(), "127.0.0.1:19875")
            .unwrap()
            .unwrap();
        assert_eq!(disk.node_name, "gpu-2");
        assert_eq!(disk.node_id, state.identity.read().await.node_id);
    }

    #[tokio::test]
    async fn invalid_name_is_refused_and_nothing_is_written() {
        for bad in ["", "A", "has space", "double--hyphen", "trailing-", "local"] {
            let tmp = tempfile::tempdir().unwrap();
            let state = state(tmp.path());
            let resp = router(state.clone())
                .oneshot(patch(
                    "/node/name",
                    serde_json::json!({ "nodeName": bad }),
                    Some(TEST_TOKEN),
                ))
                .await
                .unwrap();
            assert_eq!(
                resp.status(),
                StatusCode::BAD_REQUEST,
                "expected 400 for {bad:?}"
            );
            assert_eq!(state.identity.read().await.node_name, "node-1");
            assert!(!NodeIdentity::path(tmp.path()).exists());
        }
    }

    /// Fail-closed, same as every other node-local route.
    #[tokio::test]
    async fn rename_refuses_a_wrong_or_missing_token() {
        let tmp = tempfile::tempdir().unwrap();
        let state = state(tmp.path());
        for token in [None, Some("wrong")] {
            let resp = router(state.clone())
                .oneshot(patch(
                    "/node/name",
                    serde_json::json!({ "nodeName": "gpu-2" }),
                    token,
                ))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        }
        assert_eq!(state.identity.read().await.node_name, "node-1");
    }

    fn get_info(token: Option<&str>) -> axum::http::Request<axum::body::Body> {
        let mut b = axum::http::Request::builder()
            .uri("/node/info")
            .method("GET");
        if let Some(t) = token {
            b = b.header("X-ACowork-Node-Token", t);
        }
        b.body(axum::body::Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn node_info_returns_live_identity_without_secrets() {
        let tmp = tempfile::tempdir().unwrap();
        let app = router(state(tmp.path()));
        let resp = app.oneshot(get_info(Some(TEST_TOKEN))).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["node_id"], "0f0e0d0c-0b0a-4009-8007-060504030201");
        assert_eq!(json["node_name"], "node-1");
        assert_eq!(json["gateway_addr"], "127.0.0.1:19875");
        assert!(
            json.get("node_token").is_none() && json.get("device_seed").is_none(),
            "secrets must never be exposed: {json}"
        );
    }

    #[tokio::test]
    async fn node_info_refuses_a_wrong_or_missing_token() {
        let tmp = tempfile::tempdir().unwrap();
        let app = router(state(tmp.path()));
        for token in [None, Some("wrong")] {
            let resp = app.clone().oneshot(get_info(token)).await.unwrap();
            assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        }
    }
}
