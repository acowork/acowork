//! `GET /node/agents/health` — this node's whole process table in one answer.
//!
//! The Gateway's presence double-check ("is the Runtime still alive although
//! its MQTT link dropped?") used to ask agent by agent through
//! `/api/agents/{id}/health`, which the node reverse-proxies into each
//! Runtime — one Gateway→Node tunnel stream per agent per pass. The node owns
//! the process table, so it answers for every instance it hosts at once.
//!
//! Read-only and cheap: the answer is [`NodeState::running_slots`], the
//! committed `Running` phase of the unit table. No Runtime is contacted and
//! no process is spawned.
//!
//! Auth: the shared fail-closed node-token middleware
//! ([`crate::middleware::common::auth`]) — one policy for every node-local
//! route.

use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;

use crate::adapter::http::state::NodeHttpState;

/// Response body of `GET /node/agents/health`.
#[derive(Debug, Serialize)]
struct AgentsHealthResponse {
    /// Instance ids whose Runtime process is committed and running here.
    running: Vec<String>,
}

/// Routes for the node HTTP listener (`:19900`).
pub fn router(state: NodeHttpState) -> Router {
    let identity = state.identity.clone();
    let router = Router::new()
        .route("/node/agents/health", get(agents_health))
        .with_state(state);
    crate::middleware::common::auth::guard(router, identity)
}

/// `GET /node/agents/health` — `{ "running": [instance_id, …] }`.
async fn agents_health(State(state): State<NodeHttpState>) -> Response {
    let running = state
        .node
        .running_slots()
        .into_iter()
        .map(|slot| slot.instance_id)
        .collect();
    Json(AgentsHealthResponse { running }).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use axum::http::StatusCode;
    use tower::ServiceExt;

    use crate::model::agent::AgentSlot;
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
            lsp: crate::middleware::domain::lsp_registry::for_tests(home, None),
            lsp_relay: crate::adapter::http::state::LspRelayControl::detached("127.0.0.1", 1),
            shell: crate::shell::ShellRegistry::disabled_shared(),
            gateway_link: None,
        }
    }

    fn slot(instance_id: &str, pid: u32) -> AgentSlot {
        AgentSlot {
            instance_id: instance_id.to_string(),
            agent_id: "com.example.a".to_string(),
            pid,
            started_at: chrono::Utc::now(),
            workspace: "/tmp".to_string(),
            dev_mode: false,
            debug_port: None,
            http_port: 19000 + pid as u16,
        }
    }

    fn get(token: Option<&str>) -> axum::http::Request<axum::body::Body> {
        let mut b = axum::http::Request::builder()
            .uri("/node/agents/health")
            .method("GET");
        if let Some(t) = token {
            b = b.header("X-ACowork-Node-Token", t);
        }
        b.body(axum::body::Body::empty()).unwrap()
    }

    #[tokio::test]
    async fn answers_every_running_instance_in_one_call() {
        let tmp = tempfile::tempdir().unwrap();
        let state = state(tmp.path());
        assert!(state.node.track_running(slot("inst-a", 101)));
        assert!(state.node.track_running(slot("inst-b", 102)));

        let resp = router(state)
            .oneshot(get(Some(TEST_TOKEN)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        let mut running: Vec<&str> = json["running"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        running.sort_unstable();
        assert_eq!(running, ["inst-a", "inst-b"]);
    }

    #[tokio::test]
    async fn refuses_a_wrong_or_missing_token() {
        let tmp = tempfile::tempdir().unwrap();
        let app = router(state(tmp.path()));
        for token in [None, Some("wrong")] {
            let resp = app.clone().oneshot(get(token)).await.unwrap();
            assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        }
    }
}
