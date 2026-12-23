//! ADR-130: Gateway-side proxy for the device-node interactive shell.
//!
//! `/api/nodes/{node_id}/shell` (WS) → `ws://{node http_endpoint}/shell`
//! `/api/nodes/{node_id}/shell/sessions` (HTTP) → the same node path, so
//! the owner can list and kill the sessions of a machine.
//!
//! ## What this module is, and is not
//!
//! It does exactly four things: decide, attach credentials
//! (`X-ACowork-Node-Token` + `X-ACowork-Subject`), move frames in both
//! directions, and clamp (frame size, connect timeout). It does **not**
//! parse messages, remember sessions, retry, or keep a per-user quota —
//! so a protocol change on the node side needs no Gateway release
//! (ADR-130 D5), and a Gateway restart cannot disturb an open session
//! (ADR-130 D4).
//!
//! The Gateway is stateless here on purpose: the per-node concurrency
//! ceiling belongs to the Node, which owns the PTYs.
//!
//! ## The two credentials, and which one authorizes what
//!
//! | Boundary | Credential | Who checks it |
//! |---|---|---|
//! | Desktop → Gateway | user access token | `auth_middleware` (WS may carry `?access_token=`) |
//! | "may this caller shell into this machine" | node ownership row | [`shell_access`] — the single enforcement point |
//! | Gateway → Node | node token | the node's `proxy::authorize` |
//!
//! `X-ACowork-Subject` is the user id from the local `AuthContext` (never
//! copied from the inbound headers) and is **audit metadata**, not an
//! authorization input: the node has no way to verify it.

use std::time::Duration;

use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{CloseFrame, Message as AxumMessage, WebSocket, WebSocketUpgrade};
use axum::extract::{Extension, Path, RawQuery, State};
use axum::http::{HeaderName, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use axum::{Json, Router};
use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use tokio_tungstenite::tungstenite;

use crate::http::auth_middleware::AuthContext;
use crate::http::lsp_proxy::{
    map_from_tungstenite, map_to_tungstenite, relay_proxy_client, ws_handshake_request,
};
use crate::http::nodes_api::node_owner_rec;
use crate::http::permission;
use crate::http::proxy::node_token_for;
use crate::http::routes::{ApiError, AppState};
use crate::service::node_transport::NodeDataPlane;
use crate::mqtt::node_registry::NodeInfoState;
use crate::startup::ownership::{self, OwnerRecord};

/// The capability a node announces when its shell endpoint is live
/// (ADR-130 D3/D7). Must be the exact string `acowork-node` publishes —
/// [`crate::http::nodes_api`] and this module read it from here.
pub(crate) const SHELL_CAPABILITY: &str = "shell";

/// Per-frame ceiling, both directions (ADR-130 §5.2). The node enforces
/// the same bound; this one exists because a frame that big has already
/// crossed the wire by the time the node could reject it, and a bridge
/// with no bound is an unbounded memory amplifier.
const MAX_FRAME_BYTES: usize = 64 * 1024;

/// Upstream WS handshake ceiling. Without it a black-holed node endpoint
/// leaves the client hanging on a socket the Gateway never answers.
const UPSTREAM_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Ceiling on a buffered session-list/kill round trip. Without it a node that
/// accepts the TCP connection and then says nothing pins this Gateway task —
/// and the Desktop's request — until the client gives up.
const FORWARD_TIMEOUT: Duration = Duration::from_secs(10);

/// Ceiling on the buffered body of those two responses. They carry a JSON
/// array of at most `MAX_SESSIONS_PER_NODE` rows; anything larger is not a
/// node we want to trust with the Gateway's heap.
const FORWARD_BODY_LIMIT: usize = 64 * 1024;

/// Empty `reason` slots in a close frame are legal but uninformative, so
/// every close the Gateway initiates carries one of these tokens.
const CLOSE_INTERNAL: u16 = 1011;
const CLOSE_TOO_LARGE: u16 = 1009;
const CLOSE_POLICY: u16 = 1008;

pub fn shell_routes() -> Router<AppState> {
    Router::new()
        .route("/api/nodes/{id}/shell", get(proxy_shell))
        .route("/api/nodes/{id}/shell/sessions", get(list_sessions))
        .route("/api/nodes/{id}/shell/sessions/{sid}", delete(kill_session))
}

// ── data model: the published verdict ────────────────────────────────

/// ADR-130 D3: the server computes this and the client renders from it.
/// One enum replaces the client's four-part derivation
/// (`can_shell ∧ online ∧ capabilities.contains ∧ !killswitch`), and it
/// makes "why is the icon grey?" answerable without a bug report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellAccess {
    /// owner/admin ∧ online ∧ capability present ∧ kill switch on.
    Granted,
    /// Visible, but not owner/admin — the client renders no icon.
    Denied,
    NodeOffline,
    /// Old node, or started with `--no-shell`.
    NodeUnsupported,
    /// The Gateway kill switch is off (ADR-130 D7).
    GatewayDisabled,
}

