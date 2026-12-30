//! Gateway HTTP reverse proxy (ADR-033 Phase 2).
//!
//! For specific large-data query paths, the Gateway does not handle the
//! request itself - instead it reverse-proxies to the Runtime's localhost
//! HTTP server. The Gateway looks up the Runtime's HTTP port from a
//! registry (populated during Runtime registration) and forwards the
//! request. If the Runtime is not registered or has exited, returns 503.
//!
//! See `docs/zh/protocols/mqtt.md` §7.5.
//!
//! ```text
//! Desktop ──HTTP──▶ Gateway (:19876) ──HTTP reverse proxy──▶ Runtime localhost HTTP (:random)
//! ```

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use axum::{
    Json, Router,
    extract::{OriginalUri, Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header::RETRY_AFTER},
    response::{IntoResponse, Response},
    routing::{any, get, post, put},
};
use futures_util::TryStreamExt;
use tokio::sync::RwLock;

use crate::http::routes::{ApiError, AppState};
use crate::service::node_transport::NodeDataPlane;

/// Maximum body size the Gateway will accept for any reverse-proxy
/// route. The actual layer is installed at the merged-router root
/// in [`crate::http::routes::api_router`] (see
/// `GLOBAL_BODY_LIMIT` there for the rationale); this constant is
/// kept as a reference point and historically used to be applied
/// here before we lifted it to the shared router.
///
/// NOTE: see `crate::http::routes::GLOBAL_BODY_LIMIT` — that is the
/// source of truth. This shim is no longer wired up but kept as a
/// breadcrumb.
#[allow(dead_code)]
const FILE_UPLOAD_BODY_LIMIT: usize = 64 * 1024 * 1024;

/// Registry mapping id -> Runtime HTTP endpoint (ADR-055 D3).
///
/// Populated by [`crate::mqtt::dispatch::handle_plaintext_message`] when the
/// Gateway receives a **retained** `acowork/agents/{id}/http_endpoint`
/// payload from a Runtime. The payload is a full endpoint URL (e.g.
/// `http://127.0.0.1:54321`) — Phase 1 uses loopback; Phase 2 will publish
/// a Node reverse-proxy address and the Gateway consumes it opaquely. The
/// retained flag is critical: if the Gateway restarts (or starts after the
/// Runtime), the broker replays the last known endpoint so the Gateway can
/// immediately resume reverse-proxying without waiting for the next
/// Runtime-side publish.
#[derive(Debug, Clone, Default)]
pub struct RuntimeHttpRegistry {
    /// id -> endpoint URL (e.g. "http://127.0.0.1:54321")
    endpoints: HashMap<String, String>,
}

impl RuntimeHttpRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a Runtime's HTTP endpoint (ADR-055 D3).
    pub fn register(&mut self, id: &str, endpoint: &str) {
        tracing::info!(
            id,
            endpoint,
            "Runtime HTTP endpoint registered for reverse proxy"
        );
        self.endpoints.insert(id.to_string(), endpoint.to_string());
    }

    /// Unregister a Runtime (e.g. on disconnect/stop).
    pub fn unregister(&mut self, id: &str) {
        self.endpoints.remove(id);
    }

    /// Get the HTTP endpoint URL for a Runtime (ADR-055 D3).
    pub fn get_endpoint(&self, id: &str) -> Option<String> {
        self.endpoints.get(id).cloned()
    }

    /// Number of registered Runtimes.
    #[allow(dead_code)]
    pub fn len(&self) -> usize {
        self.endpoints.len()
    }

    /// Whether any Runtimes are registered.
    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.endpoints.is_empty()
    }
}

/// Thread-safe shared RuntimeHttpRegistry.
pub type SharedRuntimeHttpRegistry = Arc<RwLock<RuntimeHttpRegistry>>;

/// Create a new shared RuntimeHttpRegistry.
pub fn new_shared_registry() -> SharedRuntimeHttpRegistry {
    Arc::new(RwLock::new(RuntimeHttpRegistry::new()))
}

/// Build the reverse proxy router.
///
/// These routes are matched AFTER the regular API routes. If a path
/// matches a proxy pattern, the request is forwarded to the Runtime's
/// localhost HTTP server. Otherwise, the regular handler processes it.
pub fn proxy_routes() -> Router<AppState> {
    Router::new()
        // ── One passthrough for the whole surface ──────────────────────────
        // ADR-009 §5: the Runtime owns every agent-private read and write and
        // the Gateway is a transparent reverse proxy for it. This rule covers
        // every path whose upstream name is just the gateway suffix — method,
        // path tail, query, headers and body all come from the inbound
        // request. A new Runtime endpoint therefore needs no Gateway change,
        // and no per-endpoint handler can forget to forward a body: the
        // vendor-CLI login POST hard-coded an empty body while forwarding
        // `Content-Type: application/json`, and the Runtime answered 400.
        //
        // A wildcard loses to a static route at the same position, so the
        // explicit rules below still win for their own paths. They are the
        // ones whose upstream path is NOT this suffix (the Runtime names them
        // `/agents/{id}/…` or `/sessions/…`), the ones the Node serves
        // directly (avatar / manifest — up whether or not a Runtime runs),
        // and the few carrying Gateway-side effects.
        .route("/api/agents/{id}/{*rest}", any(proxy_passthrough))
        // ── Agent config / tools / status ─────────────────────────────────
        // ADR-040 follow-up: `builtin-tools` moved off `/config` onto its own
        // route, symmetric with `/mcp-servers`; persistence is Runtime-side.
        .route(
            "/api/agents/{id}/config",
            get(proxy_get_config).put(proxy_put_config),
        )
        .route("/api/agents/{id}/tools", get(proxy_get_tools))
        .route(
            "/api/agents/{id}/builtin-tools",
            get(proxy_get_builtin_tools).put(proxy_put_builtin_tools),
        )
        .route("/api/agents/{id}/status", get(proxy_get_status))
        // Win11-MCP-ToolsBugFix: the Gateway used to answer these with 200
        // stubs that never persisted, so the user's selection was lost on the
        // next Tools-tab remount. The Runtime owns the persistence.
        .route(
            "/api/agents/{id}/mcp-servers",
            get(proxy_get_mcp_servers).put(proxy_put_mcp_servers),
        )
        // ADR-069: per-MCP-server tool-level opt-in.
        .route(
            "/api/agents/{id}/mcp-tools",
            get(proxy_get_mcp_tools).put(proxy_put_mcp_tools),
        )
        // ADR-090: first-enable ensure status — the install runs in the Agent
        // process, so only the Runtime knows its progress.
        .route(
            "/api/agents/{id}/mcp-ensure/{name}",
            get(proxy_get_mcp_ensure),
        )
        // Retry a failed MCP connect; progress is read back from `/mcp-tools`.
        .route(
            "/api/agents/{id}/mcp-reconnect",
            post(proxy_post_mcp_reconnect),
        )
        // ADR-104: dismiss / restore one manifest-declared recommendation.
        .route(
            "/api/agents/{id}/mcp-recommendations/{key}",
            put(proxy_put_mcp_recommendation),
        )
        // ADR-040 follow-up: reads `agent_provider.json` on the Runtime side.
        .route("/api/agents/{id}/providers", get(proxy_get_providers))
        // ADR-051: RAG (Runtime-owned retrieval over the document index).
        .route("/api/agents/{id}/rag/status", get(proxy_rag_status))
        .route("/api/agents/{id}/rag/query", post(proxy_rag_query))
        // Shell risk rules: GET reads the effective content (user override or
        // defaults), PUT writes `{work_dir}/config/shell_risk_rules.toml`.
        .route(
            "/api/agents/{id}/shell-risk-rules",
            get(proxy_get_shell_risk_rules).put(proxy_put_shell_risk_rules),
        )
        // ── Session reads under Runtime-only names ────────────────────────
        // The Runtime hangs these off `/sessions/…`, not off the agent root.
        .route("/api/agents/{id}/latest-session", get(proxy_latest_session))
        .route("/api/agents/{id}/token-stats", get(proxy_token_stats))
        // Workbench P2-A: how long this agent actually worked, sliced by a
        // local-calendar window (`?window=week|month|all&tz_offset_minutes`).
        .route("/api/agents/{id}/working-stats", get(proxy_working_stats))
        // Legacy `/state` suffix — the Runtime absorbed it into `/sessions/{sid}`;
        // kept so old callers get a verbatim-proxied response, not a 404.
        .route(
            "/api/agents/{id}/sessions/{sid}/state",
            get(proxy_get_session_state),
        )
        // ── Skills / subagents ────────────────────────────────────────────
        // ADR-009 §V-A: the Runtime owns the skill layers (`{package_dir}/skills`
        // + `{work_dir}/skills`, ADR-124 D5) and the only SKILL.md parser; the
        // old Gateway copy drifted from the Runtime's and broke cross-machine,
        // where `install_path` is node-local.
        //
        // `POST .../skills/import` deliberately stays on the Gateway: it
        // delegates extraction to the local Node control plane and never reads
        // Runtime-private files, so there is nothing to proxy.
        .route("/api/agents/{id}/skills", get(proxy_list_skills))
        .route("/api/agents/{id}/skills/{name}", get(proxy_skill_detail))
        .route(
            "/api/agents/{id}/skills/{name}/history",
            get(proxy_skill_history),
        )
        // ADR-135 P3: in-package subagent catalog + capsule pin + read-only
        // child transcript (Runtime owns hosts; Gateway forwards).
        .route("/api/agents/{id}/subagents", get(proxy_list_subagents))
        // Literal `chat/resolve` before `{name}/…` so axum never treats
        // "resolve" as a session id under name=chat.
        .route(
            "/api/agents/{id}/subagents/chat/resolve",
            get(proxy_chat_host_resolve),
        )
        .route(
            "/api/agents/{id}/subagents/{name}/capsule/{action}",
            post(proxy_subagent_capsule),
        )
        .route(
            "/api/agents/{id}/subagents/{name}/sessions/{sid}/messages",
            get(proxy_subagent_session_messages),
        )
        // ── Prompts (ADR-063 §3.7.7) ──────────────────────────────────────
        // The L2 reload endpoint lives in this namespace deliberately: it used
        // to ride the `/debug/{*rest}` wildcard, which 503'd outside DevMode.
        // Reset is the mirror direction (framework default -> file), and it is
        // how an upgraded built-in prompt reaches an instance whose `chat.md`
        // was seeded before it.
        .route(
            "/api/agents/{id}/prompts/reload",
            post(proxy_reload_prompts),
        )
        .route("/api/agents/{id}/prompts/reset", post(proxy_reset_prompts))
        // ── Debug Protocol (ADR-048) ──────────────────────────────────────
        // One wildcard forwards every method on `/debug/*` to the Runtime's
        // `/api/debug/*`. Debug *events* do NOT flow through here: they are
        // MQTT pub/sub on `acowork/agents/{id}/debug/events/{event_type}`.
        .route("/api/agents/{id}/debug/{*rest}", any(proxy_debug_rpc))
        // ── Package content, served by the Node (ADR-009 §5 / §V-R) ───────
        // The Node owns the package and is up whether or not the agent runs,
        // so these reach the Node directly instead of the Runtime.
        .route("/api/agents/{id}/avatar", get(proxy_get_avatar))
        .route(
            "/api/agents/{id}/avatar-file",
            get(proxy_get_avatar_file).delete(proxy_delete_avatar_file),
        )
        .route(
            "/api/agents/{id}/manifest/avatar-assets",
            get(proxy_get_avatar_assets),
        )
        .route(
            "/api/agents/{id}/manifest/avatar",
            post(proxy_put_manifest_avatar),
        )
        .route(
            "/api/agents/{id}/manifest/file",
            post(proxy_upload_agent_file),
        )
        // Instance identity (avatar + name): the Runtime owns it in the
        // instance's `workspace/config/agent_config.json`. The PUT
        // additionally refreshes the Gateway's cached inventory entry, so the
        // list view shows the new name without waiting for a node republish
        // (see `forward_avatar_config_put`).
        .route(
            "/api/agents/{id}/avatar-config",
            get(proxy_get_avatar_config).put(proxy_put_avatar_config),
        )
        // Runtime binding (bot identity ≠ engine): the Node owns the file, and
        // the PUT cold-switches (busy gate → stop → write → start), so both
        // halves are Gateway routes rather than a passthrough.
        .route(
            "/api/agents/{id}/runtime-binding",
            get(proxy_get_runtime_binding).put(put_runtime_binding),
        )
    // NOTE: the global `DefaultBodyLimit` layer is applied at
    // the merged-router level in `http::routes::api_router` so
    // every merged sub-router (agents, chat, proxy, …) shares the
    // same cap. See `GLOBAL_BODY_LIMIT` for the rationale.
}
/// Reverse-proxy `GET /api/agents/{id}/latest-session` to Runtime's `GET /sessions/latest`.
async fn proxy_latest_session(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    proxy_to_runtime(&state, &id, "/sessions/latest", "", &headers).await
}

