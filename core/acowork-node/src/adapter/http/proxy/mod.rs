//! Node reverse proxy (`:19900`) — ADR-055 §6.4 / §6.17.
//!
//! Routes `/agents/{id}/*` to the machine-local Runtime loopback port
//! (`127.0.0.1:{http_port}/*`) with hop-by-hop header stripping
//! (§6.17), so the Gateway reaches every Runtime on this node through a
//! single port + single auth boundary. Runtime `http_endpoint`
//! registration then points at this proxy instead of the Runtime's
//! loopback address (advertise injection chain §6.3).
//!
//! Two-hop semantics (§6.17):
//! - **Error origin**: a failed upstream fetch returns `502` with
//!   `X-Error-Origin: runtime`; an unknown/not-running agent returns
//!   `503` with `X-Error-Origin: node`. The Gateway adds
//!   `X-Error-Origin: node` when *this* proxy is unreachable, so the
//!   failure layer is always identifiable.
//! - **Error mapping**: Runtime responses pass through verbatim (status
//!   + body); the proxy never fabricates a Runtime business error.
//! - **Streaming**: the proxy is buffered like the Gateway's
//!   `proxy_to_runtime_with_method` (chat streaming goes over MQTT, not
//!   HTTP — ADR-035); SSE/WebSocket streaming lands with the LSP
//!   sidecar in Phase 4.
//! - **Auth** (Phase 5a, §6.8): inbound requests MUST carry the
//!   Gateway-issued `node_token` in `X-ACowork-Node-Token` or they get
//!   `403` with `X-Error-Origin: node`. A node that has **not** enrolled
//!   yet holds no token and therefore refuses everything: the Gateway
//!   learns this endpoint from the enrollment handshake, so
//!   pre-enrollment traffic can only be a stray client on the network.
//!   `proxy_bind` defaults to `0.0.0.0`, which makes fail-closed the
//!   difference between a closed and an open LAN port on `/fs/browse`
//!   and the package write routes.
//!
//! **Node keeps the `{instance_id} → loopback port` mapping private**
//! (§6.4): the port comes from [`crate::model::agent::AgentSlot::http_port`],
//! allocated by the Node at spawn time. ADR-073: the `{id}` in
//! `/agents/{id}/*` is the runtime instance id (UUIDv4), NOT the
//! package id.

use std::time::Duration;

use axum::{
    body::Body,
    extract::{DefaultBodyLimit, Path, RawQuery, State},
    http::{HeaderMap, HeaderName, Method, StatusCode},
    response::{IntoResponse, Response},
    routing::any,
    Router,
};
use reqwest::header::HeaderValue;

use crate::adapter::http::state::NodeHttpState;

mod relay;

/// Build the node reverse-proxy router.
///
/// `state` is the node process table (read-only here) providing the
/// `{instance_id} → http_port` mapping.
pub fn router(state: NodeHttpState) -> Router {
    let identity = state.identity.clone();
    let router = Router::new()
        // ADR-055 §6.7: node liveness endpoint — the LSP relay's
        // self-exit watchdog (`--gateway-health-url`) probes this, so
        // the relay dies with its parent Node.
        .route("/health", axum::routing::get(health))
        .route("/agents/{id}/{*rest}", any(proxy_agent))
        // ADR-089 D2: Gateway → loopback LSP relay bridge (HTTP + WS).
        .route("/relay/{*rest}", any(relay::proxy_relay))
        // The proxy buffers the whole request body (`Bytes`) to forward it, so
        // axum's 2 MiB `DefaultBodyLimit` default would reject a hosted-app save
        // of a large document (base64 rides in the JSON body). Match the Gateway
        // and Runtime global cap (64 MiB); per-service limits stay the source of
        // truth for user-facing caps.
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
        .with_state(state);
    // ADR-055 Phase 5a §6.8: the node-token gate guards every route on
    // this router (`/health` is the documented exception).
    crate::middleware::common::auth::guard(router, identity)
}