/// The **single** decision that both the published field
/// ([`crate::http::nodes_api::list_nodes`]) and the click gate
/// ([`resolve_target`]) go through.
///
/// Why one function and not two predicates: the published value and the
/// click behaviour drifting apart is exactly the failure ADR-087 §7
/// recorded for `can_manage`. Here the drift is structurally impossible —
/// the icon and the route read the same verdict.
///
/// Order matters: the kill switch outranks everything (it is a global
/// fact, not information about the caller), then authorization (a guest
/// learns nothing about the machine beyond what the list already told
/// them), then the machine's own state.
pub(crate) fn shell_access(
    node: &NodeInfoState,
    rec: Option<&OwnerRecord>,
    ctx: Option<&AuthContext>,
    gateway_enabled: bool,
) -> ShellAccess {
    if !gateway_enabled {
        return ShellAccess::GatewayDisabled;
    }
    if !permission::caller_can_shell(ctx, rec) {
        return ShellAccess::Denied;
    }
    if !node.online {
        return ShellAccess::NodeOffline;
    }
    let supported = node
        .info
        .as_ref()
        .is_some_and(|i| i.capabilities.iter().any(|c| c == SHELL_CAPABILITY));
    if !supported {
        return ShellAccess::NodeUnsupported;
    }
    ShellAccess::Granted
}

/// The one kill-switch reader (ADR-130 D7). `[shell].enabled` in
/// `gateway.toml`, overridable by `ACOWORK_SHELL_ENABLED`.
///
/// No config snapshot (minimal server / some tests) ⇒ enabled, matching
/// the field's default: the feature ships on, and an operator turns it
/// off explicitly.
pub(crate) async fn gateway_enabled(state: &AppState) -> bool {
    let gw = state.gateway_state.read().await;
    gw.config.as_ref().map(|c| c.shell.enabled).unwrap_or(true)
}

// ── rejection model ─────────────────────────────────────────────────

/// Every way this route refuses, each with the status and code
/// ADR-130 §3.4 fixes. Rendered as `{error, code}` — the shape the node
/// endpoint probe already documents.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Rejection {
    /// Unknown node, or a private node outside the caller's circle:
    /// indistinguishable by design (no existence leak).
    NotFound,
    /// Kill switch off — deliberately the same 404 as `NotFound`, so the
    /// off state is not a probing surface.
    Disabled,
    /// Visible but not owner/admin.
    Denied,
    Offline,
    Unsupported,
    /// `X-ACowork-Node-Token` missing (node not enrolled).
    NotEnrolled,
}

impl From<Rejection> for Response {
    fn from(r: Rejection) -> Response {
        match r {
            Rejection::NotFound => ApiError::not_found("node not found").into_response(),
            Rejection::Disabled => unavailable(
                StatusCode::NOT_FOUND,
                "shell_disabled",
                "the shell channel is disabled",
            ),
            Rejection::Denied => unavailable(
                StatusCode::FORBIDDEN,
                "shell_owner_only",
                "this machine's shell is restricted to its owner and administrators",
            ),
            Rejection::Offline => unavailable(
                StatusCode::SERVICE_UNAVAILABLE,
                "node_offline",
                "node is offline",
            ),
            Rejection::Unsupported => unavailable(
                StatusCode::CONFLICT,
                "shell_not_supported",
                "this node does not offer a shell",
            ),
            Rejection::NotEnrolled => unavailable(
                StatusCode::SERVICE_UNAVAILABLE,
                "node_not_enrolled",
                "node is not enrolled; cannot authenticate to its shell endpoint",
            ),
        }
    }
}

fn unavailable(status: StatusCode, code: &'static str, message: &'static str) -> Response {
    (
        status,
        Json(serde_json::json!({ "error": message, "code": code })),
    )
        .into_response()
}

// ── target resolution ───────────────────────────────────────────────

/// Everything the three handlers need once the gate has passed.
struct ShellTarget {
    /// Node reverse-proxy base, e.g. `http://192.168.17.113:19900`.
    /// Empty when the node is reached only through the reverse tunnel
    /// (ADR-134) — handlers must open a yamux stream instead of dialling.
    base: String,
    /// Node is currently reachable via the ADR-134 reverse tunnel.
    via_tunnel: bool,
    /// The node's HTTP auth token (fail-closed: absent → error).
    node_token: String,
    /// Audit-only user id from the local `AuthContext`.
    subject: Option<String>,
}

