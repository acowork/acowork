//! `/lsp/...` — the HTTP adapter for the node's LSP registry capability
//! (ADR-091 §5.5, D13).
//!
//! Protocol translation only: the route table, the node-token guard, the
//! error → status/code mapping, and the wiring of the two relay seams
//! (restart channel, convergence trigger) into the domain service.
//!
//! What each mutation does with the relay (D12 + §5.10):
//!
//! | route | relay restart? | why |
//! |-------|----------------|-----|
//! | `POST/PUT/DELETE /lsp/servers...` | yes, debounced | the relay reads its server list once per process |
//! | `POST /lsp/servers/{name}/install` | **no** | a forced probe refreshes the relay's profile PATH, so a new binary is visible without dropping the editors' WebSockets |

use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;

use acowork_core::lsp::LspServerEntry;

use crate::middleware::domain::lsp_registry::{RegistryError, SharedLspRegistry};
use crate::middleware::common::relay_seams::{ConvergeTrigger, RelayRestart};
use crate::middleware::domain::lsp::NodeLspService;
use crate::service::lsp::{LspError, LspService};
use crate::adapter::http::state::{LspRelayControl, NodeHttpState};
use crate::model::lsp_relay::LspRelayRestartRequest;

/// `POST /lsp/servers` body: the key plus the metadata block, flat.
#[derive(Debug, Deserialize)]
struct AddCustomBody {
    name: String,
    #[serde(flatten)]
    metadata: LspServerEntry,
}

type SharedLsp = Arc<dyn LspService>;

/// The supervisor's restart channel, as the domain seam.
struct ChannelRelayRestart(LspRelayControl);

impl RelayRestart for ChannelRelayRestart {
    fn request(&self, reason: &'static str) -> bool {
        let sent = self.0.restart.send(LspRelayRestartRequest { reason }).is_ok();
        if !sent {
            tracing::warn!(
                reason,
                "LSP relay restart requested but no supervisor is listening"
            );
        }
        sent
    }
}

/// The relay probe endpoint + registry, as the domain seam.
struct RegistryConverge {
    registry: SharedLspRegistry,
    bind_host: String,
    port: u16,
}

impl ConvergeTrigger for RegistryConverge {
    fn spawn(&self, forced: bool, reason: &'static str) {
        crate::middleware::domain::lsp_converge::spawn_converge(
            self.registry.clone(),
            self.bind_host.clone(),
            self.port,
            forced,
            reason,
        );
    }
}

/// Routes for the node HTTP listener (`:19900`).
pub fn router(state: NodeHttpState) -> Router {
    let identity = state.identity.clone();
    let service: SharedLsp = Arc::new(NodeLspService::new(
        state.lsp.clone(),
        Arc::new(ChannelRelayRestart(state.lsp_relay.clone())),
        Arc::new(RegistryConverge {
            registry: state.lsp.clone(),
            bind_host: state.lsp_relay.bind_host.clone(),
            port: state.lsp_relay.port,
        }),
    ));
    let router = Router::new()
        .route("/lsp/servers", get(list_servers).post(add_server))
        .route("/lsp/presets", get(list_presets))
        .route("/lsp/servers/{name}/script", get(get_script))
        .route("/lsp/servers/{name}", put(update_server).delete(delete_server))
        .route("/lsp/servers/{name}/install", post(run_install))
        .route("/lsp/servers/{name}/install/status", get(install_status))
        .with_state(service);
    crate::middleware::common::auth::guard(router, identity)
}

fn error_body(status: StatusCode, message: &str, code: &str) -> Response {
    (status, Json(serde_json::json!({ "error": message, "code": code }))).into_response()
}

/// Map a registry error onto an HTTP status. The messages are already
/// user-facing (they name the rule that failed), so they go through verbatim.
fn registry_error(e: RegistryError) -> Response {
    let (status, code) = match &e {
        RegistryError::InvalidName(_) => (StatusCode::BAD_REQUEST, "invalid_name"),
        RegistryError::Io(_) => (StatusCode::INTERNAL_SERVER_ERROR, "registry_io"),
        RegistryError::AlreadyExists(_) => (StatusCode::CONFLICT, "already_exists"),
        RegistryError::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
        RegistryError::PresetNotRemovable(_) => (StatusCode::CONFLICT, "preset_not_removable"),
        RegistryError::InstallInFlight(_) => (StatusCode::CONFLICT, "install_in_flight"),
    };
    tracing::warn!(error = %e, code, "LSP registry request failed");
    error_body(status, &e.to_string(), code)
}