/// Liveness probe for the Node itself (ADR-055 §6.7 — the LSP relay
/// watchdog target).
///
/// Returns 200 `{"status":"ok"}` when the facts a proxied request needs
/// are readable within the probe budget; 503 `{"status":"stalled"}`
/// otherwise, which is what fires the relay / node HTTP watchdogs.
///
/// The probe used to acquire the one global `NodeState` write lock,
/// because a business task holding it across an await stalled every
/// `/agents/*` request while `/health` still answered 200 (the 2026-08
/// reaper deadlock). The aggregate now locks per fact, so that class is
/// gone structurally — but "accept loop alive" is still not "business
/// logic can run", so the probe stays and reads exactly what a proxied
/// request reads: the unit table and the install table. It runs on the
/// blocking pool because those are synchronous locks; the 2 s budget
/// covers a slow-but-valid mutation, and a genuinely stuck fact lock
/// still reports 503.
async fn health(State(state): State<NodeHttpState>) -> Response {
    let node = state.node.clone();
    let probe = tokio::task::spawn_blocking(move || {
        let _ = node.running_slots();
        let _ = node.installed_len();
    });
    match tokio::time::timeout(Duration::from_millis(2000), probe).await {
        Ok(Ok(())) => (
            StatusCode::OK,
            axum::Json(serde_json::json!({ "status": "ok" })),
        )
            .into_response(),
        // Timeout, or a poisoned fact lock (a writer panicked): both mean
        // a request cannot be served, so both self-heal.
        _ => (
            StatusCode::SERVICE_UNAVAILABLE,
            axum::Json(serde_json::json!({ "status": "stalled" })),
        )
            .into_response(),
    }
}

/// Forward `/agents/{id}/{*rest}` to `http://127.0.0.1:{http_port}/{rest}`.
///
/// Method, path suffix, querystring, body and headers are forwarded
/// verbatim (minus hop-by-hop headers). The Runtime is the authority
/// for the resource — the proxy does not second-guess status/body.
async fn proxy_agent(
    State(state): State<NodeHttpState>,
    Path((id, rest)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    body: axum::body::Bytes,
) -> Response {
    // ADR-055 Phase 5a §6.8: the node-token gate is a router-level
    // middleware (`middleware::common::auth`), so this handler only
    // forwards.

    // Resolve the agent's loopback HTTP port from the node unit table.
    // Only a committed `Running` unit is routable — a `Starting` or
    // `Stopping` one would forward into a socket that is not there yet.
    let http_port = state.node.slot(&id).map(|slot| slot.http_port);

    let Some(http_port) = http_port else {
        // ADR-055 §6.17: Node-known error (Runtime not started) → 503,
        // origin = node. Do NOT fabricate a Runtime business error.
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            [(HeaderName::from_static("x-error-origin"), HeaderValue::from_static("node"))],
            axum::Json(serde_json::json!({
                "error": "agent not running on this node",
                "id": id,
            })),
        )
            .into_response();
    };

    let target_url = if let Some(q) = query {
        format!("http://127.0.0.1:{}/{}?{}", http_port, rest, q)
    } else {
        format!("http://127.0.0.1:{}/{}", http_port, rest)
    };

    tracing::debug!(instance_id = %id, http_port, target_url = %target_url, "Node reverse-proxying to Runtime loopback");

    let client = runtime_http_client();
    let mut request = client.request(method.clone(), &target_url);

    // Forward all non-hop-by-hop headers (RFC 7230 §6.1).
    for (name, value) in &headers {
        if !is_hop_by_hop_header(name) {
            request = request.header(name, value);
        }
    }

    if !body.is_empty() {
        request = request.body(body.to_vec());
    }

    match request.send().await {
        Ok(response) => {
            let status = StatusCode::from_u16(response.status().as_u16())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            // `PUT avatar-config` is the one Runtime write the retained
            // inventory mirrors (`identity` — name + avatar, read back
            // from the instance's `agent_config.json`). Refresh it: the
            // inventory is the only source for a stopped agent, and every
            // human-facing surface reads it.
            if status.is_success() && refreshes_inventory(&method, &rest)
                && let Err(e) = crate::middleware::domain::package::republish_installed_info(&state.node, &state.identity, &id).await
            {
                // The Runtime already answered the user; a failed republish
                // here is not the user's problem (the Runtime's own identity
                // projection is what reports it), but it must not vanish.
                tracing::warn!(instance_id = %id, error = %e, "Failed to republish installed info after avatar-config");
            }
            let resp_headers = response.headers().clone();
            let body = response.bytes().await.unwrap_or_default();

            let mut builder = Response::builder().status(status);
            *builder.headers_mut().unwrap() = resp_headers;
            builder.body(Body::from(body)).unwrap_or_else(|_| {
                (StatusCode::INTERNAL_SERVER_ERROR, "Failed to build proxy response")
                    .into_response()
            })
        }
        Err(e) => {
            tracing::warn!(instance_id = %id, url = %target_url, error = %e, "Failed to proxy to Runtime loopback");
            (
                StatusCode::BAD_GATEWAY,
                [(
                    HeaderName::from_static("x-error-origin"),
                    HeaderValue::from_static("runtime"),
                )],
                axum::Json(serde_json::json!({
                    "error": "failed to connect to Runtime HTTP server",
                    "id": id,
                    "detail": e.to_string(),
                })),
            )
                .into_response()
        }
    }
}