/// Validate caller + node state and resolve the forwarding target. The
/// only place the shell gate is evaluated.
async fn resolve_target(
    state: &AppState,
    node_id: &str,
    auth: Option<&Extension<AuthContext>>,
) -> Result<ShellTarget, Rejection> {
    let enabled = gateway_enabled(state).await;
    let node = match state.node_topology.as_ref() {
        Some(topo) => topo.get(node_id).await,
        None => return Err(Rejection::NotFound),
    };
    let Some(node) = node else {
        return Err(Rejection::NotFound);
    };

    let ctx = auth.map(|e| &e.0);
    // ADR-087: a private node is invisible outside its sharing circle —
    // same predicate as `list_nodes`, checked here because this route
    // bypasses the list. `ctx == None` is Local mode / a machine actor:
    // no visibility layer (module invariant 4).
    if let Some(c) = ctx
        && !ownership::can_view(
            node_owner_rec(state, node_id).as_ref(),
            &c.user_id,
            c.is_admin(),
        )
    {
        return Err(Rejection::NotFound);
    }

    let rec = node_owner_rec(state, node_id);
    match shell_access(&node, rec.as_ref(), ctx, enabled) {
        ShellAccess::Granted => {}
        ShellAccess::GatewayDisabled => {
            tracing::debug!(node_id = %node_id, "shell: refused, gateway kill switch off");
            return Err(Rejection::Disabled);
        }
        ShellAccess::Denied => {
            tracing::warn!(target: "shell", node_id = %node_id, "shell: refused, caller is neither owner nor admin");
            return Err(Rejection::Denied);
        }
        ShellAccess::NodeOffline => return Err(Rejection::Offline),
        ShellAccess::NodeUnsupported => return Err(Rejection::Unsupported),
    }

    // ADR-134 §5.6: the reachability verdict and the dial target come from
    // the transport seam — the same answer the agent proxy and every other
    // node caller gets. The shell upgrades to a WebSocket, so it keeps its
    // own byte pump and its own credential read.
    let (base, via_tunnel) = match state.node_transport() {
        Ok(transport) => match transport.plane(node_id).await {
            NodeDataPlane::Tunnel => (String::new(), true),
            NodeDataPlane::Direct { endpoint } => (endpoint, false),
            NodeDataPlane::Unavailable { reason } => {
                tracing::debug!(
                    target: "shell",
                    node_id = %node_id,
                    reason,
                    "shell: node has no data plane"
                );
                return Err(Rejection::Offline);
            }
        },
        Err(_) => return Err(Rejection::Offline),
    };
    let node_token = node_token_for(state, node_id)
        .await
        .ok_or(Rejection::NotEnrolled)?;

    tracing::info!(
        target: "shell",
        node_id = %node_id,
        user_id = ctx.map(|c| c.user_id.as_str()).unwrap_or("-"),
        via_tunnel,
        "shell session granted"
    );

    Ok(ShellTarget {
        base,
        via_tunnel,
        node_token,
        subject: ctx.map(|c| c.user_id.clone()),
    })
}

// ── handlers ────────────────────────────────────────────────────────

/// `GET /api/nodes/{id}/shell` — the WS channel. A plain GET (no
/// upgrade) is a 404: there is nothing to serve over HTTP here.
pub async fn proxy_shell(
    State(state): State<AppState>,
    Path(node_id): Path<String>,
    RawQuery(query): RawQuery,
    auth: Option<Extension<AuthContext>>,
    ws: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> Response {
    let target = match resolve_target(&state, &node_id, auth.as_ref()).await {
        Ok(t) => t,
        Err(e) => return e.into(),
    };
    let ws = match ws {
        Ok(ws) => ws,
        Err(_) => {
            return ApiError::not_found("this route only serves websocket upgrades")
                .into_response();
        }
    };
    let tunnel_registry = state.node_tunnel_registry.clone();
    ws.on_upgrade(move |client| async move {
        if target.via_tunnel {
            bridge_shell_ws_via_tunnel(
                client,
                tunnel_registry,
                node_id,
                query.as_deref(),
                target.node_token,
                target.subject,
            )
            .await;
        } else {
            let url = shell_ws_url(&target.base, query.as_deref());
            bridge_shell_ws(client, url, target.node_token, target.subject, node_id).await;
        }
    })
}

/// `GET /api/nodes/{id}/shell/sessions` — the audit/session surface. The
/// node's JSON is passed through unchanged: the Gateway does not know
/// what a session looks like (ADR-130 D5).
pub async fn list_sessions(
    State(state): State<AppState>,
    Path(node_id): Path<String>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    let target = match resolve_target(&state, &node_id, auth.as_ref()).await {
        Ok(t) => t,
        Err(e) => return e.into(),
    };
    forward_to_node(&state, &target, Method::GET, "/shell/sessions", &node_id).await
}

/// `DELETE /api/nodes/{id}/shell/sessions/{sid}` — the owner's kill
/// switch for somebody else's session (ADR-130 S7).
pub async fn kill_session(
    State(state): State<AppState>,
    Path((node_id, sid)): Path<(String, String)>,
    auth: Option<Extension<AuthContext>>,
) -> Response {
    let target = match resolve_target(&state, &node_id, auth.as_ref()).await {
        Ok(t) => t,
        Err(e) => return e.into(),
    };
    // The session id is a uuid on the node side; keeping it to
    // `[A-Za-z0-9-]` makes path traversal into the node's router
    // impossible regardless of what the caller sends.
    if sid.is_empty() || !sid.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return ApiError::not_found("no such session").into_response();
    }
    let path = format!("/shell/sessions/{sid}");
    forward_to_node(&state, &target, Method::DELETE, &path, &node_id).await
}