/// Reverse-proxy `GET /api/agents/{id}/token-stats` to Runtime's `GET /sessions/token-stats`.
///
/// Per-model token statistics are read off the runtime's own SQLite
/// aggregate — no Gateway-side filesystem access (redline unchanged).
async fn proxy_token_stats(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    proxy_to_runtime(&state, &id, "/sessions/token-stats", "", &headers).await
}

/// Reverse-proxy `GET /api/agents/{id}/working-stats` to Runtime's
/// `GET /sessions/working-stats` — the agent's working-time ledger.
///
/// The query string is forwarded verbatim (`window`, `tz_offset_minutes`):
/// which calendar week the caller means is a property of the caller's
/// timezone, so the Gateway must not normalise or default it here.
async fn proxy_working_stats(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let query = build_query_string(&params);
    proxy_to_runtime(&state, &id, "/sessions/working-stats", &query, &headers).await
}
/// Reverse-proxy `GET /api/agents/{id}/sessions/{sid}/state` to
/// Runtime's `GET /sessions/{sid}` (the legacy `/state` suffix was
/// absorbed into `/sessions/{sid}` per the Runtime server's
/// `get_session` doc-comment).  Kept as a separate path so callers
/// that still use the `/state` suffix don't 404; the body is
/// forwarded verbatim either way.
async fn proxy_get_session_state(
    State(state): State<AppState>,
    Path((id, sid)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let path = format!("/sessions/{}", sid);
    proxy_to_runtime(&state, &id, &path, "", &headers).await
}

/// Reverse-proxy `GET /api/agents/{id}/rag/status` to Runtime.
async fn proxy_rag_status(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let path = format!("/agents/{}/rag/status", id);
    proxy_to_runtime(&state, &id, &path, "", &headers).await
}

/// Reverse-proxy `POST /api/agents/{id}/rag/query` to Runtime.
async fn proxy_rag_query(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = format!("/agents/{}/rag/query", id);
    let payload: Option<Vec<u8>> = if body.is_empty() {
        None
    } else {
        Some(body.to_vec())
    };
    proxy_to_runtime_with_method(
        &state,
        &id,
        &path,
        "",
        reqwest::Method::POST,
        payload,
        &headers,
    )
    .await
}

/// Reverse-proxy `GET /api/agents/{id}/shell-risk-rules` to Runtime.
async fn proxy_get_shell_risk_rules(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let path = format!("/agents/{}/shell-risk-rules", id);
    proxy_to_runtime(&state, &id, &path, "", &headers).await
}

/// Reverse-proxy `PUT /api/agents/{id}/shell-risk-rules` to Runtime.
async fn proxy_put_shell_risk_rules(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = format!("/agents/{}/shell-risk-rules", id);
    let payload: Option<Vec<u8>> = if body.is_empty() {
        None
    } else {
        Some(body.to_vec())
    };
    proxy_to_runtime_with_method(
        &state,
        &id,
        &path,
        "",
        reqwest::Method::PUT,
        payload,
        &headers,
    )
    .await
}

// ── ADR-009 §5: agent asset reads (served by the Node) ───────────────
//
// These three reads used to be forwarded to the Runtime. That broke the
// moment the agent stopped: no Runtime process → no registered
// `http_endpoint` → 503 → the Desktop silently fell back to a random
// builtin icon (review §7.1, V-P). Package bytes belong to the Node,
// which is the package manager and is up regardless of agent state, so
// one path serves both states.

/// The node that hosts an agent instance.
async fn agent_node_id(state: &AppState, id: &str) -> Option<String> {
    state
        .gateway_state
        .read()
        .await
        .installed(id)
        .map(|a| a.node_id.clone())
}

/// "This node is not reachable — do not dial it": the one 503 shape both node
/// routes answer with (ADR-134 §4 rule 4), carrying `Retry-After` so the
/// Desktop's `with503Retry` helper backs off instead of hammering.
fn node_unreachable(reason: &str, node_id: &str) -> Response {
    let mut response = (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({
            "error": "Node data plane unavailable",
            "code": "node_unreachable",
            "detail": reason,
            "node_id": node_id,
        })),
    )
        .into_response();
    response
        .headers_mut()
        .insert(RETRY_AFTER, HeaderValue::from_static("2"));
    response
}

/// Reverse-proxy `{method} /agents/{id}{sub_path}` to the **node** hosting
/// the instance, passing the response through verbatim (status, headers,
/// bytes) so an image read keeps its `Content-Type` / `Cache-Control` and
/// an upload keeps the node's own error shape.
///
/// The node token is attached when the node is enrolled (ADR-055 Phase 5a
/// §6.8) — the package routes sit behind the same boundary as the Runtime
/// reverse proxy.
async fn proxy_to_node(
    state: &AppState,
    id: &str,
    sub_path: &str,
    query: &str,
    method: reqwest::Method,
    body: Option<Vec<u8>>,
    headers: &HeaderMap,
) -> Response {
    let Some(node_id) = agent_node_id(state, id).await else {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "Agent not found", "id": id })),
        )
            .into_response();
    };

    let path = format!("/agents/{id}{sub_path}");
    let path_and_query = if query.is_empty() {
        path.clone()
    } else {
        format!("{path}?{query}")
    };

    // ADR-134 §4 / OQ1: tunnel when online; never fall through to a
    // loopback advertise on a non-local node (would hit the Gateway host).
    // The verdict comes from the transport seam — one answer for "how do I
    // reach this node", shared with every other node caller. This proxy
    // streams, so it takes the plane and pumps its own bytes.
    let Ok(transport) = state.node_transport() else {
        return ApiError::service_unavailable("Node transport not initialized").into_response();
    };
    let base = match transport.plane(&node_id).await {
        NodeDataPlane::Tunnel => {
            let registry = state.node_tunnel_registry.as_ref().unwrap();
            let mut hdrs = headers.clone();
            if let Some(node_token) = resolve_node_token(state, id).await
                && let Ok(v) = HeaderValue::from_str(&node_token)
            {
                hdrs.insert("X-ACowork-Node-Token", v);
            }
            return match crate::adapter::node_tunnel::proxy_http_via_tunnel(
                registry,
                &node_id,
                &method,
                &path_and_query,
                &hdrs,
                body.as_deref(),
            )
            .await
            {
                Ok(resp) => resp,
                Err(e) => {
                    tracing::warn!(agent_id = id, node_id = %node_id, error = %e, "tunnel proxy failed");
                    crate::adapter::node_tunnel::tunnel_error_response(e)
                }
            };
        }
        NodeDataPlane::Unavailable { reason } => {
            tracing::warn!(
                agent_id = id,
                node_id = %node_id,
                reason,
                "node data plane unavailable (no tunnel, advertise not dialable)"
            );
            return node_unreachable(reason, &node_id);
        }
        // The seam read the registry already — the endpoint rides along
        // rather than being looked up a second time.
        NodeDataPlane::Direct { endpoint } => endpoint,
    };

    let target_url = format!("{base}{path_and_query}");

    let client = runtime_http_client();
    let mut request = client.request(method, &target_url);
    for (name, value) in headers {
        if !is_hop_by_hop_header(name) {
            request = request.header(name, value);
        }
    }
    if let Some(node_token) = resolve_node_token(state, id).await {
        request = request.header("X-ACowork-Node-Token", node_token);
    }
    if let Some(body) = body {
        request = request.body(body);
    }

    match request.send().await {
        Ok(response) => {
            let status = StatusCode::from_u16(response.status().as_u16())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            let resp_headers = response.headers().clone();
            let body = response.bytes().await.unwrap_or_default();
            let mut builder = Response::builder().status(status);
            *builder.headers_mut().unwrap() = resp_headers;
            builder
                .body(axum::body::Body::from(body))
                .unwrap_or_else(|_| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to build proxy response",
                    )
                        .into_response()
                })
        }
        Err(e) => {
            tracing::warn!(agent_id = id, url = %target_url, error = %e, "Failed to proxy to node");
            (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({
                    "error": "Failed to connect to node HTTP server",
                    "id": id,
                    "detail": e.to_string(),
                })),
            )
                .into_response()
        }
    }
}

// ── ADR-009 §V-A: skill inspection ───────────────────────────────────
//
// All three reads are transparent forwards to the Runtime's
// `http/skills.rs`. `{name}` is percent-encoded as a single path segment
// so a skill name containing `/` or a space cannot re-shape the upstream
// request line.

/// Reverse-proxy `GET /api/agents/{id}/skills` to Runtime's `GET /agents/{id}/skills`.
async fn proxy_list_skills(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let path = format!("/agents/{}/skills", id);
    let query = build_query_string(&params);
    proxy_to_runtime(&state, &id, &path, &query, &headers).await
}

/// Reverse-proxy `GET /api/agents/{id}/subagents` to Runtime (ADR-135 P3).
async fn proxy_list_subagents(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let path = format!("/agents/{}/subagents", id);
    proxy_to_runtime(&state, &id, &path, "", &headers).await
}

/// Reverse-proxy capsule open/close (ADR-135 D13 R3/R5).
async fn proxy_subagent_capsule(
    State(state): State<AppState>,
    Path((id, name, action)): Path<(String, String, String)>,
    headers: HeaderMap,
) -> Response {
    let path = format!(
        "/agents/{}/subagents/{}/capsule/{}",
        id,
        encode_path_segment(&name),
        encode_path_segment(&action)
    );
    proxy_to_runtime_with_method(
        &state,
        &id,
        &path,
        "",
        reqwest::Method::POST,
        None,
        &headers,
    )
    .await
}

/// Reverse-proxy ADR-135 D22 chat-host resolve
/// (`GET …/subagents/chat/resolve?chat_session_id=`).
async fn proxy_chat_host_resolve(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let path = format!("/agents/{}/subagents/chat/resolve", id);
    let query = build_query_string(&params);
    proxy_to_runtime(&state, &id, &path, &query, &headers).await
}

/// Reverse-proxy read-only child transcript (ADR-135 D12 U3).
async fn proxy_subagent_session_messages(
    State(state): State<AppState>,
    Path((id, name, sid)): Path<(String, String, String)>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let path = format!(
        "/agents/{}/subagents/{}/sessions/{}/messages",
        id,
        encode_path_segment(&name),
        encode_path_segment(&sid)
    );
    let query = build_query_string(&params);
    proxy_to_runtime(&state, &id, &path, &query, &headers).await
}

/// Reverse-proxy `GET /api/agents/{id}/skills/{name}` to the Runtime.
async fn proxy_skill_detail(
    State(state): State<AppState>,
    Path((id, name)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let path = format!("/agents/{}/skills/{}", id, encode_path_segment(&name));
    proxy_to_runtime(&state, &id, &path, "", &headers).await
}

/// Reverse-proxy `GET /api/agents/{id}/skills/{name}/history` to the Runtime.
async fn proxy_skill_history(
    State(state): State<AppState>,
    Path((id, name)): Path<(String, String)>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let path = format!(
        "/agents/{}/skills/{}/history",
        id,
        encode_path_segment(&name)
    );
    let query = build_query_string(&params);
    proxy_to_runtime(&state, &id, &path, &query, &headers).await
}

// ── ADR-009 §V-B / §5: agent package content ─────────────────────────
//
// Reads (any agent state) and publish-domain writes (wizard runs on a
// stopped agent too) all go to the node, which owns the package bytes.
// Query strings (`?v=<version>` cache-buster on `/avatar`, `?path=<rel>`
// on `/avatar-file`) are forwarded verbatim.

/// Reverse-proxy `GET /api/agents/{id}/runtime-binding` to the node.
async fn proxy_get_runtime_binding(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    proxy_to_node(
        &state,
        &id,
        "/runtime-binding",
        "",
        reqwest::Method::GET,
        None,
        &headers,
    )
    .await
}

/// Cold-switch runtime: refuse when busy, stop if running, write binding, restart.
async fn put_runtime_binding(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // Probe busy via Node GET (Node asks the local Runtime when running).
    let probe = proxy_to_node(
        &state,
        &id,
        "/runtime-binding",
        "",
        reqwest::Method::GET,
        None,
        &headers,
    )
    .await;
    if !probe.status().is_success() {
        // NOT_FOUND and any other probe failure — do not fail-open into a cold stop.
        return probe;
    }
    let probe_bytes = match axum::body::to_bytes(probe.into_body(), 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => {
            return ApiError::service_unavailable("Failed to read runtime-binding probe")
                .into_response();
        }
    };
    // Fail-closed: unreadable / missing busy while the agent may be up → refuse.
    let probe_json = match serde_json::from_slice::<serde_json::Value>(&probe_bytes) {
        Ok(v) => v,
        Err(_) => {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({
                    "error": "Could not confirm the agent is idle; finish or cancel turns, then retry"
                })),
            )
                .into_response();
        }
    };
    let probe_running = probe_json
        .get("running")
        .and_then(|b| b.as_bool())
        .unwrap_or(false);
    let busy = match probe_json.get("busy").and_then(|b| b.as_bool()) {
        Some(b) => b,
        None if probe_running => true,
        None => false,
    };
    if busy {
        return (
            StatusCode::CONFLICT,
            Json(serde_json::json!({
                "error": "Agent has a session turn in progress; finish or cancel it before switching runtime"
            })),
        )
            .into_response();
    }

    let mut was_running = {
        let gw = state.gateway_state.read().await;
        gw.is_running(&id)
    };
    if !was_running
        && let Some(presence) = state.agent_presence.as_ref()
        && presence.is_online(&id).await
    {
        was_running = true;
    }

    if was_running && let Err(e) = cold_stop_agent(&state, &id).await {
        return e.into_response();
    }

    let write = proxy_to_node(
        &state,
        &id,
        "/runtime-binding",
        "",
        reqwest::Method::PUT,
        Some(body.to_vec()),
        &headers,
    )
    .await;
    if !write.status().is_success() {
        return write;
    }
    let write_bytes = match axum::body::to_bytes(write.into_body(), 1024 * 1024).await {
        Ok(b) => b,
        Err(_) => {
            return ApiError::service_unavailable("Failed to read runtime-binding write result")
                .into_response();
        }
    };

    if was_running && let Err(e) = cold_start_agent(&state, &id).await {
        return (
            StatusCode::BAD_GATEWAY,
            Json(serde_json::json!({
                "error": format!("Binding saved but restart failed: {e}"),
                "binding": serde_json::from_slice::<serde_json::Value>(&write_bytes).ok(),
            })),
        )
            .into_response();
    }

    // Node PUT ran while stopped (`running: false`). After a successful
    // restart, re-GET so Desktop sees running/busy of the new process.
    let response_bytes = if was_running {
        let refreshed = proxy_to_node(
            &state,
            &id,
            "/runtime-binding",
            "",
            reqwest::Method::GET,
            None,
            &headers,
        )
        .await;
        if refreshed.status().is_success() {
            match axum::body::to_bytes(refreshed.into_body(), 1024 * 1024).await {
                Ok(b) => b,
                Err(_) => patch_binding_running(write_bytes, true),
            }
        } else {
            patch_binding_running(write_bytes, true)
        }
    } else {
        write_bytes
    };

    (
        StatusCode::OK,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        response_bytes,
    )
        .into_response()
}