/// Does a successful Runtime write on this proxied request change the
/// instance identity that the retained inventory mirrors?
///
/// The inventory's `identity` (name + avatar) is a projection of the
/// instance's `agent_config.json`, and `PUT /avatar-config` is that file's
/// only writer. Every such write must therefore refresh the retained entry:
/// the inventory is what `GET /api/agents` renders from, so a missed
/// refresh leaves the sidebar and every chat transcript painting the
/// pre-write avatar until the Node restarts.
///
/// ## Match the path's last segment, not the whole suffix
///
/// `rest` is what arrived *after* the node-local `/agents/{id}` route
/// prefix — and that prefix is not necessarily the only one in front of the
/// Runtime path. The Gateway addresses a Runtime through the endpoint the
/// Node advertised (`http://{node}:19900/agents/{id}`) and then appends the
/// Runtime's own `/agents/{id}/avatar-config`, so the suffix reaches this
/// proxy as `agents/{id}/avatar-config`. An equality check against
/// `"avatar-config"` never matched that shape: the write landed in
/// `agent_config.json` (the Runtime's `GET /avatar-config` and the settings
/// panel agreed) while the identity inventory — and therefore the list
/// view — kept the old avatar forever.
///
/// Keeping the comparison on the segment makes the hook independent of how
/// many prefixes a caller composes, which is the caller's business, not
/// this one's. Which paths rewrite identity is still this function's
/// business, and it stays a whitelist of one: a write that does not touch
/// `agent_config.json` must not cost an inventory republish.
fn refreshes_inventory(method: &Method, rest: &str) -> bool {
    *method == Method::PUT && rest.rsplit('/').next() == Some("avatar-config")
}

/// Strip hop-by-hop headers (RFC 7230 §6.1) — same list as the
/// Gateway's `proxy.rs` so both hops apply identical semantics.
fn is_hop_by_hop_header(name: &HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailer"
            | "transfer-encoding"
            | "upgrade"
            | "host"
            | "content-length"
    )
}

/// Shared reqwest client with connection pooling (ADR-055 §6.17:
/// keep-alive, no per-request rebuild).
fn runtime_http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(5))
            .build()
            .expect("Failed to build node reverse-proxy HTTP client")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::RwLock;
    use tower::ServiceExt;

    use crate::model::config::NodeConfig;
    use crate::model::identity::{EnrollmentState, NodeIdentity};
    use crate::state::{NodeState};