/// Buffered HTTP forward for the two session routes. Uses the long-lived
/// relay client (no total timeout, no ambient `HTTP_PROXY`): these calls
/// carry the node token and must not be routed through a machine-local
/// proxy.
async fn forward_to_node(
    state: &AppState,
    target: &ShellTarget,
    method: Method,
    path: &str,
    node_id: &str,
) -> Response {
    if target.via_tunnel {
        return forward_to_node_via_tunnel(state, target, method, path, node_id).await;
    }
    forward_to_node_with(
        target,
        method,
        path,
        node_id,
        ForwardLimits {
            timeout: FORWARD_TIMEOUT,
            body_limit: FORWARD_BODY_LIMIT,
        },
    )
    .await
}

/// ADR-134: session list/kill over the reverse tunnel (buffered HTTP).
async fn forward_to_node_via_tunnel(
    state: &AppState,
    target: &ShellTarget,
    method: Method,
    path: &str,
    node_id: &str,
) -> Response {
    let Some(registry) = state.node_tunnel_registry.as_ref() else {
        return unavailable(
            StatusCode::BAD_GATEWAY,
            "node_unreachable",
            "failed to reach the node shell endpoint",
        );
    };
    let mut headers = axum::http::HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(&target.node_token) {
        headers.insert("X-ACowork-Node-Token", v);
    }
    if let Some(subject) = target.subject.as_deref()
        && let Ok(v) = HeaderValue::from_str(subject)
    {
        headers.insert("X-ACowork-Subject", v);
    }
    match crate::adapter::node_tunnel::proxy_http_via_tunnel(
        registry, node_id, &method, path, &headers, None,
    )
    .await
    {
        Ok(resp) => {
            if resp.status() == StatusCode::FORBIDDEN {
                tracing::warn!(
                    target: "shell",
                    node_id = %node_id,
                    "shell: node rejected the Gateway's node token via tunnel (credential drift)"
                );
                return unavailable(
                    StatusCode::FORBIDDEN,
                    "node_rejected",
                    "the node rejected the Gateway's credentials",
                );
            }
            resp
        }
        Err(e) => {
            tracing::warn!(
                target: "shell",
                node_id = %node_id,
                path,
                error = %e,
                "shell: tunnel HTTP forward failed"
            );
            unavailable(
                StatusCode::BAD_GATEWAY,
                "node_unreachable",
                "failed to reach the node shell endpoint",
            )
        }
    }
}

/// The bounded forward. The deadlines are parameters, not constants, for the
/// same reason `SessionLimits` is injectable on the node: a ten-second ceiling
/// provable only by a ten-second test is a ceiling nobody tests.
#[derive(Clone, Copy)]
struct ForwardLimits {
    timeout: Duration,
    body_limit: usize,
}