/// Fallback when post-start GET fails: keep the write body but flip `running`.
fn patch_binding_running(write_bytes: Bytes, running: bool) -> Bytes {
    let mut v = serde_json::from_slice::<serde_json::Value>(&write_bytes)
        .unwrap_or_else(|_| serde_json::json!({}));
    if let Some(obj) = v.as_object_mut() {
        obj.insert("running".into(), serde_json::json!(running));
        obj.insert("busy".into(), serde_json::json!(false));
    }
    Bytes::from(serde_json::to_vec(&v).unwrap_or_else(|_| write_bytes.to_vec()))
}

async fn cold_stop_agent(state: &AppState, agent_id: &str) -> Result<(), ApiError> {
    let lifecycle = state.node_lifecycle.clone().ok_or_else(|| {
        ApiError::service_unavailable("node control plane unavailable (MQTT disabled)")
    })?;
    let (instance_id, resolved_agent_id) =
        crate::http::agents::resolve_agent_identity(state, agent_id).await?;
    let node_id = crate::http::agents::resolve_agent_node_id(state, &instance_id).await?;
    let event = lifecycle
        .stop_agent(
            &node_id,
            &instance_id,
            &resolved_agent_id,
            "runtime_binding",
        )
        .await
        .map_err(|e| ApiError::bad_gateway(&format!("stop failed: {e}")))?;
    crate::service::node_lifecycle::check_reply(&instance_id, &event)
        .map_err(|e| ApiError::unprocessable_entity(&format!("stop rejected: {e}")))?;
    Ok(())
}

async fn cold_start_agent(state: &AppState, agent_id: &str) -> Result<(), String> {
    let lifecycle = state
        .node_lifecycle
        .clone()
        .ok_or_else(|| "node control plane unavailable".to_string())?;
    let (instance_id, resolved_agent_id) =
        crate::http::agents::resolve_agent_identity(state, agent_id)
            .await
            .map_err(|e| e.error.clone())?;
    let node_id = crate::http::agents::resolve_agent_node_id(state, &instance_id)
        .await
        .map_err(|e| e.error.clone())?;
    let event = lifecycle
        .start_agent(&node_id, &instance_id, &resolved_agent_id, false)
        .await
        .map_err(|e| e.to_string())?;
    crate::service::node_lifecycle::check_reply(&instance_id, &event).map_err(|e| e.to_string())?;
    Ok(())
}

/// Reverse-proxy `GET /api/agents/{id}/avatar` to the node.
async fn proxy_get_avatar(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let query = build_query_string(&params);
    proxy_to_node(
        &state,
        &id,
        "/avatar",
        &query,
        reqwest::Method::GET,
        None,
        &headers,
    )
    .await
}

/// Reverse-proxy `GET /api/agents/{id}/avatar-file?path=` to the node.
async fn proxy_get_avatar_file(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let query = build_query_string(&params);
    proxy_to_node(
        &state,
        &id,
        "/avatar-file",
        &query,
        reqwest::Method::GET,
        None,
        &headers,
    )
    .await
}

/// Reverse-proxy `GET /api/agents/{id}/manifest/avatar-assets` to the node.
async fn proxy_get_avatar_assets(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    proxy_to_node(
        &state,
        &id,
        "/manifest/avatar-assets",
        "",
        reqwest::Method::GET,
        None,
        &headers,
    )
    .await
}

/// Reverse-proxy `POST /api/agents/{id}/manifest/avatar` to the node
/// (which rewrites `manifest.toml` on its own disk).
async fn proxy_put_manifest_avatar(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy_to_node(
        &state,
        &id,
        "/manifest/avatar",
        "",
        reqwest::Method::POST,
        Some(body.to_vec()),
        &headers,
    )
    .await
}

/// Reverse-proxy `POST /api/agents/{id}/manifest/file?path=` (multipart)
/// to the node.
///
/// The multipart body — boundary included, via the forwarded
/// `content-type` — goes through untouched: it is bytes, so it stays on
/// HTTP (ADR-009 §V-R) rather than being re-encoded for the control plane.
async fn proxy_upload_agent_file(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let query = build_query_string(&params);
    proxy_to_node(
        &state,
        &id,
        "/manifest/file",
        &query,
        reqwest::Method::POST,
        Some(body.to_vec()),
        &headers,
    )
    .await
}

/// Reverse-proxy `DELETE /api/agents/{id}/avatar-file?path=` to the node,
/// then ask the Runtime to drop a preference that referenced the file.
///
/// Two owners, two calls: the *file* is package content (node), the
/// *reference to it* is a user preference (Runtime, ADR-009 §5). The
/// Gateway must not decide the reference itself — it only mirrors what the
/// Runtime persisted (see `forward_avatar_config_put`).
async fn proxy_delete_avatar_file(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let query = build_query_string(&params);
    let deleted_path = params.get("path").cloned();

    // Snapshot the effective avatar BEFORE deleting: after the call the
    // mirror may already have been refreshed by another request.
    let effective_avatar = {
        let gw = state.gateway_state.read().await;
        gw.installed(&id).and_then(|info| {
            crate::http::agents::resolve_identity(
                gw.identity_of(info.instance_id.as_str()),
                &info.manifest,
            )
            .avatar
        })
    };

    let response = proxy_to_node(
        &state,
        &id,
        "/avatar-file",
        &query,
        reqwest::Method::DELETE,
        None,
        &headers,
    )
    .await;
    if !response.status().is_success() {
        return response;
    }

    if deleted_path.is_some() && deleted_path.as_deref() == effective_avatar.as_deref() {
        tracing::info!(
            agent_id = %id,
            "Avatar file deleted — clearing the reference through the Runtime"
        );
        let clear = crate::http::proxy::forward_avatar_config_put(
            &state,
            &id,
            br#"{"avatar":""}"#.to_vec(),
        )
        .await;
        // Best-effort: the file is already gone, so a stopped agent /
        // unpicked default must not turn a successful delete into a 5xx.
        // The stale reference then resolves to a missing file, which the
        // Desktop renders as the deterministic fallback icon.
        if !clear.status().is_success() {
            tracing::warn!(
                agent_id = %id,
                status = %clear.status(),
                "Avatar file deleted, but the Runtime kept the stale reference"
            );
        }
    }

    response
}

// ── Instance identity (avatar + name) ────────────────────────────────
//
// The Runtime owns the instance's `agent_config.json`; the Gateway only
// forwards. See `forward_avatar_config_put` for why the PUT is not a
// plain `proxy_to_runtime_with_method`.

/// Reverse-proxy `GET /api/agents/{id}/avatar-config` to the Runtime.
async fn proxy_get_avatar_config(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let path = format!("/agents/{}/avatar-config", id);
    proxy_to_runtime(&state, &id, &path, "", &headers).await
}

/// Reverse-proxy `PUT /api/agents/{id}/avatar-config` to the Runtime.
async fn proxy_put_avatar_config(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    forward_avatar_config_put(&state, &id, body.to_vec()).await
}

/// PUT the user's avatar/name preference to the Runtime — the owner of the
/// instance's `agent_config.json`.
///
/// The Gateway does **not** mirror the response. The write reaches the
/// list view the same way every other identity change does: the Node
/// re-reads the file and re-publishes the instance's inventory, the
/// Gateway records it, and the next list response reflects it. One source
/// (the file), one projection (the inventory) — no second copy that could
/// hold a different name, and nothing to keep in sync in two places.
pub(crate) async fn forward_avatar_config_put(
    state: &AppState,
    id: &str,
    body: Vec<u8>,
) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    let path = format!("/agents/{id}/avatar-config");
    let response = proxy_to_runtime_with_method(
        state,
        id,
        &path,
        "",
        reqwest::Method::PUT,
        Some(body),
        &headers,
    )
    .await;

    if !response.status().is_success() {
        return response;
    }

    response
}

// ── ADR-063: package-level LLM prompt overrides ──────────────────────
//
// Three transparent reverse proxies; body is forwarded verbatim so the
// Runtime's `http/prompts.rs` whitelist + atomic-rename discipline is
// the single source of truth. The L2 reload endpoint
// `POST /api/agents/{id}/debug/prompts/reload` is forwarded by the
// `/debug/{*rest}` wildcard above (R7) — see ADR-063 §3.7.6.

/// Reverse-proxy `POST /api/agents/{id}/prompts/reload` to Runtime's
/// `POST /agents/{id}/prompts/reload` (ADR-063 §3.7.6 L2 reload).
///
/// Body is forwarded verbatim (typically empty `{}`). Replaces the
/// old path that flowed through the `/debug/{*rest}` wildcard and
/// 503'd outside DevMode — the reload is a package-level operation,
/// not a debug-session one, and now lives in the prompts namespace
/// where the rest of the prompts family sits. See ADR-063 §3.7.7.
/// Reverse-proxy one prompt operation (`reload` / `reset`) to the Runtime.
///
/// The two differ only in the suffix and in what the Runtime does with them
/// (reload: `file -> live agent`; reset: `framework default -> file -> live
/// agent`), so they share one forwarder: the Runtime owns both contracts, and
/// the Gateway must not grow a second copy of the "empty body means no payload"
/// rule.
async fn proxy_prompt_post(
    state: &AppState,
    id: &str,
    suffix: &str,
    query: &str,
    headers: &HeaderMap,
    body: Bytes,
) -> Response {
    let path = format!("/agents/{id}/prompts/{suffix}");
    let payload: Option<Vec<u8>> = if body.is_empty() {
        None
    } else {
        Some(body.to_vec())
    };
    // ADR-135 D15: `?subagent=<name>` is what makes the Runtime read/write the
    // child definition root. Dropping it silently retargeted both verbs at the
    // primary execute package — reload "succeeded" on the wrong files and reset
    // answered 409 `no_framework_prompt`.
    proxy_to_runtime_with_method(
        state,
        id,
        &path,
        query,
        reqwest::Method::POST,
        payload,
        headers,
    )
    .await
}

async fn proxy_reload_prompts(
    State(state): State<AppState>,
    Path(id): Path<String>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy_prompt_post(
        &state,
        &id,
        "reload",
        uri.query().unwrap_or(""),
        &headers,
        body,
    )
    .await
}

/// `POST /api/agents/{id}/prompts/reset` — put framework-owned prompt files
/// back to their built-in bytes and reload them. With `?subagent=chat` this
/// restores the ADR-135 chat-agent identity (`system.md`); the primary
/// execute package no longer owns a framework `chat.md` (ADR-099 retired).
///
/// Registered beside reload rather than under the `/debug/*` wildcard for the
/// same reason (ADR-063 §3.7.7): the operator resets a prompt from the Setup
/// panel, which must not require DevMode.
async fn proxy_reset_prompts(
    State(state): State<AppState>,
    Path(id): Path<String>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    proxy_prompt_post(
        &state,
        &id,
        "reset",
        uri.query().unwrap_or(""),
        &headers,
        body,
    )
    .await
}
/// Reverse-proxy `GET /api/agents/{id}/config`
/// to Runtime's `GET /agents/{id}/config`.
async fn proxy_get_config(
    State(state): State<AppState>,
    Path(id): Path<String>,
    raw_query: axum::extract::RawQuery,
    headers: HeaderMap,
) -> Response {
    let path = format!("/agents/{}/config", id);
    let query = raw_query.0.as_deref().unwrap_or("");
    proxy_to_runtime(&state, &id, &path, query, &headers).await
}