use crate::adapter::http::state::{NodeHttpState};

    fn http_state(node_token: Option<&str>) -> NodeHttpState {
        NodeHttpState {
            node: Arc::new(NodeState::new(16)),
            config: NodeConfig::default(),
            identity: Arc::new(RwLock::new(NodeIdentity {
                node_id: "0f0e0d0c-0b0a-4009-8007-060504030201".to_string(),
                node_name: "node-1".to_string(),
                node_token: node_token.map(str::to_string),
                gateway_addr: None,
                enrollment: EnrollmentState::Enrolled,
                created_at: chrono::Utc::now(),
                enrolled_at: None,
                device_seed: None,
                gateway_id: None,
        })),
            // Not under test here: an empty registry and a relay handle on an
            // unused port.
            lsp: crate::middleware::domain::lsp_registry::for_tests(std::path::Path::new("."), None),
            lsp_relay: crate::adapter::http::state::LspRelayControl::detached("127.0.0.1", 1),
            // ADR-130: no shell in these tests — a disabled table can never
            // take a slot, so nothing depends on the build machine having a shell.
            shell: crate::shell::ShellRegistry::disabled_shared(),
            gateway_link: None,
        }
    }

    fn proxy_request(token: Option<&str>) -> axum::http::Request<Body> {
        let mut builder = axum::http::Request::builder()
            .uri("/agents/com.test.foo/status")
            .method("GET");
        if let Some(t) = token {
            builder = builder.header("X-ACowork-Node-Token", t);
        }
        builder.body(Body::empty()).unwrap()
    }

    /// The identity-write hook must fire for the path shape the Gateway
    /// actually sends, not only for the one it was written against.
    ///
    /// Regression: `rest == "avatar-config"` never matched a request that
    /// came through the Gateway, because the advertised endpoint already
    /// carries `/agents/{id}` and the Runtime path is appended to it
    /// (observed URL:
    /// `http://127.0.0.1:19900/agents/{id}/agents/{id}/avatar-config`).
    /// The republish was dead code, so a newly picked avatar never reached
    /// the inventory and the sidebar/transcript kept the old one.
    #[test]
    fn refreshes_inventory_matches_every_avatar_config_path_shape() {
        const IID: &str = "bd68e6a7-7dd4-4ca7-82a2-e65745c4d198";
        // What the Gateway sends (endpoint prefix + Runtime path).
        let via_gateway = format!("agents/{IID}/avatar-config");
        assert!(refreshes_inventory(&Method::PUT, &via_gateway));
        // What a node-addressed call (`proxy_to_node`) sends.
        assert!(refreshes_inventory(&Method::PUT, "avatar-config"));
    }

    /// The hook stays a whitelist of one: only `agent_config.json`'s writer
    /// costs an inventory republish, and only on a write.
    #[test]
    fn refreshes_inventory_ignores_other_paths_and_reads() {
        const IID: &str = "bd68e6a7-7dd4-4ca7-82a2-e65745c4d198";
        assert!(!refreshes_inventory(&Method::GET, "avatar-config"));
        assert!(!refreshes_inventory(&Method::GET, &format!("agents/{IID}/avatar-config")));
        assert!(!refreshes_inventory(&Method::PUT, "avatar-file"));
        assert!(!refreshes_inventory(&Method::PUT, &format!("agents/{IID}/manifest/avatar")));
        assert!(!refreshes_inventory(&Method::PUT, &format!("agents/{IID}/chat")));
        // A path that merely ends in the word must not qualify.
        assert!(!refreshes_inventory(&Method::PUT, "not-avatar-config"));
    }

    #[test]
    fn hop_by_hop_headers_are_stripped() {
        assert!(is_hop_by_hop_header(&HeaderName::from_static("connection")));
        assert!(is_hop_by_hop_header(&HeaderName::from_static("content-length")));
        assert!(is_hop_by_hop_header(&HeaderName::from_static("host")));
        assert!(!is_hop_by_hop_header(&HeaderName::from_static("content-type")));
        assert!(!is_hop_by_hop_header(&HeaderName::from_static("authorization")));
        assert!(!is_hop_by_hop_header(&HeaderName::from_static("x-trace-id")));
    }

    #[tokio::test]
    async fn enrolled_proxy_rejects_missing_token() {
        let app = router(http_state(Some("secret-token")));
        let resp = app.oneshot(proxy_request(None)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
        assert_eq!(
            resp.headers().get("x-error-origin").unwrap(),
            HeaderValue::from_static("node")
        );
    }

    #[tokio::test]
    async fn enrolled_proxy_rejects_wrong_token() {
        let app = router(http_state(Some("secret-token")));
        let resp = app
            .oneshot(proxy_request(Some("wrong-token")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn enrolled_proxy_accepts_matching_token() {
        let app = router(http_state(Some("secret-token")));
        // Token passes the gate; the unknown agent then yields 503,
        // proving the auth check let the request through to routing.
        let resp = app
            .oneshot(proxy_request(Some("secret-token")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    /// A hosted-app save rides a multi-MiB base64 body through this proxy. The
    /// handler buffers the whole body (`Bytes`), so without an explicit
    /// `DefaultBodyLimit` axum's 2 MiB default rejects it with 413 before routing.
    /// With the cap raised, a >2 MiB body reaches routing (unknown agent → 503),
    /// exactly like the small-body case above.
    #[tokio::test]
    async fn proxy_accepts_body_over_axum_default_limit() {
        let app = router(http_state(Some("secret-token")));
        let big = vec![b'a'; 3 * 1024 * 1024];
        let req = axum::http::Request::builder()
            .uri("/agents/com.test.foo/workspaces/file")
            .method("PUT")
            .header("X-ACowork-Node-Token", "secret-token")
            .body(Body::from(big))
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    }

    /// ADR-089 D2: `/relay/*` gate + port resolution, end to end.
    ///
    /// No relay is running in the unit-test process, so the two
    /// observable behaviours are: a bad token is refused at the auth
    /// boundary (never reaching the forward), and a good token with no
    /// relay process yields the 503 `relay_not_ready` shape the
    /// Gateway surfaces.
    #[tokio::test]
    async fn relay_route_enforces_token_and_reports_missing_relay() {
        let app = router(http_state(Some("secret-token")));
        let req = axum::http::Request::builder()
            .uri("/relay/api/lsp/servers")
            .method("GET")
            .body(Body::empty())
            .unwrap();
        let resp = app.clone().oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        let req = axum::http::Request::builder()
            .uri("/relay/api/lsp/servers")
            .method("GET")
            .header("X-ACowork-Node-Token", "secret-token")
            .body(Body::empty())
            .unwrap();
        let resp = app.oneshot(req).await.unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let body = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["code"], "relay_not_ready");
    }

    #[tokio::test]
    async fn unenrolled_proxy_is_fail_closed() {
        // No token exists yet → refuse. Serving this port (default bind
        // `0.0.0.0:19900`) before enrollment would expose the Runtime
        // proxy, `/fs/browse` and the package write routes to the LAN.
        let app = router(http_state(None));
        let resp = app.oneshot(proxy_request(None)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    fn health_request() -> axum::http::Request<Body> {
        axum::http::Request::builder()
            .uri("/health")
            .method("GET")
            .body(Body::empty())
            .unwrap()
    }

    #[tokio::test]
    async fn health_answers_200_when_state_lock_is_free() {
        let app = router(http_state(None));
        let resp = app.oneshot(health_request()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn health_answers_503_when_a_fact_lock_is_stuck() {
        // The stall class the probe exists for: a fact lock held longer
        // than the budget means a proxied request cannot be served, so
        // /health must report 503 and let the watchdogs recover. Here the
        // install table is held by a writer that does not return.
        let state = http_state(None);
        let held = state.node.clone();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (acquired_tx, acquired_rx) = std::sync::mpsc::channel::<()>();
        held.add_installed(crate::test_support::installed_agent("i-1", "com.test.a"));
        let writer = std::thread::spawn(move || {
            // Hold the install lock past the probe budget. The handshake
            // is what makes this a stall test rather than a race: without
            // it the probe can win on a loaded machine and see 200.
            held.installed_update("i-1", |_| {
                let _ = acquired_tx.send(());
                let _ = release_rx.recv_timeout(std::time::Duration::from_secs(10));
            });
        });
        acquired_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("writer must hold the install lock before the probe");
        let app = router(state);
        let resp = app.oneshot(health_request()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
        let _ = release_tx.send(());
        writer.join().unwrap();
    }

    /// The payoff of the per-fact split: the unit table stays readable
    /// while the install table is busy, so a proxied `/agents/*` request
    /// is no longer queued behind an install's bookkeeping.
    #[tokio::test]
    async fn unit_reads_do_not_wait_on_the_install_lock() {
        let state = http_state(None);
        let held = state.node.clone();
        let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
        let (acquired_tx, acquired_rx) = std::sync::mpsc::channel::<()>();
        held.add_installed(crate::test_support::installed_agent("i-1", "com.test.a"));
        let writer = std::thread::spawn(move || {
            held.installed_update("i-1", |_| {
                let _ = acquired_tx.send(());
                let _ = release_rx.recv_timeout(std::time::Duration::from_secs(10));
            });
        });
        acquired_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("writer must hold the install lock before the read");
        // A unit-table read completes while the install writer is parked.
        let slots = tokio::time::timeout(
            std::time::Duration::from_millis(200),
            tokio::task::spawn_blocking({
                let node = state.node.clone();
                move || node.running_slots().len()
            }),
        )
        .await
        .expect("unit read must not wait on the install lock")
        .unwrap();
        assert_eq!(slots, 0);
        let _ = release_tx.send(());
        writer.join().unwrap();
    }
}