async fn forward_to_node_with(
    target: &ShellTarget,
    method: Method,
    path: &str,
    node_id: &str,
    limits: ForwardLimits,
) -> Response {
    let url = format!("{}{}", target.base.trim_end_matches('/'), path);
    let mut request = relay_proxy_client()
        .request(method, &url)
        .header("X-ACowork-Node-Token", target.node_token.as_str());
    if let Some(subject) = target.subject.as_deref() {
        request = request.header("X-ACowork-Subject", subject);
    }
    // One deadline for the whole exchange (connect + headers + body), and a
    // bounded body: both a silent node and a streaming one are bounded here,
    // because the Gateway must not be the place a broken node exhausts memory.
    let exchange = tokio::time::timeout(limits.timeout, async move {
        let response = request.send().await.map_err(ForwardError::Transport)?;
        let status = response.status();
        let body = read_capped(response, limits.body_limit).await?;
        Ok::<_, ForwardError>((status, body))
    })
    .await;
    match exchange {
        Ok(Ok((raw_status, body))) => {
            let status = StatusCode::from_u16(raw_status.as_u16())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            // A node-side 403 means the tokens drifted apart (the Gateway
            // holds one the node no longer accepts). That is an ops
            // signal, not a user error, so it gets its own code — the
            // design's `node_rejected`.
            if status == StatusCode::FORBIDDEN {
                tracing::warn!(
                    target: "shell",
                    node_id = %node_id,
                    "shell: node rejected the Gateway's node token (credential drift)"
                );
                return unavailable(
                    StatusCode::FORBIDDEN,
                    "node_rejected",
                    "the node rejected the Gateway's credentials",
                );
            }
            Response::builder()
                .status(status)
                .body(axum::body::Body::from(body))
                .unwrap_or_else(|_| {
                    ApiError::internal("failed to build shell proxy response").into_response()
                })
        }
        Ok(Err(ForwardError::TooLarge)) => {
            tracing::warn!(
                target: "shell",
                node_id = %node_id,
                url = %url,
                limit = limits.body_limit,
                "shell: node session endpoint answered more than the shell proxy accepts"
            );
            unavailable(
                StatusCode::BAD_GATEWAY,
                "node_response_too_large",
                "the node's shell endpoint answered more than the Gateway accepts",
            )
        }
        Ok(Err(ForwardError::Transport(e))) => {
            tracing::warn!(
                target: "shell",
                node_id = %node_id,
                url = %url,
                error = %e,
                "shell: node session endpoint unreachable"
            );
            unavailable(
                StatusCode::BAD_GATEWAY,
                "node_unreachable",
                "failed to reach the node shell endpoint",
            )
        }
        Err(_) => {
            tracing::warn!(
                target: "shell",
                node_id = %node_id,
                url = %url,
                timeout_ms = limits.timeout.as_millis() as u64,
                "shell: node session endpoint timed out"
            );
            unavailable(
                StatusCode::GATEWAY_TIMEOUT,
                "node_timeout",
                "the node did not answer the shell request in time",
            )
        }
    }
}

/// Why a buffered forward did not produce a body.
enum ForwardError {
    /// The node could not be reached, or the exchange failed mid-flight.
    Transport(reqwest::Error),
    /// The body exceeded [`FORWARD_BODY_LIMIT`] — refused before the whole
    /// thing is in memory.
    TooLarge,
}