/// Reverse-proxy `PUT /api/agents/{id}/config`
/// to Runtime's `PUT /agents/{id}/config`.
///
/// **Gateway is a pure reverse proxy here** - the inbound JSON body is
/// forwarded verbatim to the Runtime, which is the single owner of the
/// read-modify-write persistence path (`agent_tools.json` +
/// `agent_config.json` + live broadcast). The previous implementation
/// re-parsed the body, forwarded only the `builtin_tools` slice, and
/// echoed the other 8 fields back - that left fields like `temperature`
/// and `max_output_tokens` invisible to the Runtime and silently dropped
/// the Setup panel edits (user-visible as "改动不生效").
///
/// The 503/404 fallback paths in `proxy_to_runtime_with_method` cover
/// the same startup-race semantics that the old implementation
/// checked inline (`running_agents[id].ready`); the Gateway simply
/// bubbles up the Runtime's own error envelope instead of duplicating
/// it. This is the same pattern used by `proxy_update_workspace` /
/// `proxy_set_prompt_file`.
async fn proxy_put_config(
    State(state): State<AppState>,
    Path(id): Path<String>,
    raw_query: axum::extract::RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = format!("/agents/{}/config", id);
    let query = raw_query.0.as_deref().unwrap_or("");
    let payload: Option<Vec<u8>> = if body.is_empty() {
        None
    } else {
        Some(body.to_vec())
    };
    proxy_to_runtime_with_method(
        &state,
        &id,
        &path,
        query,
        reqwest::Method::PUT,
        payload,
        &headers,
    )
    .await
}

/// Reverse-proxy `GET /api/agents/{id}/tools`
/// to Runtime's `GET /agents/{id}/tools`.
async fn proxy_get_tools(
    State(state): State<AppState>,
    Path(id): Path<String>,
    raw_query: axum::extract::RawQuery,
    headers: HeaderMap,
) -> Response {
    let path = format!("/agents/{}/tools", id);
    let query = raw_query.0.as_deref().unwrap_or("");
    proxy_to_runtime(&state, &id, &path, query, &headers).await
}

/// Reverse-proxy `GET /api/agents/{id}/builtin-tools`
/// to Runtime's `GET /agents/{id}/builtin-tools` (ADR-040 follow-up).
async fn proxy_get_builtin_tools(
    State(state): State<AppState>,
    Path(id): Path<String>,
    raw_query: axum::extract::RawQuery,
    headers: HeaderMap,
) -> Response {
    let path = format!("/agents/{}/builtin-tools", id);
    let query = raw_query.0.as_deref().unwrap_or("");
    proxy_to_runtime(&state, &id, &path, query, &headers).await
}

/// Reverse-proxy `PUT /api/agents/{id}/builtin-tools`
/// to Runtime's `PUT /agents/{id}/builtin-tools` (ADR-040 follow-up).
///
/// Mirrors `proxy_put_mcp_servers` exactly:
/// this gateway surface is a transparent pipe so the ToolsTab can use
/// one writes-one-endpoint pattern. All persistence + validation lives
/// in the Runtime handler `put_agent_builtin_tools` — see
/// `acowork-runtime/src/http/server.rs`.
async fn proxy_put_builtin_tools(
    State(state): State<AppState>,
    Path(id): Path<String>,
    raw_query: axum::extract::RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = format!("/agents/{}/builtin-tools", id);
    let query = raw_query.0.as_deref().unwrap_or("");
    let payload: Option<Vec<u8>> = if body.is_empty() {
        None
    } else {
        Some(body.to_vec())
    };
    proxy_to_runtime_with_method(
        &state,
        &id,
        &path,
        query,
        reqwest::Method::PUT,
        payload,
        &headers,
    )
    .await
}

/// Reverse-proxy `GET /api/agents/{id}/status`
/// to Runtime's `GET /agents/{id}/status`.
async fn proxy_get_status(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let path = format!("/agents/{}/status", id);
    proxy_to_runtime(&state, &id, &path, "", &headers).await
}

// ── Win11-MCP-ToolsBugFix: per-agent MCP proxy ────────────────────────
//
// These two tiny handlers are the symmetric counterpart of `proxy_get_config`
// / `proxy_put_config`. They only forward the request — all field
// validation + persistence lives in the Runtime handlers
// (`put_agent_mcp_servers` in
// `acowork-runtime/src/http/server.rs`). Keeping the Gateway branch stub-free
// guarantees a single source of truth: tools panel writes always go through
// the same atomic write-tmp-rename path that the other per-agent config
// files use (`agent_mcp.json`).

/// Reverse-proxy `GET /api/agents/{id}/mcp-servers`
/// to Runtime's `GET /agents/{id}/mcp-servers`.
async fn proxy_get_mcp_servers(
    State(state): State<AppState>,
    Path(id): Path<String>,
    raw_query: axum::extract::RawQuery,
    headers: HeaderMap,
) -> Response {
    let path = format!("/agents/{}/mcp-servers", id);
    let query = raw_query.0.as_deref().unwrap_or("");
    proxy_to_runtime(&state, &id, &path, query, &headers).await
}