/// The script route's view of a missing script: nothing to show (404).
fn script_error(e: LspError) -> Response {
    match e {
        LspError::Registry(e) => registry_error(e),
        LspError::NoInstallScript(name) => error_body(
            StatusCode::NOT_FOUND,
            &format!("LSP server {name} has no install script"),
            "no_install_script",
        ),
        LspError::InvalidScriptName(msg) => {
            error_body(StatusCode::BAD_REQUEST, &msg, "invalid_script_name")
        }
        LspError::ScriptNotFound(filename) => error_body(
            StatusCode::NOT_FOUND,
            &format!("Install script '{filename}' not found on this node"),
            "script_not_found",
        ),
    }
}

/// The install route's view of the same refusal: the user can still install
/// by hand, so this is a bad request (400), not a missing resource.
fn install_error(e: LspError) -> Response {
    match e {
        LspError::NoInstallScript(name) => error_body(
            StatusCode::BAD_REQUEST,
            &format!(
                "LSP server {name} has no install script — install it manually and it will be detected"
            ),
            "no_install_script",
        ),
        other => script_error(other),
    }
}

/// `GET /lsp/servers` — merged registry (preset ∪ custom ∪ persisted state).
async fn list_servers(State(service): State<SharedLsp>) -> Response {
    Json(service.list().await).into_response()
}

/// `GET /lsp/presets` — the read-only shipped registry.
async fn list_presets(State(service): State<SharedLsp>) -> Response {
    Json(service.presets().await).into_response()
}

/// `GET /lsp/servers/{name}/script` — the install script text (D14).
async fn get_script(State(service): State<SharedLsp>, Path(name): Path<String>) -> Response {
    match service.script(&name).await {
        Ok(view) => Json(view).into_response(),
        Err(e) => script_error(e),
    }
}

/// `POST /lsp/servers` — add a custom server (D4).
async fn add_server(
    State(service): State<SharedLsp>,
    Json(body): Json<AddCustomBody>,
) -> Response {
    match service.add_custom(&body.name, body.metadata).await {
        Ok(outcome) => Json(outcome).into_response(),
        Err(e) => install_error(e),
    }
}

/// `PUT /lsp/servers/{name}` — update the instance block (D6).
async fn update_server(
    State(service): State<SharedLsp>,
    Path(name): Path<String>,
    Json(metadata): Json<LspServerEntry>,
) -> Response {
    match service.update(&name, metadata).await {
        Ok(outcome) => Json(outcome).into_response(),
        Err(e) => install_error(e),
    }
}

/// `DELETE /lsp/servers/{name}` — drop the record, keep the binary (§5.5).
async fn delete_server(State(service): State<SharedLsp>, Path(name): Path<String>) -> Response {
    match service.delete(&name).await {
        Ok(outcome) => Json(outcome).into_response(),
        Err(e) => install_error(e),
    }
}

/// `POST /lsp/servers/{name}/install` — the single install entry point (D15).
async fn run_install(State(service): State<SharedLsp>, Path(name): Path<String>) -> Response {
    match service.install(&name).await {
        Ok(outcome) => Json(outcome).into_response(),
        Err(e) => install_error(e),
    }
}