/// Read a response body, refusing to grow past `limit`.
///
/// `Response::bytes()` cannot be asked for a ceiling, so the body is consumed
/// chunk by chunk and abandoned the moment it crosses one.
async fn read_capped(
    mut response: reqwest::Response,
    limit: usize,
) -> Result<Vec<u8>, ForwardError> {
    if response.content_length().is_some_and(|n| n > limit as u64) {
        return Err(ForwardError::TooLarge);
    }
    let mut body: Vec<u8> = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(ForwardError::Transport)? {
        if body.len() + chunk.len() > limit {
            return Err(ForwardError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

// ── URL ─────────────────────────────────────────────────────────────

/// `ws://{host:port}/shell?{query}` from the node's HTTP base.
///
/// The base is trimmed before the join so a trailing slash — or a
/// deployment with a path prefix — never yields `//shell`.
fn shell_ws_url(base: &str, query: Option<&str>) -> String {
    let ws_base = base
        .strip_prefix("http://")
        .map(|s| format!("ws://{s}"))
        .or_else(|| base.strip_prefix("https://").map(|s| format!("wss://{s}")))
        .unwrap_or_else(|| base.to_string());
    let ws_base = ws_base.trim_end_matches('/');
    match query {
        Some(q) if !q.is_empty() => format!("{ws_base}/shell?{q}"),
        _ => format!("{ws_base}/shell"),
    }
}

// ── the bridge ──────────────────────────────────────────────────────

/// Why the bridge stopped — decides which close code goes out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BridgeEnd {
    /// A peer closed, or a socket errored: nothing to report.
    PeerClosed,
    /// One direction sent a frame above [`MAX_FRAME_BYTES`].
    TooLarge,
    /// The upstream half died while the client is still connected.
    UpstreamGone,
}

/// Frame passthrough (ADR-130 D5): binary in both directions, control
/// frames verbatim, nothing parsed.
///
/// Contract — all three are review findings turned into code:
///   1. the upstream handshake has a hard 5 s ceiling; a timeout closes
///      the client with 1011 and a `warn!` instead of hanging forever;
///   2. either direction above 64 KiB closes with 1009 **without**
///      forwarding (the node's own limit cannot fire fast enough);
///   3. an upstream refusal surfaces as a close code plus a structured
///      log carrying the node id — never a silent hang.
async fn bridge_shell_ws(
    client: WebSocket,
    url: String,
    node_token: String,
    subject: Option<String>,
    node_id: String,
) {
    let request = match build_shell_ws_request(&url, &node_token, subject.as_deref()) {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(target: "shell", node_id = %node_id, error = %e, "shell: bad upstream request line");
            close_client(client, CLOSE_INTERNAL, "upstream_request_invalid").await;
            return;
        }
    };

    let upstream = match tokio::time::timeout(
        UPSTREAM_CONNECT_TIMEOUT,
        tokio_tungstenite::connect_async(request),
    )
    .await
    {
        Ok(Ok((stream, _resp))) => stream,
        Ok(Err(e)) => {
            let reason = upstream_failure_reason(&e);
            tracing::warn!(
                target: "shell",
                node_id = %node_id,
                url = %url,
                reason,
                error = %e,
                "shell: upstream WS connect failed"
            );
            close_client(client, CLOSE_POLICY, reason).await;
            return;
        }
        Err(_elapsed) => {
            tracing::warn!(
                target: "shell",
                node_id = %node_id,
                url = %url,
                "shell: upstream WS handshake timed out"
            );
            close_client(client, CLOSE_INTERNAL, "upstream_connect_timeout").await;
            return;
        }
    };
    pump_shell_bridge(client, upstream, &node_id).await;
}

/// ADR-134: shell WS over a yamux `STREAM_TAG_HTTP` stream. The Node's
/// tunnel acceptor already dials `127.0.0.1:19900`; we speak the HTTP
/// Upgrade on that byte stream with `client_async`.
async fn bridge_shell_ws_via_tunnel(
    client: WebSocket,
    tunnel_registry: Option<crate::adapter::node_tunnel::SharedNodeTunnelRegistry>,
    node_id: String,
    query: Option<&str>,
    node_token: String,
    subject: Option<String>,
) {
    use acowork_core::relay::STREAM_TAG_HTTP;
    use tokio_util::compat::FuturesAsyncReadCompatExt as _;

    let Some(registry) = tunnel_registry.as_ref() else {
        tracing::warn!(target: "shell", node_id = %node_id, "shell: tunnel registry missing");
        close_client(client, CLOSE_INTERNAL, "upstream_unavailable").await;
        return;
    };

    let stream = match tokio::time::timeout(
        UPSTREAM_CONNECT_TIMEOUT,
        registry.open_stream(&node_id, STREAM_TAG_HTTP),
    )
    .await
    {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => {
            tracing::warn!(
                target: "shell",
                node_id = %node_id,
                error = %e,
                "shell: failed to open tunnel HTTP stream"
            );
            close_client(client, CLOSE_POLICY, "upstream_unavailable").await;
            return;
        }
        Err(_) => {
            tracing::warn!(
                target: "shell",
                node_id = %node_id,
                "shell: tunnel stream open timed out"
            );
            close_client(client, CLOSE_INTERNAL, "upstream_connect_timeout").await;
            return;
        }
    };

    let path = match query {
        Some(q) if !q.is_empty() => format!("/shell?{q}"),
        _ => "/shell".to_string(),
    };
    // Host is loopback on the Node side of the tunnel; the URL is only
    // used to build the Upgrade request line.
    let url = format!("ws://127.0.0.1{path}");
    let request = match build_shell_ws_request(&url, &node_token, subject.as_deref()) {
        Ok(r) => r,
        Err(e) => {
            tracing::warn!(target: "shell", node_id = %node_id, error = %e, "shell: bad tunnel WS request");
            close_client(client, CLOSE_INTERNAL, "upstream_request_invalid").await;
            return;
        }
    };

    let upstream = match tokio::time::timeout(
        UPSTREAM_CONNECT_TIMEOUT,
        tokio_tungstenite::client_async(request, stream.compat()),
    )
    .await
    {
        Ok(Ok((ws, _resp))) => ws,
        Ok(Err(e)) => {
            let reason = upstream_failure_reason(&e);
            tracing::warn!(
                target: "shell",
                node_id = %node_id,
                reason,
                error = %e,
                "shell: tunnel WS upgrade failed"
            );
            close_client(client, CLOSE_POLICY, reason).await;
            return;
        }
        Err(_) => {
            tracing::warn!(
                target: "shell",
                node_id = %node_id,
                "shell: tunnel WS handshake timed out"
            );
            close_client(client, CLOSE_INTERNAL, "upstream_connect_timeout").await;
            return;
        }
    };
    pump_shell_bridge(client, upstream, &node_id).await;
}

fn build_shell_ws_request(
    url: &str,
    node_token: &str,
    subject: Option<&str>,
) -> Result<tungstenite::handshake::client::Request, Box<dyn std::error::Error + Send + Sync>> {
    let mut request = ws_handshake_request(url, node_token)?;
    // Audit identity rides as a header. It is taken from the local
    // `AuthContext` only — an inbound header of the same name is never
    // copied, or a caller could name somebody else in the log.
    if let Some(subject) = subject
        && let Ok(value) = HeaderValue::from_str(subject)
    {
        request
            .headers_mut()
            .insert(HeaderName::from_static("x-acowork-subject"), value);
    }
    Ok(request)
}

/// Bidirectional frame pump shared by direct and tunnel shell bridges.
async fn pump_shell_bridge<S>(client: WebSocket, upstream: S, node_id: &str)
where
    S: futures_util::Stream<Item = Result<tungstenite::Message, tungstenite::Error>>
        + futures_util::Sink<tungstenite::Message, Error = tungstenite::Error>
        + Unpin,
{
    tracing::debug!(target: "shell", node_id = %node_id, "shell: bridge established");

    let (mut client_tx, mut client_rx) = client.split();
    let (mut up_tx, mut up_rx) = upstream.split();

    let to_node = async {
        while let Some(msg) = client_rx.next().await {
            let msg = match msg {
                Ok(m) => m,
                Err(_) => return BridgeEnd::PeerClosed,
            };
            if frame_len(&msg) > MAX_FRAME_BYTES {
                return BridgeEnd::TooLarge;
            }
            let is_close = matches!(msg, AxumMessage::Close(_));
            if up_tx.send(map_to_tungstenite(msg)).await.is_err() {
                return BridgeEnd::PeerClosed;
            }
            if is_close {
                return BridgeEnd::PeerClosed;
            }
        }
        BridgeEnd::PeerClosed
    };

    let to_client = async {
        while let Some(msg) = up_rx.next().await {
            let msg = match msg {
                Ok(m) => m,
                Err(_) => return BridgeEnd::UpstreamGone,
            };
            if frame_len_tungstenite(&msg) > MAX_FRAME_BYTES {
                return BridgeEnd::TooLarge;
            }
            let Some(out) = map_from_tungstenite(msg) else {
                continue;
            };
            if client_tx.send(out).await.is_err() {
                return BridgeEnd::PeerClosed;
            }
        }
        BridgeEnd::UpstreamGone
    };

    let end = tokio::select! {
        end = to_node => end,
        end = to_client => end,
    };

    match end {
        BridgeEnd::TooLarge => {
            tracing::warn!(target: "shell", node_id = %node_id, "shell: frame above the 64 KiB ceiling, closing 1009");
            let _ = up_tx
                .send(tungstenite::Message::Close(Some(
                    tungstenite::protocol::CloseFrame {
                        code: tungstenite::protocol::frame::coding::CloseCode::Size,
                        reason: "frame_too_large".into(),
                    },
                )))
                .await;
            let _ = client_tx
                .send(AxumMessage::Close(Some(CloseFrame {
                    code: CLOSE_TOO_LARGE,
                    reason: "frame_too_large".into(),
                })))
                .await;
        }
        BridgeEnd::UpstreamGone => {
            tracing::debug!(target: "shell", node_id = %node_id, "shell: upstream closed, closing client");
            let _ = client_tx
                .send(AxumMessage::Close(Some(CloseFrame {
                    code: CLOSE_INTERNAL,
                    reason: "upstream_gone".into(),
                })))
                .await;
        }
        BridgeEnd::PeerClosed => {
            let _ = up_tx.close().await;
            let _ = client_tx.close().await;
        }
    }
}

/// Payload size of an axum frame (0 for ping/pong/close: the WS stack
/// caps control frames at 125 bytes anyway).
fn frame_len(msg: &AxumMessage) -> usize {
    match msg {
        AxumMessage::Text(t) => t.len(),
        AxumMessage::Binary(b) => b.len(),
        _ => 0,
    }
}

fn frame_len_tungstenite(msg: &tungstenite::Message) -> usize {
    match msg {
        tungstenite::Message::Text(t) => t.len(),
        tungstenite::Message::Binary(b) => b.len(),
        _ => 0,
    }
}

/// Map a failed upstream handshake onto the close reason the Desktop
/// shows. The node answers 429 / 403 / 409 on the upgrade request
/// itself, so the status is the only diagnostic that survives the
/// upgrade.
fn upstream_failure_reason(err: &tungstenite::Error) -> &'static str {
    match err {
        tungstenite::Error::Http(resp) => match resp.status().as_u16() {
            429 => "shell_session_limit",
            403 => "node_rejected",
            409 => "shell_not_supported",
            404 => "shell_not_supported",
            _ => "upstream_rejected",
        },
        _ => "upstream_unavailable",
    }
}

/// Send one close frame, then drop the socket.
async fn close_client(mut client: WebSocket, code: u16, reason: &'static str) {
    let _ = client
        .send(AxumMessage::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })))
        .await;
}