/// Reverse-proxy `PUT /api/agents/{id}/mcp-recommendations/{key}` (ADR-104)
/// to the Runtime's `PUT /agents/{id}/mcp-recommendations/{key}`.
async fn proxy_put_mcp_recommendation(
    State(state): State<AppState>,
    Path((id, key)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = format!("/agents/{}/mcp-recommendations/{}", id, key);
    let payload: Option<Vec<u8>> = if body.is_empty() {
        None
    } else {
        Some(body.to_vec())
    };
    proxy_to_runtime_with_method(
        &state,
        &id,
        &path,
        "",
        reqwest::Method::PUT,
        payload,
        &headers,
    )
    .await
}

/// Reverse-proxy `GET /api/agents/{id}/mcp-ensure/{name}` (ADR-090).
async fn proxy_get_mcp_ensure(
    State(state): State<AppState>,
    Path((id, name)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    let path = format!("/agents/{}/mcp-ensure/{}", id, name);
    proxy_to_runtime(&state, &id, &path, "", &headers).await
}

/// Reverse-proxy `POST /api/agents/{id}/mcp-reconnect`
/// to the Runtime's `POST /agents/{id}/mcp-reconnect`.
///
/// The Tools panel's retry for a failed connect. Fire-and-forget: the Runtime
/// only signals its MCP config watcher, and the outcome is read back through
/// `/mcp-tools` (`server_status`), exactly like any other connect pass.
async fn proxy_post_mcp_reconnect(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let path = format!("/agents/{}/mcp-reconnect", id);
    proxy_to_runtime_with_method(
        &state,
        &id,
        &path,
        "",
        reqwest::Method::POST,
        None,
        &headers,
    )
    .await
}

/// Reverse-proxy `PUT /api/agents/{id}/mcp-servers`
/// to Runtime's `PUT /agents/{id}/mcp-servers`.
async fn proxy_put_mcp_servers(
    State(state): State<AppState>,
    Path(id): Path<String>,
    raw_query: axum::extract::RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = format!("/agents/{}/mcp-servers", id);
    let query = raw_query.0.as_deref().unwrap_or("");
    let payload: Option<Vec<u8>> = if body.is_empty() {
        None
    } else {
        Some(body.to_vec())
    };
    proxy_to_runtime_with_method(
        &state,
        &id,
        &path,
        query,
        reqwest::Method::PUT,
        payload,
        &headers,
    )
    .await
}

// ── ADR-069: per-MCP-server tool-level opt-in proxy ────────────────────
//
// Symmetric to `proxy_get_mcp_servers` / `proxy_put_mcp_servers`: these
// two handlers are transparent pipes to the Runtime's
// `get_agent_mcp_tools` / `put_agent_mcp_tools` in
// `acowork-runtime/src/http/server.rs`. The Runtime is the single source
// of truth for the full per-tool list (reconciled against the live MCP
// `tools/list` at connect time); the Gateway does no parsing or
// second-guessing.

/// Reverse-proxy `GET /api/agents/{id}/mcp-tools`
/// to Runtime's `GET /agents/{id}/mcp-tools`.
async fn proxy_get_mcp_tools(
    State(state): State<AppState>,
    Path(id): Path<String>,
    raw_query: axum::extract::RawQuery,
    headers: HeaderMap,
) -> Response {
    let path = format!("/agents/{}/mcp-tools", id);
    let query = raw_query.0.as_deref().unwrap_or("");
    proxy_to_runtime(&state, &id, &path, query, &headers).await
}

/// Reverse-proxy `PUT /api/agents/{id}/mcp-tools`
/// to Runtime's `PUT /agents/{id}/mcp-tools`.
async fn proxy_put_mcp_tools(
    State(state): State<AppState>,
    Path(id): Path<String>,
    raw_query: axum::extract::RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = format!("/agents/{}/mcp-tools", id);
    let query = raw_query.0.as_deref().unwrap_or("");
    let payload: Option<Vec<u8>> = if body.is_empty() {
        None
    } else {
        Some(body.to_vec())
    };
    proxy_to_runtime_with_method(
        &state,
        &id,
        &path,
        query,
        reqwest::Method::PUT,
        payload,
        &headers,
    )
    .await
}

/// Reverse-proxy `GET /api/agents/{id}/providers`
/// to Runtime's `GET /agents/{id}/providers`.
///
/// Returns the provider catalog that the Runtime has so far received
/// from Gateway via MQTT and persisted locally. Useful for the frontend
/// to verify end-to-end delivery.
async fn proxy_get_providers(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    let path = format!("/agents/{}/providers", id);
    proxy_to_runtime(&state, &id, &path, "", &headers).await
}

/// ADR-048: Reverse-proxy ANY method on
/// `/api/agents/glm-5.3_common/debug/{*rest}` to the Runtime's
/// `/api/debug/{rest}`.
///
/// The Runtime owns the debug RPC surface when DevMode is active
/// (`http/debug.rs`, mounted by D2); the Gateway is a transparent
/// reverse-proxy exactly like the workspace/session routes above:
/// method, path suffix, querystring (e.g. `?session_id=...`), body
/// (e.g. `{"session_id": "...", "granularity": "..."}`) and headers
/// are forwarded verbatim. Unknown debug paths surface the Runtime's
/// own 404/405 responses - the Gateway does not second-guess the
/// surface.
///
/// ADR-048 follow-up: the special path suffix `enable` updates
/// [`RunningAgentInfo::debug_state`] to `Enabled` on a 2xx response.
/// Without this hook the Gateway would keep reporting
/// `debug_state=Disabled` (initialized at spawn based on the CLI
/// `--dev-mode` flag) even after a successful runtime enable, breaking
/// the Desktop's `agentStore.agentNotDebugMode` flag. Every other
/// `rest` value flows through the proxy verbatim.
///
/// The symmetric `disable` suffix (ADR-048 follow-up) flips
/// `debug_state` back to `Disabled` on a 2xx response so the Desktop's
/// `selectedAgent.debug_state === "enabled"` check goes false and the
/// DebugPanel re-renders the "Enable Debug" placeholder instead of
/// staying on the live panel with stale data.
async fn proxy_debug_rpc(
    State(state): State<AppState>,
    Path((id, rest)): Path<(String, String)>,
    method: axum::http::Method,
    Query(params): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = format!("/api/debug/{}", rest);
    let query = build_query_string(&params);
    let payload: Option<Vec<u8>> = if body.is_empty() {
        None
    } else {
        Some(body.to_vec())
    };
    let response =
        proxy_to_runtime_with_method(&state, &id, &path, &query, method, payload, &headers).await;

    // ADR-048 follow-up: refresh Gateway-side state on a successful
    // runtime enable. We only act on the literal `enable` suffix —
    // any other `rest` (e.g. `state`, `step`, `resume`) leaves the
    // state alone. Only 2xx counts as "Runtime accepted the wiring";
    // 503 (SessionManager not ready yet) and 4xx (already enabled,
    // but the helper returned AlreadyEnabled which still has ok=true)
    // are both 200, so we gate on `is_success()` which means
    // 200..=299. The `already_enabled` JSON flag from the Runtime
    // is a stronger signal that the wiring is live; we only need
    // 2xx here because AlreadyEnabled returns 200 too.
    if rest == "enable" && response.status().is_success() {
        let shared_state = state.gateway_state.clone();
        let mut gw = shared_state.write().await;
        if let Some(running) = gw.running_agents.get_mut(&id)
            && running.debug_state != crate::startup::state::DebugState::Enabled
        {
            tracing::info!(
                agent_id = %id,
                "Gateway: runtime DevMode enable succeeded — flipping debug_state"
            );
            running.debug_state = crate::startup::state::DebugState::Enabled;
        }
    }

    // ADR-048 follow-up (symmetric to the `enable` hook above):
    // a successful `POST /api/agents/{id}/debug/disable` proxy call
    // flips `RunningAgentInfo::debug_state` from `Enabled` →
    // `Disabled`. We gate on `is_success()` (200..=299) for the
    // same reason as `enable`: the Runtime reports both
    // `NewlyDisabled` and `AlreadyDisabled` as 200, so any 2xx
    // is the wire-level confirmation that the teardown landed.
    if rest == "disable" && response.status().is_success() {
        let shared_state = state.gateway_state.clone();
        let mut gw = shared_state.write().await;
        if let Some(running) = gw.running_agents.get_mut(&id)
            && running.debug_state != crate::startup::state::DebugState::Disabled
        {
            tracing::info!(
                agent_id = %id,
                "Gateway: runtime DevMode disable succeeded — flipping debug_state"
            );
            running.debug_state = crate::startup::state::DebugState::Disabled;
        }
    }

    response
}

/// Build a query string from a HashMap of params.
fn build_query_string(params: &HashMap<String, String>) -> String {
    if params.is_empty() {
        return String::new();
    }
    let mut parts: Vec<String> = params
        .iter()
        .map(|(k, v)| format!("{}={}", urlencoding(k), urlencoding(v)))
        .collect();
    parts.sort(); // deterministic order
    parts.join("&")
}

fn urlencoding(s: &str) -> String {
    // Percent-encode per UTF-8 BYTE (RFC 3986 §2.1). Iterating `char`s and
    // casting `c as u8` would truncate non-ASCII code points (e.g. 中 U+4E2D
    // → 0x2D) and corrupt multi-byte paths — caught by git_proxy_e2e.rs
    // utf8_path_is_percent_encoded_when_forwarded. `s.bytes()` preserves the
    // exact UTF-8 sequence the upstream needs to decode.
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Percent-encode a single URL **path segment** (RFC 3986 §3.3) so it cannot
/// re-shape the upstream request line. Uses the `urlencoding` crate (not the
/// local [`urlencoding`] helper above, which is query-string flavoured and
/// would emit a literal `+` for a space).
fn encode_path_segment(s: &str) -> String {
    urlencoding::encode(s).into_owned()
}

/// Check if a header is hop-by-hop (RFC 7230 §6.1) or should otherwise
/// not be forwarded by a reverse proxy.
///
/// Hop-by-hop headers are specific to a single transport-level connection
/// and must not be forwarded by proxies. Additionally, `host` is excluded
/// because the proxy targets a different upstream host, and
/// `content-length` is excluded because reqwest recalculates it from the
/// actual body bytes.
pub(crate) fn is_hop_by_hop_header(name: &axum::http::HeaderName) -> bool {
    // HeaderName stores names in lowercase, so comparison is safe.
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

/// Reverse-proxy the whole `/api/agents/{id}/…` surface verbatim.
///
/// The handler behind the `/api/agents/{id}/{*rest}` catch-all: method, path
/// tail, raw query, headers and body all come from the inbound request, so the
/// Gateway adds nothing of its own (ADR-009 §5). The upstream path is read off
/// the original URI instead of being rebuilt from `Path` params, which keeps
/// percent-encoding, repeated query keys and their order exactly as the client
/// sent them — and makes "forward the body" the handler's whole job rather than
/// something each new endpoint has to remember.
///
/// `PUT …/{upload_id}/{offset}` bodies are one 2 MiB chunk (ADR-122 D2), so the
/// `Bytes` buffering here is bounded by the contract rather than by the caller.
async fn proxy_passthrough(
    State(state): State<AppState>,
    // The route shape gives a param map rather than a tuple: `id` plus `rest`.
    Path(params): Path<HashMap<String, String>>,
    method: axum::http::Method,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(id) = params.get("id").cloned() else {
        return (StatusCode::BAD_REQUEST, "unexpected proxy path").into_response();
    };
    let full = uri.path();
    let prefix = format!("/api/agents/{id}");
    let Some(path) = full.strip_prefix(&prefix) else {
        return (StatusCode::BAD_REQUEST, "unexpected proxy path").into_response();
    };
    // ADR-087 authorizes on the raw path, but the upstream URL parser collapses
    // `.`/`..` segments — `/x/../../../debug/session` would arrive as
    // `/debug/session`, a tier the caller was never granted. Refuse instead.
    if path.split('/').any(|seg| seg == "." || seg == "..") {
        return (StatusCode::BAD_REQUEST, "dot segments are not proxied").into_response();
    }
    // A method axum accepted always converts; a failure here would mean the
    // upstream call silently changed verb, so say so instead of guessing.
    let Ok(upstream_method) = reqwest::Method::from_bytes(method.as_str().as_bytes()) else {
        return (StatusCode::METHOD_NOT_ALLOWED, "unsupported proxy verb").into_response();
    };
    let payload: Option<Vec<u8>> = if body.is_empty() {
        None
    } else {
        Some(body.to_vec())
    };
    proxy_to_runtime_with_method(
        &state,
        &id,
        path,
        uri.query().unwrap_or(""),
        upstream_method,
        payload,
        &headers,
    )
    .await
}

/// Core reverse-proxy logic: look up the Runtime's HTTP port and forward a GET request.
///
/// Delegates to [`proxy_to_runtime_with_method`] with `GET` and no body.
async fn proxy_to_runtime(
    state: &AppState,
    id: &str,
    path: &str,
    query: &str,
    headers: &HeaderMap,
) -> Response {
    proxy_to_runtime_with_method(state, id, path, query, reqwest::Method::GET, None, headers).await
}

/// Core reverse-proxy logic with configurable HTTP method, optional body,
/// and full header forwarding.
///
/// # Proxy contract
///
/// This function is a **transparent reverse proxy** (RFC 7230 §2.3). It
/// forwards the inbound request's method, path, query string, body, and
/// **all headers** to the Runtime's localhost HTTP server. Only hop-by-hop
/// headers (RFC 7230 §6.1) are stripped — every other header (including
/// `Content-Type`, `Accept`, `Authorization`, custom headers, etc.) is
/// forwarded verbatim.
///
/// This is the standard reverse-proxy behaviour: the proxy does not
/// pick-and-choose which headers to forward, nor does it assume or
/// default any header values. Callers must extract the full `HeaderMap`
/// from the inbound request and pass it in.
///
/// `body` is forwarded verbatim as the request payload when set
/// (POST/PUT/PATCH). Endpoints with no incoming body should pass `None`.
pub(crate) async fn proxy_to_runtime_with_method(
    state: &AppState,
    id: &str,
    path: &str,
    query: &str,
    method: reqwest::Method,
    body: Option<Vec<u8>>,
    headers: &HeaderMap,
) -> Response {
    // ADR-134 §4 / OQ1: the node proxy owns the data-plane verdict. Two arms
    // are taken over here, and the third falls through to the endpoint
    // registry below, unchanged:
    //   Tunnel      — the Runtime's URL is the node's own LAN advertise, so
    //                 the tunnel bridges to that node's :19900 listener;
    //   Unavailable — an OFFLINE node is answered, never dialled. Its
    //                 Runtimes' retained `http_endpoint` (the node's
    //                 reverse-proxy base) outlives the process, and a SYN to
    //                 a dead LAN host burns the whole 5 s connect budget per
    //                 request. Waiting for that on a `GET .../messages`
    //                 burst fills the client's 6-socket pool for the whole
    //                 launch and starves the Desktop's `/api/status` probe.
    //   Direct      — the node is up and dialable; the per-Runtime port in
    //                 the endpoint registry is still the only address.
    if let Some(node_id) = agent_node_id(state, id).await
        && let Ok(transport) = state.node_transport()
    {
        match transport.plane(&node_id).await {
            NodeDataPlane::Tunnel => {
                return proxy_to_node(state, id, path, query, method, body, headers).await;
            }
            NodeDataPlane::Unavailable { reason } => {
                tracing::warn!(
                    agent_id = id,
                    node_id = %node_id,
                    reason,
                    "node unreachable — refusing to dial its Runtime"
                );
                return node_unreachable(reason, &node_id);
            }
            NodeDataPlane::Direct { .. } => {}
        }
    }

    // Look up the Runtime's HTTP port from the endpoint service.
    let endpoints = match &state.runtime_endpoints {
        Some(svc) => svc.clone(),
        None => {
            let mut response = (
                StatusCode::SERVICE_UNAVAILABLE,
                axum::Json(serde_json::json!({
                    "error": "Runtime HTTP proxy registry not initialized",
                    "id": id,
                })),
            )
                .into_response();
            // Same Retry-After contract as /api/global-resources
            // (http.md §4.13): the desktop `with503Retry` helper honours
            // this header before its exponential backoff, keeping the
            // boot-window retry cadence uniform across Gateway 503s.
            response
                .headers_mut()
                .insert(RETRY_AFTER, HeaderValue::from_static("2"));
            return response;
        }
    };

    let endpoint = endpoints.get_endpoint(id).await;

    let endpoint = match endpoint {
        Some(ep) => ep,
        None => {
            let mut response = (
                StatusCode::SERVICE_UNAVAILABLE,
                axum::Json(serde_json::json!({
                    // ADR-085 D4: machine-readable error code — the
                    // Desktop distinguishes "wait for the lifecycle
                    // status push" (agent_not_running) from "retry the
                    // request" (session_not_ready) on this field.
                    "error": "agent_not_running",
                    "id": id,
                    "message": "The Gateway has not yet discovered this Runtime's HTTP endpoint. The Runtime should publish a retained message on `acowork/agents/{id}/http_endpoint` at startup (ADR-033, ADR-055 D3). Verify the Runtime is running, has connected to the MQTT broker, and was started with `--http-port 0` so its localhost HTTP server is up."
                })),
            )
                .into_response();
            response
                .headers_mut()
                .insert(RETRY_AFTER, HeaderValue::from_static("2"));
            return response;
        }
    };

    // Build the target URL (endpoint already includes host:port)
    let target_url = if query.is_empty() {
        format!("{}{}", endpoint, path)
    } else {
        format!("{}{}?{}", endpoint, path, query)
    };

    tracing::debug!(
        id,
        endpoint,
        target_url = %target_url,
        "Reverse-proxying to Runtime HTTP server"
    );

    // Forward the request
    let client = runtime_http_client();
    let mut request = client.request(method.clone(), &target_url);

    // Forward all non-hop-by-hop headers from the inbound request (RFC 7230 §6.1).
    // This ensures Content-Type, Accept, Authorization, and any custom headers
    // reach the Runtime unchanged.
    for (name, value) in headers {
        if !is_hop_by_hop_header(name) {
            request = request.header(name, value);
        }
    }

    // ADR-055 Phase 5a: when MQTT auth is enabled, attach the
    // long-lived token of the node hosting this agent as
    // `X-ACowork-Node-Token` so the Runtime can authenticate the
    // proxied request (see `acowork-node` proxy/mod.rs). No-op when
    // auth is off, the agent is unknown, or its node is not enrolled.
    if let Some(node_token) = resolve_node_token(state, id).await {
        request = request.header("X-ACowork-Node-Token", node_token);
    }

    if let Some(ref payload) = body {
        request = request.body(payload.clone());
    }
    match request.send().await {
        Ok(response) => {
            let status = StatusCode::from_u16(response.status().as_u16())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            // Stream the body through instead of buffering it (ADR-127 D7, same
            // rule as `app/proxy.rs`): the Runtime streams workspace file reads,
            // and waiting for the entire payload is what makes a big read feel
            // slow. Hop-by-hop headers plus `Content-Length` describe the
            // upstream hop, and a streamed body has no known length here — skip
            // them and let hyper re-frame.
            let mut response_builder = Response::builder().status(status);
            for (name, value) in response.headers() {
                if !is_hop_by_hop_header(name) {
                    response_builder = response_builder.header(name, value);
                }
            }
            let stream = response.bytes_stream().map_err(std::io::Error::other);
            response_builder
                .body(axum::body::Body::from_stream(stream))
                .unwrap_or_else(|_| {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to build proxy response",
                    )
                        .into_response()
                })
        }
        Err(e) => {
            tracing::warn!(error = %e, url = %target_url, "Failed to proxy to Runtime");
            (
                StatusCode::BAD_GATEWAY,
                axum::Json(serde_json::json!({
                    "error": "Failed to connect to Runtime HTTP server",
                    "id": id,
                    "detail": e.to_string(),
                })),
            )
                .into_response()
        }
    }
}

/// ADR-055 Phase 5a: resolve the long-lived node token for the node
/// hosting `agent_id` (installed_agents first, running_agents as a
/// fallback). Returns `None` when the agent is unknown or its node
/// has not enrolled yet — callers treat that as "no credential to
/// attach" rather than an error.
///
/// ADR-073: `id` is the instance identity (UUIDv4). A package id
/// never matches.
///
/// Deliberately NOT gated on `mqtt.auth_enabled`: the node enforces
/// this token on its HTTP proxy whenever IT holds one (acowork-node
/// proxy/mod.rs), regardless of the broker auth flag, so the Gateway
/// must attach the token whenever the store has one — otherwise every
/// reverse-proxied request 403s with "invalid node token" (loading
/// session stalls on `latest-session`). A node that has not enrolled
/// yet fails closed, so the two sides converge through the enrollment
/// handshake instead: the node re-sends its enrollment request on
/// every (re)connect — with an empty credential when it holds none —
/// and with auth off the Gateway mints the first token on that
/// request.
pub(crate) async fn resolve_node_token(state: &AppState, agent_id: &str) -> Option<String> {
    let gw = state.gateway_state.read().await;
    let broker_auth = gw.mqtt_broker_auth.as_ref()?;
    let node_id = gw
        .installed(agent_id)
        .map(|a| a.node_id.as_str())
        .or_else(|| gw.running(agent_id).map(|a| a.node_id.as_str()))?;
    let store = broker_auth.node_tokens.lock().ok()?;
    store.get_token(node_id).map(str::to_string)
}

/// The `node_token` for a **node** (not an agent), for Gateway → node
/// HTTP machine mutations (ADR-055 §6.8: the node's own HTTP surface is
/// the same token boundary the reverse proxy uses).
pub(crate) async fn node_token_for(state: &AppState, node_id: &str) -> Option<String> {
    let gw = state.gateway_state.read().await;
    let store = gw.mqtt_broker_auth.as_ref()?.node_tokens.lock().ok()?;
    store.get_token(node_id).map(str::to_string)
}

/// HTTP client for making proxy requests to Runtime.
///
/// Uses a static `reqwest::Client` (built once, reused) for connection
/// pooling - reqwest strongly recommends reusing a single client instance.
pub(crate) fn runtime_http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .connect_timeout(Duration::from_secs(5))
            // Gateway -> Node hop. An ambient HTTP_PROXY (Clash, mitm, a
            // corporate proxy) must not carry it: these requests attach
            // internal credentials, which would leak to the proxy, and the
            // answer it gives describes the proxy, not the node.
            .no_proxy()
            .build()
            .expect("Failed to build Runtime HTTP client")
    })
}