/// `GET /lsp/servers/{name}/install/status` — the in-flight phase (D10).
async fn install_status(State(service): State<SharedLsp>, Path(name): Path<String>) -> Response {
    match service.install_status(&name).await {
        Ok(status) => Json(status).into_response(),
        Err(e) => install_error(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::config::NodeConfig;
    use crate::model::identity::{EnrollmentState, NodeIdentity};
    use crate::middleware::domain::lsp_registry::{for_tests, test_entry};
    use crate::state::{NodeState, SharedNodeState};
use crate::adapter::http::state::{LspRelayControl};
    use axum::body::Body;
    use axum::http::Request;
    use chrono::Utc;
    use std::sync::Arc;
    use tokio::sync::RwLock;
    use tower::ServiceExt;

    const TEST_TOKEN: &str = "test-token";

    fn state(home: &std::path::Path) -> NodeHttpState {
        NodeHttpState {
            node: Arc::new(NodeState::new(8)) as SharedNodeState,
            config: NodeConfig {
                home: home.to_path_buf(),
                ..NodeConfig::default()
            },
            identity: Arc::new(RwLock::new(NodeIdentity {
                node_id: "0f0e0d0c-0b0a-4009-8007-060504030201".to_string(),
                node_name: "node-1".to_string(),
                node_token: Some(TEST_TOKEN.to_string()),
                gateway_addr: None,
                enrollment: EnrollmentState::Enrolled,
                created_at: Utc::now(),
                enrolled_at: None,
                device_seed: None,
                gateway_id: None,
        })),
            // Empty asset dir (the temp home): the install route must resolve
            // its script inside the fixture, never the repo's real scripts.
            lsp: for_tests(home, Some(home.to_path_buf())),
            // Port 1: convergence probes started by `GET /lsp/servers` must
            // fail fast here instead of reaching a relay a developer happens
            // to have running.
            lsp_relay: LspRelayControl::detached("127.0.0.1", 1),
            // ADR-130: no shell in these tests — a disabled table can never
            // take a slot, so nothing depends on the build machine having a shell.
            shell: crate::shell::ShellRegistry::disabled_shared(),
            gateway_link: None,
        }
    }

    fn request(
        method: &str,
        uri: &str,
        body: Option<serde_json::Value>,
        token: Option<&str>,
    ) -> Request<Body> {
        let mut b = Request::builder().uri(uri).method(method);
        if let Some(t) = token {
            b = b.header("X-ACowork-Node-Token", t);
        }
        match body {
            Some(v) => b
                .header("Content-Type", "application/json")
                .body(Body::from(v.to_string()))
                .unwrap(),
            None => b.body(Body::empty()).unwrap(),
        }
    }

    async fn send(state: NodeHttpState, req: Request<Body>) -> Response {
        router(state).oneshot(req).await.unwrap()
    }

    async fn json_of(resp: Response) -> serde_json::Value {
        let bytes = axum::body::to_bytes(resp.into_body(), 1 << 20)
            .await
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    /// Every route here writes machine state or reveals it, so all of them
    /// sit behind the same fail-closed token check as the rest of the node
    /// HTTP surface (§5.7).
    #[tokio::test]
    async fn every_route_refuses_a_missing_token() {
        let tmp = tempfile::tempdir().unwrap();
        // Write routes carry a body — axum's JSON extractor would otherwise
        // answer 415 before the handler's token check runs.
        let json_body = serde_json::json!({ "name": "x", "candidates": ["x"] });
        for (method, uri, body) in [
            ("GET", "/lsp/servers", None),
            ("GET", "/lsp/presets", None),
            ("POST", "/lsp/servers", Some(json_body.clone())),
            ("PUT", "/lsp/servers/rust", Some(json_body.clone())),
            ("DELETE", "/lsp/servers/rust", None),
            ("GET", "/lsp/servers/rust/script", None),
            ("POST", "/lsp/servers/rust/install", None),
            ("GET", "/lsp/servers/rust/install/status", None),
        ] {
            let resp = send(state(tmp.path()), request(method, uri, body, None)).await;
            assert_eq!(resp.status(), StatusCode::FORBIDDEN, "{method} {uri}");
        }
    }

    #[tokio::test]
    async fn add_list_delete_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let state = state(tmp.path());

        let resp = send(
            state.clone(),
            request(
                "POST",
                "/lsp/servers",
                Some(serde_json::json!({
                    "name": "my-lsp",
                    "candidates": ["my-lsp-bin"],
                })),
                Some(TEST_TOKEN),
            ),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = json_of(resp).await;
        // The UI raises its "this restarts the relay" confirmation from here.
        assert_eq!(body["willRestart"], serde_json::json!(true));
        assert_eq!(body["server"]["source"], serde_json::json!("custom"));

        let resp = send(
            state.clone(),
            request("GET", "/lsp/servers", None, Some(TEST_TOKEN)),
        )
        .await;
        let body = json_of(resp).await;
        assert_eq!(
            body["servers"]["my-lsp"]["candidates"],
            serde_json::json!(["my-lsp-bin"])
        );
        assert!(body["conflicts"].as_array().unwrap().is_empty());

        let resp = send(
            state.clone(),
            request("DELETE", "/lsp/servers/my-lsp", None, Some(TEST_TOKEN)),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(state.lsp.get("my-lsp").await.is_none());
    }

    /// The name is a URL segment, a JSON key and a script stem, so the API
    /// must refuse the shapes that would break all three.
    #[tokio::test]
    async fn add_rejects_an_invalid_name_and_a_duplicate() {
        let tmp = tempfile::tempdir().unwrap();
        let state = state(tmp.path());
        let body = serde_json::json!({ "name": "Bad.Name", "candidates": ["x"] });
        let resp = send(
            state.clone(),
            request("POST", "/lsp/servers", Some(body), Some(TEST_TOKEN)),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        let ok = serde_json::json!({ "name": "my-lsp", "candidates": ["x"] });
        send(
            state.clone(),
            request("POST", "/lsp/servers", Some(ok), Some(TEST_TOKEN)),
        )
        .await;
        let dup = serde_json::json!({ "name": "my-lsp", "candidates": ["y"] });
        let resp = send(
            state.clone(),
            request("POST", "/lsp/servers", Some(dup), Some(TEST_TOKEN)),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn update_returns_the_entry_and_reports_the_restart() {
        let tmp = tempfile::tempdir().unwrap();
        let state = state(tmp.path());
        state
            .lsp
            .add_custom("my-lsp", test_entry(&["my-lsp-bin"]))
            .await
            .unwrap();

        let resp = send(
            state.clone(),
            request(
                "PUT",
                "/lsp/servers/my-lsp",
                Some(serde_json::json!({ "candidates": ["my-lsp-new"] })),
                Some(TEST_TOKEN),
            ),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = json_of(resp).await;
        assert_eq!(
            body["server"]["candidates"],
            serde_json::json!(["my-lsp-new"])
        );
        assert_eq!(body["willRestart"], serde_json::json!(true));
    }

    #[tokio::test]
    async fn install_needs_a_script_and_a_place_to_find_it() {
        let tmp = tempfile::tempdir().unwrap();
        let state = state(tmp.path());

        // No install script at all → the user installs by hand, and the API
        // says so instead of running an empty command.
        let mut entry = test_entry(&["my-lsp-bin"]);
        entry.install_script = None;
        state.lsp.add_custom("no-script", entry).await.unwrap();
        let resp = send(
            state.clone(),
            request(
                "POST",
                "/lsp/servers/no-script/install",
                None,
                Some(TEST_TOKEN),
            ),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);

        // A script name that resolves to nothing on this node → 404, and the
        // registry must not be left claiming an install is running. The stem
        // has to be one that exists nowhere: the lookup falls back to the
        // repository's own `assets/lsp_install/` (Q4), so a real preset name
        // here would execute a real installer.
        let mut ghost = test_entry(&["ghost-bin"]);
        ghost.install_script = Some("no-such-lsp-script".to_string());
        state.lsp.add_custom("ghost", ghost).await.unwrap();
        let resp = send(
            state.clone(),
            request(
                "POST",
                "/lsp/servers/ghost/install",
                None,
                Some(TEST_TOKEN),
            ),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
        assert!(!state.lsp.is_installing("ghost").await);
    }

    #[tokio::test]
    async fn install_status_reports_the_persisted_state() {
        let tmp = tempfile::tempdir().unwrap();
        let state = state(tmp.path());
        state
            .lsp
            .add_custom("my-lsp", test_entry(&["my-lsp-bin"]))
            .await
            .unwrap();
        let resp = send(
            state.clone(),
            request(
                "GET",
                "/lsp/servers/my-lsp/install/status",
                None,
                Some(TEST_TOKEN),
            ),
        )
        .await;
        assert_eq!(resp.status(), StatusCode::OK);
        let body = json_of(resp).await;
        assert_eq!(body["installing"], serde_json::json!(false));
        assert_eq!(body["installState"], serde_json::json!("unknown"));
    }
}