/// The bridge over real sockets (upstream + client both tungstenite). Kept in
/// its own file: `mod tests` above pins the pure decisions, this one proves
/// the two-hop pump.
#[cfg(test)]
#[path = "shell_proxy_bridge_e2e.rs"]
mod bridge_e2e;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mqtt::node_registry::NodeInfoState;
    use chrono::Utc;

    fn node(online: bool, capabilities: &[&str]) -> NodeInfoState {
        NodeInfoState {
            node_id: "n-1".into(),
            online,
            info: Some(acowork_core::mqtt_proto::NodeInfo {
                node_id: "n-1".into(),
                capabilities: capabilities.iter().map(|c| c.to_string()).collect(),
                http_endpoint: "http://127.0.0.1:19900".into(),
                ..Default::default()
            }),
            lsp_endpoint: None,
            node_name: Some("box".into()),
            node_token: None,
            last_seen_at: Utc::now(),
            online_since: None,
        }
    }

    fn rec(owner: Option<&str>) -> OwnerRecord {
        OwnerRecord::new(owner.map(str::to_string))
    }

    /// The published field and the click gate call this one function, so
    /// this table is the whole drift surface (ADR-130 §6.1).
    #[test]
    fn access_matrix() {
        let owned = rec(Some("alice"));
        let up = node(true, &[SHELL_CAPABILITY]);
        let down = node(false, &[SHELL_CAPABILITY]);
        let old = node(true, &["control_plane"]);

        // Kill switch outranks everything.
        assert_eq!(
            shell_access(&up, Some(&owned), None, false),
            ShellAccess::GatewayDisabled
        );
        // Local mode (`ctx == None`) is fully authorized (ADR-087 D8).
        assert_eq!(
            shell_access(&up, Some(&owned), None, true),
            ShellAccess::Granted
        );
        // Online + capable + authorized.
        assert_eq!(
            shell_access(&up, Some(&owned), None, true),
            ShellAccess::Granted
        );
        // Offline beats "unsupported" only in this order — both are
        // true here and offline is the actionable one.
        assert_eq!(
            shell_access(&down, Some(&owned), None, true),
            ShellAccess::NodeOffline
        );
        assert_eq!(
            shell_access(&old, Some(&owned), None, true),
            ShellAccess::NodeUnsupported
        );
        // Missing info snapshot ⇒ no capability ⇒ unsupported, never a
        // 409-shaped entry point that cannot work.
        let mut noinfo = node(true, &[SHELL_CAPABILITY]);
        noinfo.info = None;
        assert_eq!(
            shell_access(&noinfo, Some(&owned), None, true),
            ShellAccess::NodeUnsupported
        );
    }

    #[test]
    fn shell_ws_url_has_no_double_slash() {
        assert_eq!(
            shell_ws_url("http://192.168.17.113:19900", Some("cols=80&rows=24")),
            "ws://192.168.17.113:19900/shell?cols=80&rows=24"
        );
        assert_eq!(
            shell_ws_url("http://127.0.0.1:19900/", None),
            "ws://127.0.0.1:19900/shell"
        );
        assert_eq!(
            shell_ws_url("https://box:19900/node/", Some("cols=120")),
            "wss://box:19900/node/shell?cols=120"
        );
    }

    #[test]
    fn oversized_binary_frame_is_counted() {
        assert_eq!(
            frame_len(&AxumMessage::Binary(vec![0u8; MAX_FRAME_BYTES].into())),
            MAX_FRAME_BYTES
        );
        assert!(
            frame_len(&AxumMessage::Binary(vec![0u8; MAX_FRAME_BYTES + 1].into()))
                > MAX_FRAME_BYTES
        );
        // Control frames are never "too large" on this path.
        assert_eq!(frame_len(&AxumMessage::Ping(vec![0u8; 4].into())), 0);
    }
}