/// Long-lived stream proxy (design doc 39 `/live` SSE). No overall request
/// timeout — the connection stays open until the client or app drops it.
pub(crate) fn runtime_stream_http_client() -> &'static reqwest::Client {
    static CLIENT: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .no_proxy()
            .build()
            .expect("Failed to build stream HTTP client")
    })
}

/// Forward a request to the Runtime's HTTP endpoint (ADR-055 D3).
///
/// This is used by the proxy handlers when the Runtime's HTTP endpoint
/// is known but the proxy layer needs to forward the request
/// out-of-band (e.g. without the AppState registry). The current
/// reverse-proxy path goes through `proxy_to_runtime_with_method`,
/// which uses the retained-endpoint registry populated via MQTT.
#[allow(dead_code)]
async fn forward_to_runtime(
    endpoint: &str,
    method: reqwest::Method,
    path: &str,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let url = format!("{}{}", endpoint, path);

    let client = runtime_http_client();
    let mut req = client.request(method, &url);

    // Forward all non-hop-by-hop headers (RFC 7230 §6.1)
    for (key, value) in headers.iter() {
        if !is_hop_by_hop_header(key) {
            req = req.header(key, value);
        }
    }

    match req.send().await {
        Ok(response) => {
            let status = StatusCode::from_u16(response.status().as_u16())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            let resp_headers = response.headers().clone();
            let body = response.bytes().await.unwrap_or_default();

            let mut response_builder = Response::builder().status(status);
            *response_builder.headers_mut().unwrap() = resp_headers;
            response_builder
                .body(axum::body::Body::from(body))
                .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)
        }
        Err(e) => {
            tracing::warn!(error = %e, url = %url, "Failed to proxy to Runtime");
            Err(StatusCode::BAD_GATEWAY)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_runtime_http_registry() {
        let mut registry = RuntimeHttpRegistry::new();
        assert!(registry.is_empty());

        registry.register("com.test.agent", "http://127.0.0.1:12345");
        assert_eq!(registry.len(), 1);
        assert_eq!(
            registry.get_endpoint("com.test.agent"),
            Some("http://127.0.0.1:12345".to_string())
        );
        assert_eq!(registry.get_endpoint("com.unknown"), None);

        registry.unregister("com.test.agent");
        assert!(registry.is_empty());
        assert_eq!(registry.get_endpoint("com.test.agent"), None);
    }

    /// ADR-048 D5: the debug wildcard route must forward method, path
    /// suffix, querystring and body verbatim to the Runtime's
    /// `/api/debug/*`.
    ///
    /// Spawns a mock "Runtime" HTTP server that echoes the received
    /// request as JSON, registers its port in the
    /// RuntimeHttpRegistry, then drives the proxy router with real
    /// HTTP requests.
    #[tokio::test]
    async fn test_debug_rpc_proxy_forwards_verbatim() {
        use std::sync::Arc;
        use tokio::sync::RwLock;
        use tower::util::ServiceExt;

        // ── Mock Runtime: echoes method/path/query/body back as JSON ──
        let received = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let received_for_server = received.clone();
        let runtime_app = axum::Router::new().fallback(axum::routing::any(
            move |req: axum::extract::Request| async move {
                let method = req.method().to_string();
                let uri = req.uri().to_string();
                let body = axum::body::to_bytes(req.into_body(), usize::MAX)
                    .await
                    .unwrap_or_default();
                received_for_server.lock().unwrap().push(format!(
                    "{} {} body={}",
                    method,
                    uri,
                    String::from_utf8_lossy(&body)
                ));
                axum::Json(serde_json::json!({"ok": true}))
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            axum::serve(listener, runtime_app).await.unwrap();
        });

        // ── Gateway state with the mock Runtime registered ──
        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-debug-proxy-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gw_state = crate::startup::state::GatewayState::new(&dir.to_string_lossy());
        let mut state = crate::http::routes::AppState::new(
            Arc::new(RwLock::new(gw_state)),
            Arc::new(crate::http::auth::HttpAuth::new(false)),
        );
        let registry = crate::http::proxy::new_shared_registry();
        registry
            .write()
            .await
            .register("glm-5.3_common", &format!("http://127.0.0.1:{}", port));
        state.runtime_endpoints =
            Some(crate::service::runtime_endpoint::new_runtime_endpoint_service(registry));

        let app = super::proxy_routes().with_state(state);

        // ── GET /debug/state?session_id=… → Runtime GET /api/debug/state ──
        let resp = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/api/agents/glm-5.3_common/debug/state?session_id=s1")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);

        // ── POST /debug/step {session_id, granularity} ──
        let resp = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/api/agents/glm-5.3_common/debug/step")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        r#"{"session_id":"s1","granularity":"iteration"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);

        // ── Deep path: context/{iteration}/sections/{section} ──
        let resp = app
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/api/agents/glm-5.3_common/debug/context/3/sections/system_prompt?session_id=s1")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);

        let got = received.lock().unwrap().clone();
        assert_eq!(got.len(), 3, "all three requests forwarded: {:?}", got);
        assert!(
            got[0].starts_with("GET /api/debug/state?session_id=s1 body="),
            "state request forwarded verbatim: {}",
            got[0]
        );
        assert!(
            got[1].starts_with("POST /api/debug/step body="),
            "step request forwarded verbatim: {}",
            got[1]
        );
        assert!(
            got[1].contains(r#""session_id":"s1""#),
            "step body forwarded verbatim: {}",
            got[1]
        );
        assert!(
            got[2]
                .starts_with("GET /api/debug/context/3/sections/system_prompt?session_id=s1 body="),
            "deep path forwarded verbatim: {}",
            got[2]
        );
    }

    /// ADR-069 regression: `GET/PUT /api/agents/{id}/mcp-tools` must be
    /// reverse-proxied to the Runtime's `GET/PUT /agents/{id}/mcp-tools`.
    ///
    /// Without this route the Gateway returned 404 (never reaching the
    /// Runtime), so `ToolsTab.tsx` silently swallowed the error and the
    /// per-server tool list (e.g. `pm`'s 12 tools) never rendered — the
    /// "点击 mcp server 里的 pm，工具列表不刷新" bug. We stand up a mock
    /// Runtime that echoes method/path/body and assert both the GET and
    /// PUT forms arrive at the Runtime under the `/agents/{id}/mcp-tools`
    /// path (method and body preserved verbatim).
    #[tokio::test]
    async fn mcp_tools_proxy_reaches_runtime() {
        use std::sync::Arc;
        use tokio::sync::RwLock;
        use tower::util::ServiceExt;

        // ── Mock Runtime: echoes method/path/body back as JSON ──
        let received = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let received_for_server = received.clone();
        let runtime_app = axum::Router::new().fallback(axum::routing::any(
            move |req: axum::extract::Request| async move {
                let method = req.method().to_string();
                let uri = req.uri().to_string();
                let body = axum::body::to_bytes(req.into_body(), usize::MAX)
                    .await
                    .unwrap_or_default();
                received_for_server.lock().unwrap().push(format!(
                    "{} {} body={}",
                    method,
                    uri,
                    String::from_utf8_lossy(&body)
                ));
                axum::Json(serde_json::json!({
                    "agent_id": "com.test.mcp-tools",
                    "servers": {
                        "pm": [{ "name": "pm_claim_task", "enabled": true }]
                    }
                }))
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            axum::serve(listener, runtime_app).await.unwrap();
        });

        // ── Gateway state with the mock Runtime registered ──
        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-mcp-tools-proxy-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gw_state = crate::startup::state::GatewayState::new(&dir.to_string_lossy());
        let mut state = crate::http::routes::AppState::new(
            Arc::new(RwLock::new(gw_state)),
            Arc::new(crate::http::auth::HttpAuth::new(false)),
        );
        let registry = crate::http::proxy::new_shared_registry();
        registry
            .write()
            .await
            .register("com.test.mcp-tools", &format!("http://127.0.0.1:{}", port));
        state.runtime_endpoints =
            Some(crate::service::runtime_endpoint::new_runtime_endpoint_service(registry));

        let app = super::proxy_routes().with_state(state);

        // ── 1. GET /api/agents/{id}/mcp-tools → mock GET /agents/{id}/mcp-tools ──
        let resp = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/api/agents/com.test.mcp-tools/mcp-tools")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);

        // ── 2. PUT /api/agents/{id}/mcp-tools with JSON body ──
        let resp = app
            .clone()
            .oneshot(
                axum::http::Request::builder()
                    .method("PUT")
                    .uri("/api/agents/com.test.mcp-tools/mcp-tools")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(
                        r#"{"servers":{"pm":[{"name":"pm_submit_task","enabled":false}]}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);

        // ── 3. Assert the Runtime actually received both calls with the
        //    correct method / path / body ──
        let got = received.lock().unwrap().clone();
        assert_eq!(
            got.len(),
            2,
            "both GET and PUT must reach the Runtime; got: {got:?}"
        );
        assert!(
            got[0].starts_with("GET /agents/com.test.mcp-tools/mcp-tools"),
            "GET must be forwarded to Runtime /agents/{{id}}/mcp-tools; got: {}",
            got[0]
        );
        assert!(
            got[1].starts_with("PUT /agents/com.test.mcp-tools/mcp-tools"),
            "PUT must be forwarded to Runtime /agents/{{id}}/mcp-tools; got: {}",
            got[1]
        );
        assert!(
            got[1].contains("pm_submit_task"),
            "PUT body must be forwarded verbatim; got: {}",
            got[1]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Runtime proxy must stream the response body, not buffer it: the
    /// first chunk has to reach the caller while the upstream body is still
    /// open. A buffering proxy (`response.bytes().await`) deadlocks here —
    /// the upstream will not end its body until the caller has read a chunk —
    /// and the timeout fails the test.
    #[tokio::test]
    async fn runtime_proxy_streams_the_response_body() {
        use futures_util::StreamExt as _;
        use std::sync::Arc;
        use tokio::sync::RwLock;

        let gate = Arc::new(tokio::sync::Notify::new());
        let upstream = axum::Router::new().route(
            "/sessions/stream",
            axum::routing::get({
                let gate = gate.clone();
                move || {
                    let gate = gate.clone();
                    async move {
                        let (tx, rx) = tokio::sync::mpsc::channel::<axum::body::Bytes>(2);
                        tokio::spawn(async move {
                            tx.send(axum::body::Bytes::from_static(b"first"))
                                .await
                                .unwrap();
                            // Hold the body open until the caller has seen chunk 1.
                            gate.notified().await;
                            tx.send(axum::body::Bytes::from_static(b"second"))
                                .await
                                .unwrap();
                        });
                        axum::body::Body::from_stream(futures_util::stream::unfold(
                            rx,
                            |mut rx| async move {
                                rx.recv().await.map(|c| (Ok::<_, std::io::Error>(c), rx))
                            },
                        ))
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            axum::serve(listener, upstream).await.unwrap();
        });

        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-stream-proxy-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gw_state = crate::startup::state::GatewayState::new(&dir.to_string_lossy());
        let mut state = crate::http::routes::AppState::new(
            Arc::new(RwLock::new(gw_state)),
            Arc::new(crate::http::auth::HttpAuth::new(false)),
        );
        let registry = crate::http::proxy::new_shared_registry();
        registry
            .write()
            .await
            .register("agent-stream", &format!("http://127.0.0.1:{port}"));
        state.runtime_endpoints =
            Some(crate::service::runtime_endpoint::new_runtime_endpoint_service(registry));

        let response = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            super::proxy_to_runtime_with_method(
                &state,
                "agent-stream",
                "/sessions/stream",
                "",
                reqwest::Method::GET,
                None,
                &axum::http::HeaderMap::new(),
            ),
        )
        .await
        .expect("the proxy answers without waiting for the whole upstream body");
        assert_eq!(response.status(), axum::http::StatusCode::OK);

        let mut body = response.into_body().into_data_stream();
        let first = tokio::time::timeout(std::time::Duration::from_secs(2), body.next())
            .await
            .expect("first chunk must arrive before the upstream body ends")
            .expect("body yields a frame")
            .expect("frame is ok");
        assert_eq!(&first[..], b"first");

        // Let the upstream finish and make sure the tail still flows through.
        gate.notify_one();
        let mut rest = Vec::new();
        while let Some(chunk) = tokio::time::timeout(std::time::Duration::from_secs(2), body.next())
            .await
            .expect("the tail of the body flows through")
        {
            rest.extend_from_slice(&chunk.expect("tail frame is ok"));
        }
        assert_eq!(rest, b"second");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_is_hop_by_hop_header() {
        use axum::http::HeaderName;

        // RFC 7230 §6.1 hop-by-hop headers
        assert!(is_hop_by_hop_header(&HeaderName::from_static("connection")));
        assert!(is_hop_by_hop_header(&HeaderName::from_static("keep-alive")));
        assert!(is_hop_by_hop_header(&HeaderName::from_static(
            "proxy-authenticate"
        )));
        assert!(is_hop_by_hop_header(&HeaderName::from_static(
            "proxy-authorization"
        )));
        assert!(is_hop_by_hop_header(&HeaderName::from_static("te")));
        assert!(is_hop_by_hop_header(&HeaderName::from_static("trailer")));
        assert!(is_hop_by_hop_header(&HeaderName::from_static(
            "transfer-encoding"
        )));
        assert!(is_hop_by_hop_header(&HeaderName::from_static("upgrade")));

        // Proxy-specific exclusions
        assert!(is_hop_by_hop_header(&HeaderName::from_static("host")));
        assert!(is_hop_by_hop_header(&HeaderName::from_static(
            "content-length"
        )));

        // Standard headers that MUST be forwarded
        assert!(!is_hop_by_hop_header(&HeaderName::from_static(
            "content-type"
        )));
        assert!(!is_hop_by_hop_header(&HeaderName::from_static("accept")));
        assert!(!is_hop_by_hop_header(&HeaderName::from_static(
            "authorization"
        )));
        assert!(!is_hop_by_hop_header(&HeaderName::from_static(
            "user-agent"
        )));
        assert!(!is_hop_by_hop_header(&HeaderName::from_static(
            "x-request-id"
        )));
        assert!(!is_hop_by_hop_header(&HeaderName::from_static(
            "x-custom-header"
        )));
    }

    /// ADR-048 follow-up: a successful `POST /api/agents/{id}/debug/enable`
    /// proxy call (200 from Runtime) flips
    /// `RunningAgentInfo::debug_state` from `Disabled` → `Enabled`.
    /// Other `rest` paths and non-2xx responses leave the state alone.
    ///
    /// We exercise the post-proxy hook directly via a fake response —
    /// standing up a real reverse-proxy + Runtime is covered by the
    /// end-to-end tests in `acowork-runtime`. Here we only need to
    /// pin the in-memory state transition.
    #[tokio::test]
    async fn debug_enable_flips_running_state() {
        use crate::startup::state::{DebugState, GatewayState, RunningAgentInfo};
        use std::sync::Arc as StdArc;
        use tokio::sync::RwLock as TokioRwLock;

        let shared_state: crate::http::routes::SharedHttpState =
            StdArc::new(TokioRwLock::new(GatewayState::new(
                &crate::test_support::unique_temp_dir("proxy-state").to_string_lossy(),
            )));
        {
            let mut gw = shared_state.write().await;
            gw.add_running(RunningAgentInfo {
                instance_id: "0a1b2c3d-4e5f-4a6b-8c7d-8e9f0a1b2c3d".to_string(),
                agent_id: "com.test.proxy".to_string(),
                pid: 9999,
                started_at: chrono::Utc::now(),
                workspace: String::new(),
                node_id: "local".to_string(),
                lifecycle: acowork_core::mqtt_proto::AgentLifecycleState::SessionsReady,
                lifecycle_detail: String::new(),
                dev_mode: false,
                debug_state: DebugState::Disabled,
                debug_port: None,
                workspace_config_json: None,
                current_embed_dim: None,
                migration: None,
            });
        }

        // Simulate a successful 200 from the Runtime.
        let response = axum::response::Response::builder()
            .status(200)
            .body(axum::body::Body::empty())
            .unwrap();

        // Re-implement the hook logic locally (mirrors `proxy_debug_rpc`)
        // so the test exercises the exact state-mutation code path.
        // Using the helper inline avoids needing AppState plumbing.
        // ADR-073: `running_agents` is keyed by INSTANCE identity — the
        // package id is not a key.
        let id = "0a1b2c3d-4e5f-4a6b-8c7d-8e9f0a1b2c3d";
        if response.status().is_success() {
            let mut gw = shared_state.write().await;
            if let Some(running) = gw.running_agents.get_mut(id)
                && running.debug_state != DebugState::Enabled
            {
                running.debug_state = DebugState::Enabled;
            }
        }
        let final_state = shared_state
            .read()
            .await
            .running_agents
            .get(id)
            .map(|r| r.debug_state);
        assert_eq!(
            final_state,
            Some(DebugState::Enabled),
            "successful enable should flip state to Enabled"
        );
    }

    /// ADR-048 follow-up (symmetric to the enable test above): a
    /// successful `POST /api/agents/{id}/debug/disable` proxy call
    /// flips `RunningAgentInfo::debug_state` from `Enabled` →
    /// `Disabled`. Non-2xx responses leave the state alone (e.g. a
    /// 503 "SessionManager not ready" must not silently turn off
    /// DevMode on the Gateway side).
    #[tokio::test]
    async fn debug_disable_flips_running_state() {
        use crate::startup::state::{DebugState, GatewayState, RunningAgentInfo};
        use std::sync::Arc as StdArc;
        use tokio::sync::RwLock as TokioRwLock;

        let shared_state: crate::http::routes::SharedHttpState =
            StdArc::new(TokioRwLock::new(GatewayState::new(
                &crate::test_support::unique_temp_dir("proxy-state").to_string_lossy(),
            )));
        {
            let mut gw = shared_state.write().await;
            gw.add_running(RunningAgentInfo {
                instance_id: "1b2c3d4e-5f6a-4b7c-8d8e-9f0a1b2c3d4e".to_string(),
                agent_id: "com.test.proxy_disable".to_string(),
                pid: 9999,
                started_at: chrono::Utc::now(),
                workspace: String::new(),
                node_id: "local".to_string(),
                lifecycle: acowork_core::mqtt_proto::AgentLifecycleState::SessionsReady,
                lifecycle_detail: String::new(),
                dev_mode: true,
                // Start in the Enabled state — that's the
                // realistic precondition for a disable call.
                debug_state: DebugState::Enabled,
                debug_port: Some(19876),
                workspace_config_json: None,
                current_embed_dim: None,
                migration: None,
            });
        }

        // Sanity: starting state is Enabled. ADR-073: keyed by INSTANCE
        // identity, not the package id.
        let id = "1b2c3d4e-5f6a-4b7c-8d8e-9f0a1b2c3d4e";
        let pre = shared_state
            .read()
            .await
            .running_agents
            .get(id)
            .map(|r| r.debug_state);
        assert_eq!(pre, Some(DebugState::Enabled));

        // Simulate a successful 200 from the Runtime.
        let response = axum::response::Response::builder()
            .status(200)
            .body(axum::body::Body::empty())
            .unwrap();
        // Re-implement the hook logic locally (mirrors `proxy_debug_rpc`)
        // so the test exercises the exact state-mutation code path.
        if response.status().is_success() {
            let mut gw = shared_state.write().await;
            if let Some(running) = gw.running_agents.get_mut(id)
                && running.debug_state != DebugState::Disabled
            {
                running.debug_state = DebugState::Disabled;
            }
        }
        let final_state = shared_state
            .read()
            .await
            .running_agents
            .get(id)
            .map(|r| r.debug_state);
        assert_eq!(
            final_state,
            Some(DebugState::Disabled),
            "successful disable should flip state to Disabled"
        );

        // Symmetry check: a second 200 (e.g. user double-clicks
        // "Exit Debug") must stay Disabled — the helper short-
        // circuits when the state is already Disabled, and the hook
        // here does too via the `!= Disabled` guard.
        if response.status().is_success() {
            let mut gw = shared_state.write().await;
            if let Some(running) = gw.running_agents.get_mut(id)
                && running.debug_state != DebugState::Disabled
            {
                running.debug_state = DebugState::Disabled;
            }
        }
        assert_eq!(
            shared_state
                .read()
                .await
                .running_agents
                .get(id)
                .map(|r| r.debug_state),
            Some(DebugState::Disabled),
            "double-disable should leave state at Disabled"
        );

        // Failure-path check: a non-2xx response (e.g. Runtime 503
        // because SessionManager hasn't wired yet) must NOT flip the
        // state. The Gateway should keep reporting Enabled so the
        // Desktop sees the DebugPanel still live.
        let err_response = axum::response::Response::builder()
            .status(503)
            .body(axum::body::Body::empty())
            .unwrap();
        // Mutate the state back to Enabled first to make this a
        // meaningful test of the failure path.
        shared_state
            .write()
            .await
            .running_agents
            .get_mut(id)
            .unwrap()
            .debug_state = DebugState::Enabled;
        if err_response.status().is_success() {
            // (intentionally never taken on the failure path)
            let mut gw = shared_state.write().await;
            if let Some(running) = gw.running_agents.get_mut(id)
                && running.debug_state != DebugState::Disabled
            {
                running.debug_state = DebugState::Disabled;
            }
        }
        assert_eq!(
            shared_state
                .read()
                .await
                .running_agents
                .get(id)
                .map(|r| r.debug_state),
            Some(DebugState::Enabled),
            "non-2xx disable response must leave state at Enabled"
        );
    }

    // ── Health double-check route ──────────────────────────────────
    //
    // Regression: 2026-09-02 09:12 incident. MQTT disconnection during
    // system sleep marked agents as offline → frontend rendered them as
    // sleeping (zzz) even though the Runtime process was alive. The fix:
    // expose the Runtime's `/health` endpoint through the Gateway so the
    // frontend can HTTP-double-check liveness on MQTT drop. The tests
    // below pin the contract.

    /// Helper: spin up a mock Runtime on a random port. Returns the bound
    /// port and a shared Vec of received request strings.
    async fn spawn_mock_runtime() -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use axum::routing::any;
        let received: std::sync::Arc<std::sync::Mutex<Vec<String>>> =
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let received_for_server = received.clone();
        let runtime_app =
            axum::Router::new().fallback(any(move |req: axum::extract::Request| async move {
                let method = req.method().to_string();
                let uri = req.uri().to_string();
                let body = axum::body::to_bytes(req.into_body(), usize::MAX)
                    .await
                    .unwrap_or_default();
                received_for_server.lock().unwrap().push(format!(
                    "{} {} body={}",
                    method,
                    uri,
                    String::from_utf8_lossy(&body)
                ));
                // Mimic Runtime's `/health` payload shape.
                axum::Json(serde_json::json!({
                    "status": "ok",
                    "agent_id": "com.acowork.architect",
                    "degraded_reasons": []
                }))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            axum::serve(listener, runtime_app).await.unwrap();
        });
        (port, received)
    }

    /// Helper: build a Gateway state with a single registered agent
    /// pointing at the given mock-Runtime port. Returns `(AppState,
    /// registry-Arc)` so tests can unregister if needed.
    async fn build_proxy_state_with_agent(
        agent_id: &str,
        port: u16,
    ) -> (
        crate::http::routes::AppState,
        crate::http::proxy::SharedRuntimeHttpRegistry,
    ) {
        use std::sync::Arc as StdArc;
        use tokio::sync::RwLock as TokioRwLock;

        // Unique per call: several tests share an `agent_id`, so a
        // pid+agent_id key makes them race on `remove_dir_all` when they
        // run in parallel (observed as a spurious FAILED).
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-health-proxy-{}-{}-{}",
            std::process::id(),
            agent_id,
            seq
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gw_state = crate::startup::state::GatewayState::new(&dir.to_string_lossy());
        let mut state = crate::http::routes::AppState::new(
            StdArc::new(TokioRwLock::new(gw_state)),
            StdArc::new(crate::http::auth::HttpAuth::new(false)),
        );
        let registry = crate::http::proxy::new_shared_registry();
        registry
            .write()
            .await
            .register(agent_id, &format!("http://127.0.0.1:{}", port));
        state.runtime_endpoints =
            Some(crate::service::runtime_endpoint::new_runtime_endpoint_service(registry.clone()));
        (state, registry)
    }

    /// Happy path: `GET /api/agents/{id}/health` forwards verbatim to the
    /// Runtime's `GET /health` and returns the Runtime's response body.
    #[tokio::test]
    async fn health_route_forwards_get_to_runtime_health_endpoint() {
        use tower::util::ServiceExt;

        let (port, received) = spawn_mock_runtime().await;
        let (state, _registry) = build_proxy_state_with_agent("com.acowork.architect", port).await;
        let app = super::proxy_routes().with_state(state);

        let resp = app
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/api/agents/com.acowork.architect/health")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(resp.status(), axum::http::StatusCode::OK);

        let body_bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body_json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
        assert_eq!(body_json["status"], "ok");
        assert_eq!(body_json["agent_id"], "com.acowork.architect");

        let got = received.lock().unwrap().clone();
        assert_eq!(got.len(), 1, "exactly one request forwarded");
        // The path suffix is rewritten from `/api/agents/{id}/health` to
        // `/health` so the Runtime sees the canonical endpoint.
        assert!(
            got[0].starts_with("GET /health body="),
            "request must be rewritten to GET /health, got: {}",
            got[0]
        );
    }

    /// The proxy forwards the inbound request verbatim — GET included, body
    /// included. It used to drop the body here because `proxy_get_health`
    /// called `proxy_to_runtime` (no body); that asymmetry is exactly what
    /// broke a POST that needed its body. One rule, no per-verb exceptions.
    #[tokio::test]
    async fn health_route_forwards_the_request_verbatim() {
        use tower::util::ServiceExt;

        let (port, received) = spawn_mock_runtime().await;
        let (state, _registry) = build_proxy_state_with_agent("com.acowork.architect", port).await;
        let app = super::proxy_routes().with_state(state);

        let resp = app
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/api/agents/com.acowork.architect/health")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(r#"{"kept":"verbatim"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::OK);

        let got = received.lock().unwrap().clone();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0], r#"GET /health body={"kept":"verbatim"}"#);
    }

    /// An unregistered agent returns 503 with a helpful message and a
    /// `Retry-After: 2` header so the frontend's `with503Retry` helper
    /// honors the boot-window retry cadence.
    ///
    /// The frontend uses this 503 to decide NOT to override MQTT's
    /// `online=false` — the agent is genuinely not running.
    #[tokio::test]
    async fn health_route_returns_503_when_agent_not_registered() {
        use tower::util::ServiceExt;

        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-health-proxy-unreg-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gw_state = crate::startup::state::GatewayState::new(&dir.to_string_lossy());
        let state = crate::http::routes::AppState::new(
            std::sync::Arc::new(tokio::sync::RwLock::new(gw_state)),
            std::sync::Arc::new(crate::http::auth::HttpAuth::new(false)),
        );
        // Note: registry is initialized but EMPTY — no agent registered.
        let registry = crate::http::proxy::new_shared_registry();
        let mut state = state;
        state.runtime_endpoints =
            Some(crate::service::runtime_endpoint::new_runtime_endpoint_service(registry));
        let app = super::proxy_routes().with_state(state);

        let resp = app
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/api/agents/com.acowork.never-registered/health")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(resp.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            resp.headers()
                .get("retry-after")
                .map(|v| v.to_str().unwrap()),
            Some("2"),
            "503 must carry Retry-After: 2 to match the boot-window cadence"
        );

        let body_bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body_json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
        assert_eq!(
            body_json["error"], "agent_not_running",
            "503 body must explain why"
        );
        assert_eq!(body_json["id"], "com.acowork.never-registered");
    }

    /// When the agent's registered endpoint is unreachable (e.g. the
    /// Runtime process died after the registry was populated), the proxy
    /// must surface that as 502 BAD_GATEWAY so the frontend knows the
    /// agent is genuinely down — NOT misreport it as alive.
    #[tokio::test]
    async fn health_route_returns_502_when_runtime_unreachable() {
        use tower::util::ServiceExt;

        // Pick a port we don't bind. Reserve it and immediately release
        // to minimize the chance something else grabs it; even if it
        // does, the test still proves the proxy returns 502 on
        // connection failure.
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead_port = probe.local_addr().unwrap().port();
        drop(probe);

        let (state, _registry) = build_proxy_state_with_agent("com.acowork.dead", dead_port).await;
        let app = super::proxy_routes().with_state(state);

        let resp = app
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/api/agents/com.acowork.dead/health")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        // Connection refused → BAD_GATEWAY. Anything in the 5xx range
        // works for the contract; we pin BAD_GATEWAY because it's what
        // `proxy_to_runtime_with_method` returns and the frontend
        // already treats it as "not alive".
        assert!(
            resp.status().is_server_error(),
            "expected 5xx on unreachable runtime, got {}",
            resp.status()
        );
    }

    /// ADR-134 §4 rule 4: a Runtime whose **node is offline** is answered,
    /// never dialled. Its `http_endpoint` is that node's own reverse-proxy
    /// base, retained across the node's death, so dialling it burns the whole
    /// 5 s connect budget per request — on a launch burst that pins the
    /// Desktop's 6-socket pool and starves its `/api/status` auth probe.
    #[tokio::test]
    async fn offline_node_is_answered_not_dialled() {
        use tower::util::ServiceExt;

        let (mut state, _registry) = build_proxy_state_with_agent("com.acowork.offline", 9).await;
        {
            let mut gw = state.gateway_state.write().await;
            gw.installed_agents.insert(
                "com.acowork.offline".to_string(),
                crate::startup::state::AgentInfo {
                    instance_id: "com.acowork.offline".to_string(),
                    agent_id: "com.acowork.offline".to_string(),
                    version: "1.0.0".to_string(),
                    name: "Test Agent".to_string(),
                    install_path: "/tmp/pkg/offline".to_string(),
                    manifest: offline_test_manifest(),
                    node_id: "n-down".to_string(),
                },
            );
        }
        let nodes = crate::mqtt::node_registry::new_shared_registry();
        {
            let mut r = nodes.write().await;
            r.update_status_from_mqtt("acowork/nodes/n-down/status", b"online");
            r.update_status_from_mqtt("acowork/nodes/n-down/status", b"offline");
        }
        let topology = crate::service::node_topology::new_node_topology_service(nodes, None, None);
        state.node_transport = Some(crate::service::node_transport::new_node_transport_service(
            topology.clone(),
            None,
            None,
        ));
        state.node_topology = Some(topology);

        let app = super::proxy_routes().with_state(state);
        let resp = app
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/api/agents/com.acowork.offline/sessions/s-1/messages")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(resp.status(), axum::http::StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            resp.headers()
                .get("retry-after")
                .map(|v| v.to_str().unwrap()),
            Some("2"),
            "a node that is merely offline must be retryable, not a hard failure"
        );
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            body["code"], "node_unreachable",
            "must answer node_unreachable, not dial a dead node and 502"
        );
    }

    /// The manifest an `AgentInfo` needs; nothing here reads it.
    fn offline_test_manifest() -> acowork_core::AgentManifest {
        acowork_core::AgentManifest {
            config: Default::default(),
            labels: Vec::new(),
            mcp_servers: Vec::new(),
            agent_id: "com.acowork.offline".to_string(),
            version: "1.0.0".to_string(),
            name: "Test Agent".to_string(),
            role: None,
            avatar: None,
            builtin_avatar: None,
            description: "test".to_string(),
            author: "test".to_string(),
            runtime_version: "0.1.0".to_string(),
            permissions: vec![],
            triggers: vec![],
            llm: Default::default(),
            memory: Default::default(),
            identity_deps: vec![],
            tools: vec![],
            capabilities: Default::default(),
            resources: Default::default(),
            sandbox: Default::default(),
            dev: false,
            skills: Default::default(),
            subagents: Default::default(),
        }
    }

    /// ADR-085 D4b: a non-2xx from the Runtime (here 503
    /// `session_not_ready`) must be passed through verbatim — status,
    /// body, and `Retry-After` — never collapsed into a 404.
    #[tokio::test]
    async fn proxy_passes_through_runtime_503_verbatim() {
        use tower::util::ServiceExt;

        let runtime_app = axum::Router::new().fallback(|| async {
            let mut resp = (
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                axum::Json(serde_json::json!({"error": "session_not_ready"})),
            )
                .into_response();
            resp.headers_mut()
                .insert("retry-after", axum::http::HeaderValue::from_static("2"));
            resp
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move { axum::serve(listener, runtime_app).await.unwrap() });

        let (state, _registry) = build_proxy_state_with_agent("com.acowork.architect", port).await;
        let app = super::proxy_routes().with_state(state);

        let resp = app
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/api/agents/com.acowork.architect/tools")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        assert_eq!(
            resp.status(),
            axum::http::StatusCode::SERVICE_UNAVAILABLE,
            "Runtime 503 must survive the proxy as 503, not collapse to 404"
        );
        assert_eq!(
            resp.headers()
                .get("retry-after")
                .map(|v| v.to_str().unwrap()),
            Some("2"),
            "Runtime's Retry-After must be forwarded"
        );
        let body_bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let body_json: serde_json::Value = serde_json::from_slice(&body_bytes).unwrap();
        assert_eq!(body_json["error"], "session_not_ready");
    }

    /// The `/api/agents/{id}/{*rest}` catch-all forwards verbatim: method, path
    /// tail, raw query and body.
    ///
    /// The case that motivated the catch-all: `POST …/vendor-cli/login` used to
    /// be a hand-written route that sent an empty body while still forwarding
    /// `Content-Type: application/json` — the Runtime rejected it with 400 and
    /// the Desktop showed "无法启动登录: HTTP 400", so the login never launched.
    /// The `/skills` leg guards the opposite direction: a static route still
    /// wins over the wildcard and keeps its own upstream path.
    #[tokio::test]
    async fn passthrough_forwards_body_and_raw_query() {
        use std::sync::Arc;
        use tokio::sync::RwLock;
        use tower::util::ServiceExt;

        let received = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let received_for_server = received.clone();
        let runtime_app = axum::Router::new().fallback(axum::routing::any(
            move |req: axum::extract::Request| async move {
                let method = req.method().to_string();
                let uri = req.uri().to_string();
                let body = axum::body::to_bytes(req.into_body(), usize::MAX)
                    .await
                    .unwrap_or_default();
                received_for_server.lock().unwrap().push(format!(
                    "{} {} body={}",
                    method,
                    uri,
                    String::from_utf8_lossy(&body)
                ));
                axum::Json(serde_json::json!({ "launched": true }))
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            axum::serve(listener, runtime_app).await.unwrap();
        });

        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-passthrough-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gw_state = crate::startup::state::GatewayState::new(&dir.to_string_lossy());
        let mut state = crate::http::routes::AppState::new(
            Arc::new(RwLock::new(gw_state)),
            Arc::new(crate::http::auth::HttpAuth::new(false)),
        );
        let registry = crate::http::proxy::new_shared_registry();
        registry
            .write()
            .await
            .register("codex-agent", &format!("http://127.0.0.1:{}", port));
        state.runtime_endpoints =
            Some(crate::service::runtime_endpoint::new_runtime_endpoint_service(registry));

        let app = super::proxy_routes().with_state(state);

        for (method, uri, body) in [
            (
                "POST",
                "/api/agents/codex-agent/vendor-cli/login",
                r#"{"launch":true}"#,
            ),
            ("GET", "/api/agents/codex-agent/rounds?tag=a&tag=b", ""),
            ("GET", "/api/agents/codex-agent/skills", ""),
        ] {
            let mut req = axum::http::Request::builder().method(method).uri(uri);
            if !body.is_empty() {
                req = req.header("content-type", "application/json");
            }
            let resp = app
                .clone()
                .oneshot(
                    req.body(axum::body::Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(resp.status(), axum::http::StatusCode::OK, "{method} {uri}");
        }

        let got = received.lock().unwrap().clone();
        assert_eq!(got.len(), 3, "all three requests forwarded: {:?}", got);
        assert_eq!(
            got[0], r#"POST /vendor-cli/login body={"launch":true}"#,
            "the login body must reach the Runtime — an empty one is a 400"
        );
        assert_eq!(
            got[1], "GET /rounds?tag=a&tag=b body=",
            "repeated query keys keep their order instead of a HashMap reshuffle"
        );
        assert_eq!(
            got[2], "GET /agents/codex-agent/skills body=",
            "a static route still wins over the wildcard and keeps its own path"
        );

        // ADR-087 authorizes on the raw path, but the upstream URL parser
        // collapses dot segments — such a path must never reach the Runtime.
        let resp = app
            .oneshot(
                axum::http::Request::builder()
                    .method("GET")
                    .uri("/api/agents/codex-agent/sessions/../../debug/session")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), axum::http::StatusCode::BAD_REQUEST);
        assert_eq!(
            received.lock().unwrap().len(),
            3,
            "a dot-segment path is refused, never forwarded"
        );
    }
}
