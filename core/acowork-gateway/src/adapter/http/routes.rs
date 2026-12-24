//! HTTP route definitions
//!
//! All API routes are defined here. Handlers are split into sub-modules
//! per domain (agents, vault, config, chat, etc.).

use axum::extract::Request;
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, State},
    http::StatusCode,
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::http::auth::HttpAuth;
use crate::startup::state::SharedState;
use acowork_core::StructuredErrorBody;
use acowork_core::operation::{OperationId, OperationRecord, OperationState};

/// Global body-size cap applied at the root of the Gateway's
/// merged router. See [`api_router`] for why we override axum's 2 MiB
/// default — long story short: every extractor (`Json`, `Bytes`,
/// `String`, `Multipart`, `Form`) shares this cap, so anything
/// larger than 2 MiB was previously rejected by axum itself with an
/// opaque error before our handlers could produce a clean JSON
/// response.
pub(crate) const GLOBAL_BODY_LIMIT: usize = 64 * 1024 * 1024;

/// Shared state for HTTP handlers — same as [`SharedState`] (G-003).
pub type SharedHttpState = SharedState;

/// Application state available to all HTTP handlers
#[derive(Clone)]
pub struct AppState {
    /// Shared gateway state
    pub gateway_state: SharedHttpState,
    /// HTTP authentication
    pub auth: Arc<HttpAuth>,
    /// Tracing reload handle for dynamic log level changes
    pub log_reload_handle: Option<crate::LogReloadHandle>,
    /// ADR-033: MQTT Gateway client for publishing control commands to Runtime.
    pub mqtt_gateway_client: Option<Arc<crate::mqtt::GatewayMqttClient>>,
    /// ADR-033: MQTT global resources publisher trigger.
    /// Prefer [`Self::mqtt_signal`] for HTTP republish; kept for Probe
    /// attach / dual-wire with the signal service.
    pub mqtt_publisher_trigger: Option<crate::mqtt::MqttPublisherTrigger>,
    /// Inventory-change signal trigger. Prefer [`Self::mqtt_signal`] for
    /// HTTP notify; dual-wired for MQTT dispatch / NodeCleanup.
    pub inventory_trigger: Option<crate::mqtt::InventoryNotifierTrigger>,
    /// ADR-133 / G-002: resource + inventory republish signals for HTTP.
    pub mqtt_signal: Option<Arc<dyn crate::service::MqttSignalService>>,
    /// ADR-033 / G-002: Runtime HTTP endpoint lookup for reverse proxy.
    /// Writers / tests that need the full registry use
    /// [`crate::service::RuntimeEndpointService::shared`].
    pub runtime_endpoints: Option<Arc<dyn crate::service::RuntimeEndpointService>>,
    /// ADR-033: Agent registry tracking online/offline status from MQTT.
    /// Prefer [`Self::agent_presence`] for HTTP; dual-wired for Intent
    /// plane attach / NodeCleanup / reconcile.
    pub agent_registry: Option<crate::mqtt::agent_registry::SharedAgentRegistry>,
    /// ADR-133 / G-002: agent online/offline presence for HTTP.
    pub agent_presence: Option<Arc<dyn crate::service::AgentPresenceService>>,
    /// ADR-055: Node control-plane client (issues agent lifecycle
    /// commands to Node Agents and correlates the NodeEvent replies).
    /// Kept for MQTT dispatch / IntentDeliveryPlane / autostart attach;
    /// HTTP lifecycle handlers use [`Self::node_lifecycle`] instead.
    pub node_control: Option<crate::mqtt::node_control::NodeControlClient>,
    /// ADR-133 / G-002: agent lifecycle commands (install/start/stop/…).
    /// Assigned when [`Self::node_control`] is set at boot.
    pub node_lifecycle: Option<std::sync::Arc<dyn crate::service::NodeLifecycleService>>,
    /// ADR-055: Node registry (LWT-driven online state + retained info
    /// snapshots). Prefer [`Self::node_topology`] for HTTP; dual-wired
    /// for MQTT dispatch / NodeCleanup.
    pub node_registry: Option<crate::mqtt::SharedNodeRegistry>,
    /// ADR-133 / G-002: node topology (list/get/local/revoke/…).
    pub node_topology: Option<Arc<dyn crate::service::NodeTopologyService>>,
    /// ADR-133 / ADR-134 §5.6: the node HTTP data plane — the one way the
    /// Gateway reaches a node (reverse tunnel when it has one, advertised
    /// endpoint otherwise), node token and call budget included. Assigned by
    /// [`crate::service::node_transport::attach`] once
    /// [`Self::node_topology`] and [`Self::node_tunnel_registry`] are set.
    pub node_transport: Option<Arc<dyn crate::service::NodeTransportService>>,
    /// ADR-059 / ADR-133: bootstrap readiness (is_ready + snapshot).
    /// Registry is late-bound via [`BootstrapReadinessService::attach_registry`].
    pub bootstrap: Arc<dyn crate::service::BootstrapReadinessService>,
    /// ADR-059 §6.2 / G-002: operation tracker — Accepted → terminal
    /// mutations keyed by `operation_id`. Same Arc MQTT dispatch holds.
    pub operations: Option<Arc<dyn crate::service::OperationTrackerService>>,
    /// Peer-IP allowlist (security backstop, `[security].allowed_node_ips`).
    /// Populated at boot from the Gateway config; empty = allow everyone.
    /// Enforced by the `ip_allowlist_middleware` for requests that carry a
    /// real `ConnectInfo` (i.e. every request that arrived over TCP).
    pub ip_allowlist: crate::service::security::IpAllowlist,
    /// Design doc 24 §6.3 / G-002: relay tunnel enable / disable / status.
    pub relay: Option<Arc<dyn crate::service::RelayTunnelService>>,
    /// ADR-134: accepted Node reverse tunnels (yamux handles + liveness).
    pub node_tunnel_registry: Option<crate::adapter::node_tunnel::SharedNodeTunnelRegistry>,
    /// ADR-134: TOFU pin table (`node_id` → device pubkey).
    pub node_tunnel_pins: Option<std::sync::Arc<crate::adapter::node_tunnel::NodeTunnelPinStore>>,
    /// ADR-134: whether `/node-tunnel` accepts handshakes.
    pub node_tunnel_enabled: bool,
    /// ADR-055 Phase 5a: the long-lived per-node credential store
    /// (`{data_dir}/node_tokens.json`). Prefer
    /// [`crate::service::NodeTopologyService::revoke_token`] for HTTP;
    /// dual-wired for MQTT dispatch. Note: [`crate::http::proxy::node_token_for`]
    /// still reads broker-auth SoT, not this slot.
    pub node_tokens: Option<crate::mqtt::SharedNodeTokenStore>,
    /// Replay guard (ADR-059 §7.2): prefer
    /// [`crate::service::NodeTopologyService::forget_replay`] for HTTP;
    /// dual-wired for MQTT dispatch / NodeCleanup.
    pub node_replay_guard: Option<Arc<crate::mqtt::dispatch::NodeReplayGuard>>,
    /// ADR-087 / G-002: ownership policy (node/agent owners, pending
    /// installs, enrollment tokens). Same Arcs MQTT enroll holds.
    pub ownership: Option<std::sync::Arc<dyn crate::service::OwnershipPolicyService>>,
    /// ADR-087: node ownership table (`{data_dir}/node_owners.json`).
    /// Shared with the MQTT dispatch (enroll writes rows).
    /// Prefer [`Self::ownership`] for new HTTP paths.
    pub node_owners: Option<crate::startup::ownership::SharedOwnershipStore>,
    /// ADR-087: agent instance ownership table (`{data_dir}/agent_owners.json`).
    /// Prefer [`Self::ownership`] for new HTTP paths.
    pub agent_owners: Option<crate::startup::ownership::SharedOwnershipStore>,
    /// ADR-087 D7 / review M4: installs dispatched but not yet confirmed
    /// by the node's retained inventory. The owner row is committed when
    /// the instance first appears, dropped when the Node reports failure.
    /// Prefer [`Self::ownership`] for new HTTP paths.
    pub pending_installs: Option<crate::startup::ownership::SharedPendingInstalls>,
    /// ADR-087 D2: enrollment token store — `POST /api/nodes/enrollment-tokens`
    /// mints tokens bound to the caller. Shared with the MQTT dispatch
    /// (enroll consumes them). Prefer [`Self::ownership`] for new HTTP paths.
    pub enrollment_tokens: Option<crate::mqtt::SharedEnrollmentTokenStore>,
    /// ADR-103 D10.5: 24 h cache of protocol-probe verdicts, keyed by
    /// `(provider, model, protocol)`. Kept off `GatewayState` because it is
    /// derived metadata with a TTL, not configuration: nothing here is
    /// persisted, and a restart simply re-probes. Same `Arc` is passed into
    /// [`Self::probe`].
    pub probe_cache: Arc<crate::service::probe::ProbeCache>,
    /// ADR-112: HMAC key for workspace preview tickets. Random per process
    /// and never persisted — a restart invalidates every outstanding preview
    /// link, which is the intended blast-radius bound for a capability URL.
    pub workspace_preview_secret: crate::http::workspace_preview::SharedPreviewTicketSecret,
    /// ADR-116: in-memory HMAC key for app webview session tickets. Separate
    /// from the preview key so the two capability domains cannot cross-verify.
    pub app_session_secret: crate::app::ticket::SharedAppSessionSecret,
    /// ADR-116: running/just-finished app installs. In-memory by design — a
    /// restart forgets them and the Desktop offers Install again, which is the
    /// honest state (nothing survives to resume a half-downloaded package).
    pub app_install_jobs: crate::app::install_jobs::SharedInstallJobs,
    /// ADR-133: vault lock/unlock — adapters call this instead of poking
    /// `GatewayState.vault` / the domain helper directly.
    pub vault: Arc<dyn crate::service::VaultService>,
    /// ADR-133: agent cron CRUD.
    pub cron: Arc<dyn crate::service::CronService>,
    /// ADR-133 / G-006: hosted-app install / start / stop / status.
    pub app_framework: Arc<dyn crate::service::AppFrameworkService>,
    /// ADR-133 / G-001: Intent wake-then-deliver. Plane is late-bound via
    /// [`crate::service::IntentDeliveryService::attach_plane`] after MQTT /
    /// registry boot.
    pub intent_delivery: Arc<dyn crate::service::IntentDeliveryService>,
    /// ADR-133 / G-001: protocol probe orchestration. MQTT republish trigger
    /// is late-bound via [`crate::service::ProbeService::attach_publisher`].
    pub probe: Arc<dyn crate::service::ProbeService>,
    /// ADR-133 / G-001: per-node agent autostart. Ownership + node-control
    /// are late-bound via [`crate::service::AgentAutostartService::attach`].
    pub agent_autostart: Arc<dyn crate::service::AgentAutostartService>,
}

impl AppState {
    /// Create a new AppState with default models cache
    pub fn new(gateway_state: SharedHttpState, auth: Arc<HttpAuth>) -> Self {
        let vault = crate::service::vault::new_gateway_vault_service(gateway_state.clone());
        let cron = crate::service::cron::new_gateway_cron_service(gateway_state.clone());
        let bootstrap =
            crate::service::bootstrap::new_gateway_bootstrap_readiness(gateway_state.clone());
        let app_framework =
            crate::service::hosted_app::new_gateway_app_framework(gateway_state.clone());
        let intent_delivery =
            crate::service::intent_delivery::new_gateway_intent_delivery(gateway_state.clone());
        let probe_cache = Arc::new(crate::service::probe::ProbeCache::new());
        let probe = crate::service::probe_service::new_gateway_probe_service(
            gateway_state.clone(),
            probe_cache.clone(),
        );
        let agent_autostart =
            crate::service::agent_autostart::new_gateway_agent_autostart(gateway_state.clone());
        Self {
            gateway_state,
            auth,
            log_reload_handle: None,
            mqtt_gateway_client: None,
            mqtt_publisher_trigger: None,
            inventory_trigger: None,
            mqtt_signal: None,
            runtime_endpoints: None,
            agent_registry: None,
            agent_presence: None,
            node_control: None,
            node_lifecycle: None,
            node_registry: None,
            node_topology: None,
            node_transport: None,
            bootstrap,
            operations: None,
            ip_allowlist: crate::service::security::IpAllowlist::default(),
            relay: None,
            node_tunnel_registry: None,
            node_tunnel_pins: None,
            node_tunnel_enabled: false,
            node_tokens: None,
            node_replay_guard: None,
            ownership: None,
            node_owners: None,
            agent_owners: None,
            pending_installs: None,
            enrollment_tokens: None,
            probe_cache,
            workspace_preview_secret: Arc::new(
                crate::http::workspace_preview::PreviewTicketSecret::random(),
            ),
            app_session_secret: Arc::new(crate::app::ticket::AppSessionSecret::random()),
            app_install_jobs: crate::app::install_jobs::InstallJobs::new_shared(),
            vault,
            cron,
            app_framework,
            intent_delivery,
            probe,
            agent_autostart,
        }
    }

    /// The node HTTP data plane (ADR-134 §5.6). Every Gateway → node call
    /// goes through this — there is no second way to reach a node, which is
    /// the point of the seam.
    pub(crate) fn node_transport(
        &self,
    ) -> Result<&Arc<dyn crate::service::NodeTransportService>, ApiError> {
        self.node_transport
            .as_ref()
            .ok_or_else(|| ApiError::service_unavailable("Node transport not initialized"))
    }
}

/// Replace the value of an `access_token` query parameter with `***`
/// before a URI is logged (ADR-089 D2 WS auth).
fn redact_access_token(uri: axum::http::Uri) -> axum::http::Uri {
    let Some(q) = uri.query() else {
        return uri;
    };
    if !q.contains("access_token") {
        return uri;
    }
    let redacted: String = q
        .split('&')
        .map(|pair| {
            if pair.starts_with("access_token=") || pair == "access_token" {
                "access_token=***"
            } else {
                pair
            }
        })
        .collect::<Vec<_>>()
        .join("&");
    // Replace only the query part; path + scheme are untouched.
    let s = uri.to_string();
    let prefix = &s[..s.len() - q.len()];
    format!("{prefix}{redacted}")
        .parse()
        // A redacted copy of a valid URI is always valid; keep the
        // original rather than panic on a pathological input.
        .unwrap_or(uri)
}

/// Log request Origin and response CORS header for every HTTP request.
/// This middleware runs AFTER the CORS layer, so `Access-Control-Allow-Origin`
/// reflects what the browser actually sees.
async fn log_request_origin(req: Request, next: Next) -> axum::response::Response {
    let origin = req
        .headers()
        .get("origin")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("<none>");
    let method = req.method().clone();
    // ADR-089 D2: a WS upgrade may carry `?access_token=` (browser
    // WebSockets cannot set headers) — never write it into the log.
    // ADR-112: a workspace-preview capability ticket rides in the *path*, and
    // a page load makes one request per sub-resource — same rule, so it is
    // redacted here too rather than leaking an 8-hour credential into a log
    // the user is asked to hand over.
    let uri = crate::http::workspace_preview::redact_preview_ticket(redact_access_token(
        req.uri().clone(),
    ));
    // Desktop / health probes hit `/health` many times per second — keep
    // those at DEBUG so the rolling log stays readable at INFO.
    let quiet = uri.path() == "/health";
    let msg = format!(
        "HTTP request: origin={} method={} uri={}",
        origin, method, uri
    );
    if quiet {
        tracing::debug!("{}", msg);
    } else {
        tracing::info!("{}", msg);
    }
    let response = next.run(req).await;
    let acao = response
        .headers()
        .get("access-control-allow-origin")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("<none>");
    let msg = format!(
        "HTTP response: status={} access-control-allow-origin={}",
        response.status(),
        acao
    );
    if quiet {
        tracing::debug!("{}", msg);
    } else {
        tracing::info!("{}", msg);
    }
    response
}

/// Peer-IP allowlist enforcement (security backstop).
///
/// Reads `AppState::ip_allowlist` (populated at boot from
/// `[security].allowed_node_ips`). Empty list → pass-through (default).
///
/// The peer IP comes from Axum's `ConnectInfo<SocketAddr>` extension,
/// which is only attached when the router is served via
/// `into_make_service_with_connect_info::<SocketAddr>()` (see
/// `crate::http::server::start_http_server`). Requests that arrive
/// **without** ConnectInfo (in-process tests, internal callers that
/// invoke the router directly) are trusted and pass through — they are
/// already on a trusted code path; the allowlist exists to gate
/// *network* peers, and every network peer goes through the TCP
/// listener that supplies ConnectInfo.
///
/// A blocked peer receives `403 Forbidden` with a JSON body and a WARN
/// log line (IP + URI), so an operator can detect scan / probe traffic.
pub(crate) async fn ip_allowlist_middleware(
    State(state): State<AppState>,
    req: Request,
    next: Next,
) -> Response {
    let allowlist = &state.ip_allowlist;
    if allowlist.is_empty() {
        return next.run(req).await;
    }
    // Peek at the request for the log line without consuming it.
    let uri = req.uri().to_string();
    match req
        .extensions()
        .get::<axum::extract::connect_info::ConnectInfo<std::net::SocketAddr>>()
        .map(|ci| ci.0)
    {
        // Real network connection: enforce the allowlist.
        Some(peer) if allowlist.allows_socket(peer) => next.run(req).await,
        Some(peer) => {
            tracing::warn!(
                peer = %peer.ip(),
                uri = %uri,
                "blocked by security.allowed_node_ips (HTTP)"
            );
            let body = axum::Json(serde_json::json!({
                "error": "forbidden",
                "detail": "peer IP not allowed by gateway security policy",
            }));
            (StatusCode::FORBIDDEN, body).into_response()
        }
        // No ConnectInfo — trusted in-process path.
        None => next.run(req).await,
    }
}

/// Build the HTTP router with all routes.
///
/// ADR-064: PM 不再内嵌（`nest_service` 已删除），`/api/pm/*` 由
/// [`crate::http::pm_proxy::pm_proxy_routes`] 反向代理到独立进程。
pub fn build_router(state: AppState) -> Router {
    // Peer-IP allowlist middleware needs the state again after
    // `.with_state(state)` moves it — clone up front.
    let allowlist_state = state.clone();
    // Same reason for the auth middleware (ADR-076 §决策 3).
    let auth_layer_state = state.clone();

    // CORS — permissive for all deployments.
    //
    // `CorsLayer::permissive()` alone — deliberately WITHOUT
    // `allow_credentials(true)`: permissive() answers `*` for origin /
    // method / header, and the CORS spec forbids combining `*` with
    // `Access-Control-Allow-Credentials: true`. tower-http asserts at
    // layer-build time and panics on that combination (this exact bug
    // crashed the HTTP server once — see ensure_usable_cors_rules).
    //
    // Credentials are not needed: the Gateway never sends `Set-Cookie`
    // and the desktop frontend fetches with the default
    // `credentials: 'same-origin'`, so no cross-origin credentials are
    // ever transmitted. The Gateway binds to loopback by default
    // (`[http].host = 127.0.0.1`), so any origin that can reach it is
    // already on the user's machine — 0 risk locally. For remote
    // deployments (`[http].host = 0.0.0.0` or a LAN address), CSRF is
    // prevented by the bearer-token middleware, not by CORS.
    //
    // Dev mode (Vite on :5173, Tauri custom protocol on macOS/Windows) is
    // always cross-origin against the Gateway (:19876); a hardcoded
    // allowlist breaks the moment the WebView resolves `localhost` to a
    // different IP literal than the one hardcoded.
    let cors = tower_http::cors::CorsLayer::permissive();

    Router::new()
        .route("/health", get(health_check))
        .route("/api/status", get(system_status))
        // ADR-059 §6: the read side of the operation ledger — a client
        // that submitted an asynchronous mutation (install / ensure /
        // upgrade) polls this to observe its terminal state instead of
        // waiting out a convergence timeout on a node-side failure.
        .route("/api/operations/{id}", get(get_operation))
        // ADR-059 Phase 1.3: readiness projection (liveness lives at
        // `/health`). `GET /api/bootstrap` exposes the same aggregated
        // snapshot as the retained MQTT topic `acowork/global/bootstrap`.
        .merge(crate::http::bootstrap_api::bootstrap_routes())
        // ADR-059 Phase 5.4: vault lock/unlock — the relock path must
        // demote the vault subsystem (phase drops below READY) and the
        // unlock path must restore it, reusing the cold-start unlock
        // sequence (see vault_api.rs).
        .merge(crate::http::vault_api::vault_routes())
        .merge(crate::http::agents::agent_routes())
        .merge(crate::http::provider_api::provider_routes())
        .merge(crate::http::config_api::config_routes())
        .merge(crate::http::cron_api::cron_routes())
        // Intent delivery entry point (tech-debt plan D1/D3/D4/D8) —
        // the Gateway's only Intent ingress; Runtimes POST here instead
        // of publishing to the control topic.
        .merge(crate::http::intent_api::intent_routes())
        // ADR-122 §4.3: the agent-to-agent transfer surface. Runtimes reach the
        // user service's transfer area only through here, because only the
        // Gateway can attribute a call to an agent instance.
        .merge(crate::http::transfers_api::transfer_routes())
        // ADR-106 D5/D9: the Chat surface's execution-block read. Gateway-owned
        // rather than proxied, because serving one block means composing two
        // reads (this chat's projection cache + the hosting Runtime) and neither
        // of those is something the Desktop should have to sequence.
        .merge(crate::http::chat_blocks::chat_block_routes())
        .merge(crate::http::models_api::models_routes())
        .merge(crate::http::memory_api::memory_routes())
        .merge(crate::http::skills_api::skills_routes())
        .merge(crate::http::workspaces::workspace_routes())
        // ADR-112: workspace static-asset preview. The mint route is a normal
        // bearer-gated `/api/*` route; the serve route is deliberately public
        // at the middleware level and authenticates per request via its
        // path-embedded capability ticket (a browser cannot attach a header to
        // a sub-resource load — see `workspace_preview`'s module docs).
        .merge(crate::http::workspace_preview::workspace_preview_routes())
        .merge(crate::http::publish_api::publish_routes())
        .merge(crate::http::mcp_catalog_api::mcp_catalog_routes())
        // ADR-104: the curated MCP preset registry moved out of the Desktop
        // (TypeScript) into the Gateway, because a package manifest references
        // a preset by id and an id whose definition lives in one client is not
        // a platform fact.
        .merge(crate::http::mcp_presets::mcp_preset_routes())
        .merge(crate::http::nodes_api::nodes_routes())
        // ADR-089 D2: LSP relay reverse proxy (HTTP + WebSocket).
        .merge(crate::http::lsp_proxy::lsp_proxy_routes())
        // ADR-091 §5.7: LSP *registry* admin proxy (`can_manage` on writes,
        // and deliberately not gated on the relay being up).
        .merge(crate::http::lsp_admin_proxy::lsp_admin_routes())
        // ADR-130: device-node interactive shell — WS channel plus the two
        // session endpoints. The proxy is the single authorization point
        // (`owner ∨ admin`); see `permission::is_handler_gated_node_rest`.
        .merge(crate::http::shell_proxy::shell_routes())
        // Local data plane (Desktop ↔ same-machine Node over loopback): the
        // Gateway mints a short-lived, node-scoped ticket instead of proxying
        // the bytes. Handler-gated — see `http::local_plane`.
        .merge(crate::http::local_plane::local_plane_routes())
        // Plan §3.3 P2-2: Gateway-perspective service diagnostics
        // (`GET /api/services/diagnose`) — one-fetch aggregate of
        // gateway / mqtt / embed / pm / doc / nodes for the Desktop
        // diagnostic panel. Remote Desktops reach this over the same
        // HTTP surface as everything else (P2-1).
        .merge(crate::http::services_api::services_routes())
        // Who is behind the release channel: this Gateway host plus every
        // registered Node. The Desktop renders it; the components own the
        // verdicts (see `updates_api`'s module doc).
        .merge(crate::http::updates_api::update_routes())
        // ADR-123 §3: unified cache management. The Gateway aggregates every
        // participating service's `storage-report` and forwards the user's
        // cleanup click — it never scans a service tree and never deletes a
        // data-class byte itself (§1.3 red lines 1–4).
        .merge(crate::http::cache_api::cache_routes())
        // ADR-084: the whole user domain (accounts, profiles, avatars,
        // user-to-user chat) now lives in the `acowork-user` process. The
        // Gateway prose nothing here — `user_proxy` forwards the public
        // paths verbatim, so the Desktop sees the same URLs it always did.
        // Not-ready → 503 + `Retry-After`, same contract as `/api/pm`/`/api/doc`.
        .merge(crate::http::user_proxy::user_proxy_routes())
        .merge(crate::http::embedding_api::embedding_routes())
        .merge(crate::http::embedding_providers::embedding_providers_routes())
        .merge(crate::http::fs_browse::fs_routes())
        .merge(crate::http::global_resources_api::global_resources_routes())
        // Dashboard「Bot workload」卡：服务端聚合 + 分页（一次扇出 60s 内复用），
        // 浏览器每页一个请求 —— 而不是每只 bot 一个。
        .merge(crate::http::dashboard_api::dashboard_routes())
        .merge(crate::http::proxy::proxy_routes())
        // ADR-064: PM 独立进程反向代理（`/api/pm/*` → `127.0.0.1:{pm_port}/*`）。
        // PM 未就绪时返回 503（带 Retry-After），Desktop `with503Retry` 退避重试。
        .merge(crate::http::pm_proxy::pm_proxy_routes())
        // acowork-doc 独立进程反向代理（`/api/doc/*` → `127.0.0.1:{doc_port}/*`）。
        // 未就绪时返回 503（带 Retry-After），与 PM 同一契约。
        .merge(crate::http::doc_proxy::doc_proxy_routes())
        // ADR-101: memory service reverse proxy (`/api/memory/*` plus the
        // agent-scoped panel paths `/api/agents/{id}/memory/*`, which until now
        // were Runtime proxies). Not-ready → 503 + `Retry-After`, same contract.
        .merge(crate::http::memory_proxy::memory_proxy_routes())
        // ADR-116: hosted applications. The control-plane routes are exact
        // paths and stay behind the bearer gate; the app-scoped wildcard is
        // ticket-authenticated inside `app::proxy`. Order matters: exact
        // routes are merged before the catch-all.
        .merge(crate::app::api::app_routes())
        .merge(crate::app::mcp_proxy::app_mcp_routes())
        .merge(crate::app::platform::platform_routes())
        .merge(crate::http::debug_mqtt::debug_mqtt_routes())
        .merge(crate::http::settings_api::settings_routes())
        .merge(crate::app::proxy::app_proxy_routes())
        // Design doc 24 §6.3: relay tunnel management.
        .merge(crate::http::relay_api::relay_routes())
        .with_state(state)
        // Global body-size cap. See `GLOBAL_BODY_LIMIT` for why we
        // override axum's 2 MiB default at the root of the gateway
        // router. Per-route service-layer limits (e.g. the Runtime's
        // single-file ceiling, `acowork_core::upload::CHUNK_BYTES` for one
        // ADR-122 chunk, gateway's `MAX_FILE_SIZE` for static file reads)
        // remain the source of
        // truth for user-facing caps — this layer only ensures those
        // limits produce a clean error body instead of an opaque
        // extractor parse failure.
        .layer(DefaultBodyLimit::max(GLOBAL_BODY_LIMIT))
        // Deployment-global settings writes are admin-only. Inner to
        // `auth_middleware` so the `AuthContext` is already there; `GET`
        // stays open — a plain user reads the global config, read-only.
        .layer(middleware::from_fn(
            crate::http::admin_gate::admin_write_gate,
        ))
        // ADR-087: authorization policy layer. axum runs layers
        // bottom-to-top, so adding it *before* `auth_middleware` makes it
        // the inner layer — it sees the `AuthContext` the auth gate
        // injects, and every `/api/agents/{id}/**` route is checked
        // against the ownership tables (default-deny for unregistered
        // routes). ADR-114: there is no local-mode bypass; the layer only
        // no-ops for requests that carry no injected identity.
        .layer(middleware::from_fn_with_state(
            auth_layer_state.clone(),
            crate::http::permission::permission_middleware,
        ))
        // ADR-076 §决策 3: bearer-token gate. Placed inside CORS (so a
        // 401 still carries `Access-Control-Allow-Origin`) and outside
        // every route (so no handler can be added without passing it).
        .layer(middleware::from_fn_with_state(
            auth_layer_state.clone(),
            crate::http::auth_middleware::auth_middleware,
        ))
        // ADR-076 §决策 12 v2: first-boot restricted-mode gate. axum runs
        // layers bottom-to-top, so adding it *after* `auth_middleware`
        // makes it the outer one — a restricted-mode request is answered
        // 403 `setup_required` before the token check can turn it into a
        // 401 `missing bearer token`. The two errors must not be
        // confusable, and 403 is the more informative answer here.
        .layer(middleware::from_fn_with_state(
            auth_layer_state.clone(),
            crate::http::restricted_mode::restricted_mode_middleware,
        ))
        .layer(middleware::from_fn(log_request_origin))
        .layer(tower_http::trace::TraceLayer::new_for_http())
        .layer(cors)
        // Peer-IP allowlist — outermost layer so it gates *every*
        // route (including /health and unknown paths). Empty list =
        // pass-through. See `ip_allowlist_middleware`.
        .layer(middleware::from_fn_with_state(
            allowlist_state,
            ip_allowlist_middleware,
        ))
}

// ── Health check (liveness-only) ─────────────────────────────────────

/// `GET /health` — liveness probe (no auth required).
///
/// ADR-059 Phase 1.3: this endpoint is STRICTLY liveness — it answers
/// as soon as the HTTP server is up and says nothing about subsystem
/// readiness (no checks, no ready flags). Consumers that need to know
/// whether the Gateway is ready to accept dependent work must use
/// `GET /api/bootstrap` and wait for `phase = READY`.
#[derive(Debug, Serialize)]
pub struct LivenessResponse {
    pub status: String,
    pub version: String,
    /// HTTP port this server listens on — the process identity half of
    /// the liveness contract.
    pub port: u16,
}

/// `GET /health` — liveness check (no auth required)
pub async fn health_check(State(state): State<AppState>) -> Json<LivenessResponse> {
    let gw = state.gateway_state.read().await;
    let port = gw
        .config
        .as_ref()
        .map(|c| c.http.port)
        .unwrap_or_else(crate::config::default_http_port);
    Json(LivenessResponse {
        status: "ok".to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        port,
    })
}

// ── System status ─────────────────────────────────────────────────────

/// System status response
#[derive(Serialize)]
pub struct SystemStatusResponse {
    pub version: String,
    pub agents_installed: usize,
    pub agents_running: usize,
    pub uptime_secs: u64,
    /// ADR-055 D3 §6.3: MQTT broker port for Desktop discovery.
    /// Lets the Desktop derive the broker port dynamically instead of
    /// assuming the default 19875 (L3-6 residual gap — ADR-058 W4 fixed
    /// the host derivation; this closes the port half).
    pub mqtt_port: u16,
    /// This Gateway's machine id — the same value that names its relay device
    /// domain, minted on first boot whether or not the tunnel is enabled.
    ///
    /// Clients identify a Gateway by this, not by the address they dialled:
    /// loopback / LAN / relay spellings of one Gateway must collapse to one
    /// identity, or a Node enrolled over one path looks like a stranger over
    /// another. Empty when the identity file is unreadable.
    pub gw_id: String,
    /// ADR-055 Phase 5a: MQTT username for the Desktop's broker
    /// connection, present only when `mqtt.auth_enabled` is on.
    /// Informational at this tier — CONNECT identity is keyed by
    /// client_id (`user:{name}:desktop:{id}`), not username.
    pub mqtt_username: Option<String>,
    /// ADR-055 Phase 5a: MQTT password for the Desktop's broker
    /// connection — the HttpAuth bearer token, the same value the
    /// broker CONNECT check accepts for `user:*:desktop:*` clients.
    /// Present only when `mqtt.auth_enabled` is on.
    pub mqtt_password: Option<String>,
    /// ADR-114: the account system's first-boot state.
    ///
    /// `uninitialized` = no account store / empty store (the first
    /// administrator has to be created), `needs_setup` = accounts exist but
    /// none of them can be logged into yet, `ready` = at least one
    /// administrator can log in.
    ///
    /// This replaces the old `auth_mode` field. The account system is
    /// always present — the network topology does not decide whether it
    /// exists — so the Desktop reads this to decide whether to show the
    /// first-boot setup step or the login screen.
    ///
    /// `/api/status` is on the auth middleware's public whitelist, so this
    /// is reachable before any login.
    pub account_state: &'static str,
    /// Whether the user service has reported a snapshot yet.
    ///
    /// `account_state` above is fail-CLOSED (`uninitialized`) while the
    /// supervisor has no `/health` snapshot to report, which during the
    /// Gateway's own startup window is a lie of the "not yet" kind, not one of
    /// the "no administrator" kind. It has its own name here so a client can
    /// tell the two apart and wait, instead of painting a first-boot setup
    /// form that vanishes a few seconds later (the Desktop did exactly that on
    /// every cold start that auto-spawned a Gateway).
    pub user_service_reported: bool,
    /// ADR-076 §决策 6: whether a non-admin may create accounts
    /// (`[multi_user].registration_open`). Always `false` unless the account
    /// system is actually running — the Desktop offers the invite
    /// affordance to non-admins only when this is set.
    pub registration_open: bool,
    /// ADR-101: the memory service's availability, for the Desktop's panel /
    /// search-tab gating. Always present so the frontend never has to tell
    /// "disabled" and "not started yet" apart by looking for a missing key.
    pub memory_service: MemoryServiceStatus,
    /// ADR-116 §6: the platform token an app package would be installed for
    /// here — literally the `current_platform_token()` that
    /// `app::install::platform_unsupported` compares `package.platforms`
    /// against, so a catalog badge and the install gate can never disagree.
    ///
    /// This is the machine the app *runs* on, not the machine the UI is
    /// viewed from: a hosted app is downloaded, unpacked and spawned by this
    /// process (see `app::supervisor`), and only its loopback webview is
    /// streamed to the client. A remote Desktop therefore still gets the
    /// verdict that applies to its own install.
    pub platform_token: String,
    /// Whether THIS request arrived through the relay — i.e. on the
    /// remote-origin listener rather than on the LAN/loopback HTTP listener.
    ///
    /// It is a property of the connection the Gateway observed, so a client can
    /// learn "am I reaching this Gateway over the relay?" without guessing from
    /// the shape of the URL it typed: an `http://192.168.1.5:19876` LAN address
    /// and an `https://<gw-id>.relay.<domain>` device domain are the same
    /// Gateway, and only the Gateway knows which side it was reached from.
    ///
    /// The Desktop uses it for the Node's data plane: a Node on a machine that
    /// reached the Gateway over the relay has to ride the `/node-tunnel` WSS
    /// reverse tunnel (the relay publishes 443 only); a Node on a machine that
    /// reached it directly dials MQTT + HTTP as before (ADR-134).
    pub remote_origin: bool,
}

/// ADR-101: memory service readiness projection.
///
/// `ready` is the supervisor's own flag (`memory_process.ready`), so it is
/// `false` both when `[memory].enabled = false` and while the service is
/// starting / restarting — the Desktop's behavior in both cases is to hide the
/// memory surface rather than to render a panel that 503s.
#[derive(Debug, Clone, Serialize)]
pub struct MemoryServiceStatus {
    /// Whether `/api/memory/*` can be served right now.
    pub ready: bool,
    /// The MCP endpoint advertised to Agents (`None` when `auto_inject_mcp` is
    /// off, or when no advertise URL has been derived yet).
    pub mcp_url: Option<String>,
}

/// `GET /api/status` — system status
pub async fn system_status(
    State(state): State<AppState>,
    // Present only when the request came through the remote-origin (relay)
    // listener — `remote_origin_guard` inserts it there.
    origin: Option<axum::Extension<crate::relay::remote_listener::RemoteOrigin>>,
) -> Json<SystemStatusResponse> {
    let gw = state.gateway_state.read().await;

    // ADR-033: Prefer AgentPresence (MQTT LWT-based) for agent online count.
    // It reflects the broker's protocol-level view via Will Message, which is
    // more accurate than the Gateway's process-level running_agents count.
    let agents_running = if let Some(ref presence) = state.agent_presence {
        presence.online_count().await
    } else {
        gw.running_agents.len()
    };

    // ADR-055 Phase 5a: MQTT credentials for the Desktop
    // (`connect_mqtt` consumes these when present). Exposed only when
    // MQTT auth is on; the password is the HttpAuth bearer token — the
    // same value the broker CONNECT handler accepts for `user:*:desktop:*`.
    let mqtt_auth_enabled = gw
        .mqtt_broker_auth
        .as_ref()
        .map(|a| a.auth_enabled)
        .unwrap_or(false);
    let (mqtt_username, mqtt_password) = if mqtt_auth_enabled {
        (
            Some("desktop".to_string()),
            state.auth.token().map(str::to_string),
        )
    } else {
        (None, None)
    };

    Json(SystemStatusResponse {
        version: env!("CARGO_PKG_VERSION").to_string(),
        agents_installed: gw.installed_agents.len(),
        agents_running,
        uptime_secs: (chrono::Utc::now() - gw.started_at).num_seconds().max(0) as u64,
        mqtt_port: gw
            .config
            .as_ref()
            .map(|c| c.mqtt.port)
            .unwrap_or_else(crate::config::default_mqtt_port),
        gw_id: crate::model::gateway_identity::machine_gw_id().to_string(),
        mqtt_username,
        mqtt_password,
        // ADR-084 §决策 4b: both flags come from the user service's
        // `/health` snapshot, so `/api/status` no longer needs the account
        // store (and no longer disagrees with the service's own view).
        //
        // ADR-114: the account system's first-boot state, published under
        // one explicit name. 2026-11-14: fail-CLOSED (`uninitialized`) when
        // the user service has not reported yet. The old fail-open `ready`
        // raced the Desktop's boot probe: bootstrap READY does not include
        // the user-supervisor snapshot, so a fast boot ran `init()` while
        // `/api/status` still claimed `ready`, the Desktop fell through to
        // the login view on a machine with NO accounts at all, and the
        // subsequent sign-in was answered by the restricted gate's 403
        // `setup_required`. `uninitialized` is the honest word for "no
        // snapshot yet": Desktop/Mobile map it to the setup wizard, and the
        // setup-completion poll re-runs `init()` the moment the snapshot
        // reports `ready` — a false positive self-heals within one poll
        // period instead of dead-ending the first boot.
        user_service_reported: gw.user_snapshot.is_some(),
        account_state: gw
            .user_snapshot
            .as_ref()
            .map(|s| s.account_state.as_str())
            .unwrap_or(acowork_core::account::AccountSystemState::Uninitialized.as_str()),
        registration_open: gw
            .user_snapshot
            .as_ref()
            .is_some_and(|s| s.registration_open),
        memory_service: MemoryServiceStatus {
            ready: gw.memory_process.as_ref().is_some_and(|p| p.ready),
            mcp_url: gw.memory_mcp_url.clone(),
        },
        platform_token: acowork_core::app::current_platform_token(),
        remote_origin: origin.is_some(),
    })
}

// ── Error response helpers ────────────────────────────────────────────

/// ADR-059 §7.3/§7.4 — unified mutation ack returned by every
/// operation-bearing write API (`POST /api/providers`, `POST
/// /api/users`, `POST /api/agents/install`, `POST /api/mcp-catalog`).
///
/// The ack only carries protocol-level fields (OCP §5.4.4): the
/// operation id, its current state, the post-commit resource version,
/// and the structured terminal error when the operation failed. No
/// capability names / subsystem generations / process ids.
#[derive(Debug, Clone, Serialize)]
pub struct OperationAck {
    pub operation_id: OperationId,
    pub state: OperationState,
    pub resource_version: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal_error: Option<StructuredErrorBody>,
    /// ADR-073: the instance identity created by this operation
    /// (install / clone only). Lets the Desktop render the new
    /// instance immediately instead of polling the retained
    /// inventory. `None` for operations that do not create an
    /// instance (start/stop/upgrade/…).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance_id: Option<String>,
}

impl OperationAck {
    /// Build an ack from a tracked record (state + resource version
    /// + terminal error mirrored from the record).
    pub fn from_record(record: &OperationRecord) -> Self {
        Self {
            operation_id: record.operation_id.clone(),
            state: record.state,
            resource_version: record.resource_version,
            terminal_error: record.terminal_error.clone(),
            instance_id: None,
        }
    }
}

/// `GET /api/operations/{id}` — ADR-059 §6: observe an asynchronous
/// mutation's state by its operation id.
///
/// 200 with the tracked [`OperationAck`] (state + `terminal_error` once
/// the node reported a failure); 404 when the id is unknown — the ledger
/// is in-memory, so a swept id or a Gateway restart leaves nothing to
/// report and the caller falls back to its own convergence wait.
///
/// Authorization: bearer-gated like every other `/api/*` route, with no
/// ownership tier (`extract_target` → `Target::None`). The unguessable
/// UUIDv4 `operation_id` is the capability for the record, which exposes
/// only protocol-level fields (state + structured error).
pub async fn get_operation(
    State(state): State<AppState>,
    Path(operation_id): Path<String>,
) -> Result<Json<OperationAck>, ApiError> {
    let ops = state
        .operations
        .as_ref()
        .ok_or_else(|| ApiError::not_found("Operation not found"))?;
    ops.get(&OperationId::from(operation_id))
        .map(|record| Json(OperationAck::from_record(&record)))
        .ok_or_else(|| ApiError::not_found("Operation not found"))
}

/// ADR-059 §7.3 — validate the mutation's `expected_version` against
/// the Gateway's CURRENT bootstrap snapshot version.
///
/// The client reads `GET /api/bootstrap` before writing and echoes the
/// snapshot's `version` back; a mismatch means the client's view is
/// stale (typically a Gateway restart — the new instance's version
/// counter restarts at 1, so any old-instance `expected_version` is
/// rejected instead of being accepted against a fresh process).
///
/// Returns `Ok(())` on match, or a structured `409
/// resource_version_conflict` carrying both version numbers.
pub async fn check_expected_version(
    state: &AppState,
    expected_version: Option<u64>,
) -> Result<(), ApiError> {
    let Some(expected) = expected_version else {
        // No precondition — the mutation proceeds optimistically.
        return Ok(());
    };
    let current = state
        .gateway_state
        .read()
        .await
        .bootstrap
        .orchestrator
        .as_ref()
        .map(|o| o.snapshot().version)
        .unwrap_or(0);
    if current != expected {
        return Err(ApiError::conflict_structured(
            StructuredErrorBody::resource_version_conflict(current, expected),
        ));
    }
    Ok(())
}

/// Standard API error response
#[derive(Debug, Serialize, Deserialize)]
pub struct ApiError {
    pub error: String,
    pub code: u16,
    /// ADR-059 §6.3: structured protocol error body for mutation
    /// APIs. Absent for plain HTTP-layer errors (existing clients are
    /// unaffected); present for `dependency_not_ready` /
    /// `resource_version_conflict` etc. so clients can retry without
    /// parsing human-readable text.
    ///
    /// Boxed so the `Err` variant of every handler signature stays small:
    /// `StructuredErrorBody` carries ~10 `Option<...>` fields and is
    /// ~232 bytes inline. Boxing shrinks `ApiError` from ~248 B to ~40 B,
    /// which keeps `cargo clippy -D warnings` (`result_large_err`) quiet
    /// on every `Result<Json<X>, ApiError>` handler signature. Wire
    /// format is identical — `Box<T>: Serialize` derefs to `T` for
    /// `serde_json`, and `#[serde(skip_serializing_if = "Option::is_none")]`
    /// still hides absent values.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub structured: Option<Box<StructuredErrorBody>>,
}

/// Handler errors return [`ApiError`] directly (no `(StatusCode,
/// Json<ApiError>)` tuple wrapper). [`ApiError::code`] carries the
/// intended HTTP status as a u16, which this impl decodes back into
/// an `http::StatusCode` for axum's response pipeline.
///
/// Keeping the `Err` variant small (≈ 80 bytes: String + u16 +
/// Option<StructuredErrorBody>) instead of a ~256-byte tuple
/// `(StatusCode, Json<ApiError>)` satisfies `cargo clippy -D warnings`
/// (`result_large_err`) without forcing every handler to thread a
/// `Box<...>` through `?`.
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        // `code` is the canonical u16 representation of the intended
        // status. Defensively fall back to 500 if a future helper ever
        // forgets to populate it, so the client still gets a valid
        // HTTP response rather than axum panicking on a status-code
        // conversion.
        let status = StatusCode::from_u16(self.code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        // ADR-087 D5.3: every permission denial leaves the Gateway with the
        // same machine-readable shape as `acl::render` /
        // `permission::forbidden` — `code: "not_authorized"`, never the
        // numeric status — so the Desktop maps one code, not one per
        // emitter. The human-readable detail moves to `message`.
        if status == StatusCode::FORBIDDEN {
            return (
                status,
                Json(serde_json::json!({
                    "error": "forbidden",
                    "code": "not_authorized",
                    "message": self.error,
                })),
            )
                .into_response();
        }
        (status, Json(self)).into_response()
    }
}

impl std::fmt::Display for ApiError {
    /// The human-readable message — the same text the HTTP body carries in
    /// `error`. Callers interpolate an `ApiError` into their own messages
    /// (`"node 'x' unreachable: {e}"`), so it must be printable.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.error)
    }
}

/// A node-call failure becomes the status the Desktop already handles: a
/// missing node is a `404`, a node with no route is a `503` (the client's
/// `with503Retry` backoff), a node that answered badly is a `500` nobody
/// should retry.
impl From<crate::service::NodeTransportError> for ApiError {
    fn from(e: crate::service::NodeTransportError) -> Self {
        use crate::service::NodeTransportError as E;
        match e {
            E::Unknown(node) => ApiError::not_found(&format!("Node '{node}' not found")),
            E::Unavailable { node, reason } => {
                ApiError::service_unavailable(&format!("node '{node}' is unreachable: {reason}"))
            }
            E::NotEnrolled(node) => ApiError::service_unavailable(&format!(
                "Node '{node}' has no token yet — it has not enrolled"
            )),
            E::Unreachable { node, detail } => {
                ApiError::service_unavailable(&format!("Failed to reach node '{node}': {detail}"))
            }
            E::Unreadable(detail) => ApiError::internal(&detail),
        }
    }
}

impl ApiError {
    pub fn not_found(msg: &str) -> Self {
        Self {
            error: msg.to_string(),
            code: 404,
            structured: None,
        }
    }

    pub fn bad_request(msg: &str) -> Self {
        Self {
            error: msg.to_string(),
            code: 400,
            structured: None,
        }
    }

    /// ADR-056: unprocessable entity — the request is well-formed but the
    /// referenced entity does not exist (e.g. `default_fallback_models`
    /// pointing at an unknown provider_id / model_id). Mirrors the 422
    /// contract in ADR-056 §4.1.
    pub fn unprocessable_entity(msg: &str) -> Self {
        Self {
            error: msg.to_string(),
            code: 422,
            structured: None,
        }
    }

    pub fn internal(msg: &str) -> Self {
        Self {
            error: msg.to_string(),
            code: 500,
            structured: None,
        }
    }

    pub fn unauthorized(msg: &str) -> Self {
        Self {
            error: msg.to_string(),
            code: 401,
            structured: None,
        }
    }

    /// 413 — the body is too large for the endpoint's own ceiling (e.g. an
    /// attachment over ADR-076 §决策 9's image/document limits).
    pub fn payload_too_large(msg: &str) -> Self {
        Self {
            error: msg.to_string(),
            code: 413,
            structured: None,
        }
    }

    /// 403 — authenticated but not permitted (e.g. a non-admin calling an
    /// admin-only account-management route).
    /// 429 — a caller-supplied operation was throttled (e.g. an ADR-103
    /// protocol probe charged against the provider's rate-limit bucket).
    pub fn too_many_requests(msg: &str) -> Self {
        Self {
            error: msg.to_string(),
            code: 429,
            structured: None,
        }
    }

    pub fn forbidden(msg: &str) -> Self {
        Self {
            error: msg.to_string(),
            code: 403,
            structured: None,
        }
    }

    pub fn service_unavailable(msg: &str) -> Self {
        Self {
            error: msg.to_string(),
            code: 503,
            structured: None,
        }
    }

    /// 502 Bad Gateway — a Gateway-side read of a downstream Runtime
    /// answered unreachable/broken (e.g. pinning an `@session` reference
    /// round before a chat row is written, ADR-106 revision 2026-11-04).
    /// Distinct from 503 so the surface can say "the node did not give us
    /// the coordinate" — and therefore did not write the row — rather than
    /// "this Gateway is not ready".
    pub fn bad_gateway(msg: &str) -> Self {
        Self {
            error: msg.to_string(),
            code: 502,
            structured: None,
        }
    }

    /// 504 Gateway Timeout — the request depended on a downstream
    /// round-trip (e.g. a Node control-plane command) that exceeded its
    /// deadline. Distinct from 500 so clients can surface "the node did
    /// not answer in time" without treating it as a server crash.
    pub fn gateway_timeout(msg: &str) -> Self {
        Self {
            error: msg.to_string(),
            code: 504,
            structured: None,
        }
    }

    /// A node answered, and its answer was a refusal. The node owns the
    /// reason (its file, its disk, its validation), so its status rides
    /// through rather than being flattened into a Gateway `500`: a client
    /// that sent a bad name must see `4xx`, and one that hit a busy node
    /// must see `503`, not a server crash.
    pub fn from_node_status(status: StatusCode, msg: &str) -> Self {
        Self {
            error: msg.to_string(),
            code: if status.is_client_error() || status.is_server_error() {
                status.as_u16()
            } else {
                502
            },
            structured: None,
        }
    }

    /// ADR-059 §2.3: conflict — the request depends on a resource that
    /// is not ready yet (e.g. installing onto a Node whose control
    /// plane has not announced `NodeReady`). The client should retry
    /// once `GET /api/bootstrap` reports `phase = READY`.
    pub fn conflict(msg: &str) -> Self {
        Self {
            error: msg.to_string(),
            code: 409,
            structured: None,
        }
    }

    /// A *permanent* 409: the request collides with existing state (a
    /// provider id already in use). Distinct from [`Self::conflict`], which
    /// is the retry-me "resource not ready" of ADR-059 §2.3 — a caller must
    /// not retry this one, it has to change the request.
    pub fn taken(msg: &str) -> Self {
        Self {
            error: msg.to_string(),
            code: 409,
            structured: None,
        }
    }

    /// ADR-059 §6.3: structured conflict — HTTP 409 whose body carries
    /// a protocol-level [`StructuredErrorBody`] (e.g.
    /// `resource_version_conflict` with both version numbers).
    pub fn conflict_structured(body: StructuredErrorBody) -> Self {
        Self {
            error: format!("{:?}", body.code),
            code: 409,
            structured: Some(Box::new(body)),
        }
    }

    /// Generic structured error constructor (2026-09-07 incident
    /// follow-up). The closed `StructuredErrorCode` set in
    /// `acowork-core::error_codes` covers the whole API surface, but
    /// some endpoints (e.g. `start_agent`) want to attach a code to a
    /// status code that doesn't have a dedicated helper (`503`,
    /// `422`, …). This constructor lets the handler pick both
    /// independently.
    ///
    /// The convention is:
    ///   - `code` = intended HTTP status (`u16`).
    ///   - `error` = short human-readable line, **safe for end users**
    ///     (do not leak internal paths or PII).
    ///   - `structured` = machine-readable protocol body. Callers pick
    ///     a `StructuredErrorCode` that classifies the failure for
    ///     client-side retry / rendering decisions.
    pub fn structured(status: StatusCode, message: &str, body: StructuredErrorBody) -> Self {
        Self {
            error: message.to_string(),
            code: status.as_u16(),
            structured: Some(Box::new(body)),
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn redact_access_token_only_touches_that_param() {
        let uri: axum::http::Uri =
            "/api/nodes/n-1/lsp/lsp/rust?workspace_root=%2Ftmp&access_token=SECRET"
                .parse()
                .unwrap();
        let red = super::redact_access_token(uri).to_string();
        assert_eq!(
            red,
            "/api/nodes/n-1/lsp/lsp/rust?workspace_root=%2Ftmp&access_token=***"
        );
        // No token -> untouched; other params keep their order/value.
        let plain: axum::http::Uri = "/api/nodes?x=1".parse().unwrap();
        assert_eq!(
            super::redact_access_token(plain).to_string(),
            "/api/nodes?x=1"
        );
    }

    use super::*;
    use crate::startup::state::GatewayState;
    use axum::body::Body;
    use tokio::sync::RwLock;
    use tower::ServiceExt;

    fn test_app_state() -> AppState {
        use std::sync::atomic::{AtomicU64, Ordering};
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let unique = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-http-routes-{}-{}",
            std::process::id(),
            unique
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gw_state = GatewayState::new(&dir.to_string_lossy());
        AppState::new(
            Arc::new(RwLock::new(gw_state)),
            Arc::new(HttpAuth::new(false)),
        )
    }

    #[tokio::test]
    async fn test_health_check() {
        let state = test_app_state();
        let resp = health_check(State(state)).await;
        // Liveness-only contract (ADR-059 Phase 1.3): always "ok", no
        // checks map, no readiness claims.
        assert_eq!(resp.status, "ok");
        assert!(!resp.version.is_empty());
        assert!(resp.port > 0);
    }

    /// Peer-IP allowlist middleware: empty list = pass-through.
    #[tokio::test]
    async fn allowlist_empty_passes_everything() {
        let mut state = test_app_state();
        state.ip_allowlist = crate::service::security::IpAllowlist::default(); // empty
        let router = build_router(state);

        let request = Request::builder()
            .method("GET")
            .uri("/health")
            .body(Body::empty())
            .expect("build request");
        let response = router.oneshot(request).await.expect("router responds");
        assert_eq!(response.status(), StatusCode::OK);
    }

    /// Peer-IP allowlist middleware: allowed peer passes.
    #[tokio::test]
    async fn allowlist_allows_permitted_peer() {
        let mut state = test_app_state();
        let entry = crate::service::security::AllowlistEntry::parse("192.168.1.20").unwrap();
        state.ip_allowlist = crate::service::security::IpAllowlist::new(vec![entry]);
        let router = build_router(state);

        let request = Request::builder()
            .method("GET")
            .uri("/health")
            .body(Body::empty())
            .expect("build request");
        let mut request = request;
        let peer: std::net::SocketAddr = "192.168.1.20:54321".parse().unwrap();
        request
            .extensions_mut()
            .insert(axum::extract::connect_info::ConnectInfo(peer));
        let response = router.oneshot(request).await.expect("router responds");
        assert_eq!(response.status(), StatusCode::OK);
    }

    /// Peer-IP allowlist middleware: blocked peer gets 403 — even on /health.
    #[tokio::test]
    async fn allowlist_blocks_disallowed_peer_with_403() {
        let mut state = test_app_state();
        let entry = crate::service::security::AllowlistEntry::parse("192.168.1.20").unwrap();
        state.ip_allowlist = crate::service::security::IpAllowlist::new(vec![entry]);
        let router = build_router(state);

        let request = Request::builder()
            .method("GET")
            .uri("/health")
            .body(Body::empty())
            .expect("build request");
        let mut request = request;
        let peer: std::net::SocketAddr = "203.0.113.9:54321".parse().unwrap();
        request
            .extensions_mut()
            .insert(axum::extract::connect_info::ConnectInfo(peer));
        let response = router.oneshot(request).await.expect("router responds");
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    /// Peer-IP allowlist middleware: loopback is always allowed even when
    /// the list is restrictive.
    #[tokio::test]
    async fn allowlist_always_allows_loopback() {
        let mut state = test_app_state();
        let entry = crate::service::security::AllowlistEntry::parse("192.168.1.20").unwrap();
        state.ip_allowlist = crate::service::security::IpAllowlist::new(vec![entry]);
        let router = build_router(state);

        let request = Request::builder()
            .method("GET")
            .uri("/health")
            .body(Body::empty())
            .expect("build request");
        let mut request = request;
        let peer: std::net::SocketAddr = "127.0.0.1:54321".parse().unwrap();
        request
            .extensions_mut()
            .insert(axum::extract::connect_info::ConnectInfo(peer));
        let response = router.oneshot(request).await.expect("router responds");
        assert_eq!(response.status(), StatusCode::OK);
    }

    /// Peer-IP allowlist middleware: in-process requests without
    /// ConnectInfo (internal callers, direct router tests) pass through —
    /// the allowlist gates *network* peers only.
    #[tokio::test]
    async fn allowlist_passes_request_without_connect_info() {
        let mut state = test_app_state();
        let entry = crate::service::security::AllowlistEntry::parse("192.168.1.20").unwrap();
        state.ip_allowlist = crate::service::security::IpAllowlist::new(vec![entry]);
        let router = build_router(state);

        let request = Request::builder()
            .method("GET")
            .uri("/health")
            .body(Body::empty())
            .expect("build request");
        // NOTE: no ConnectInfo extension inserted.
        let response = router.oneshot(request).await.expect("router responds");
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn test_system_status() {
        let state = test_app_state();
        let resp = system_status(State(state), None).await;
        assert_eq!(resp.agents_installed, 0);
        assert_eq!(resp.agents_running, 0);
        // MQTT auth off by default → no credentials are exposed.
        assert_eq!(resp.mqtt_username, None);
        assert_eq!(resp.mqtt_password, None);
        // ADR-114: the account system's first-boot state is exposed for the
        // Desktop's gate. With no user-service snapshot yet the state is
        // `uninitialized` (fail-closed, 2026-11-14): the Desktop's boot
        // probe can outrun the snapshot, and fail-open `ready` sent it to
        // the login view on a machine with no accounts at all. The setup
        // wizard's completion poll re-inits once the snapshot lands, so a
        // false positive self-heals; a false `ready` dead-ended the boot.
        assert_eq!(resp.account_state, "uninitialized");
        // Registration can never be open without a running account system.
        assert!(!resp.registration_open);
        // ADR-116 §6: the platform a package would be installed for is the one
        // this process compares against in `app::install`'s
        // `platform_unsupported` gate — reported, not re-derived, so the
        // Desktop's catalog badge and the install verdict cannot drift.
        assert_eq!(
            resp.platform_token,
            acowork_core::app::current_platform_token()
        );
        assert!(!resp.platform_token.is_empty());
    }

    #[tokio::test]
    async fn test_system_status_exposes_mqtt_credentials_when_auth_enabled() {
        use std::sync::Mutex;

        // MQTT auth enabled + HttpAuth enabled (the broker CONNECT
        // check for `user:*:desktop:*` compares against the HttpAuth
        // bearer token, so the Desktop gets it as its MQTT password).
        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-http-status-auth-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gw_state = Arc::new(RwLock::new(GatewayState::new(&dir.to_string_lossy())));
        {
            let mut gw = gw_state.write().await;
            gw.mqtt_broker_auth = Some(crate::mqtt::broker::BrokerAuth {
                auth_enabled: true,
                enrollment_tokens: Arc::new(Mutex::new(Default::default())),
                node_tokens: Arc::new(Mutex::new(Default::default())),
                publisher_token: "publisher-token".to_string(),
                http_token: None,
            });
        }
        let state = AppState::new(gw_state, Arc::new(HttpAuth::new(true)));
        let resp = system_status(State(state), None).await;
        assert_eq!(resp.mqtt_username.as_deref(), Some("desktop"));
        let password = resp
            .mqtt_password
            .as_deref()
            .expect("password exposed when auth on");
        assert_eq!(password.len(), 64, "256-bit hex token");

        // MQTT auth enabled but HttpAuth off → no password to hand out.
        let gw_state = Arc::new(RwLock::new(GatewayState::new(&dir.to_string_lossy())));
        {
            let mut gw = gw_state.write().await;
            gw.mqtt_broker_auth = Some(crate::mqtt::broker::BrokerAuth {
                auth_enabled: true,
                enrollment_tokens: Arc::new(Mutex::new(Default::default())),
                node_tokens: Arc::new(Mutex::new(Default::default())),
                publisher_token: "publisher-token".to_string(),
                http_token: None,
            });
        }
        let state = AppState::new(gw_state, Arc::new(HttpAuth::new(false)));
        let resp = system_status(State(state), None).await;
        assert_eq!(resp.mqtt_username.as_deref(), Some("desktop"));
        assert_eq!(resp.mqtt_password, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_build_router() {
        let state = test_app_state();
        let _router = build_router(state);
    }

    /// ADR-059 §6: the mutation ack carries exactly the protocol
    /// fields (`operation_id` / `state` / `resource_version` /
    /// `terminal_error`) — never internal capability names, subsystem
    /// generations or process ids (OCP boundary, §5.4.4).
    #[test]
    fn operation_ack_carries_only_protocol_fields() {
        let mut record = OperationRecord::new(3);
        record.state = OperationState::Committed;
        record.resource_version = Some(8);

        let json = serde_json::to_value(OperationAck::from_record(&record)).unwrap();
        let obj = json.as_object().unwrap();
        assert_eq!(obj.len(), 3, "terminal_error omitted when None: {obj:?}");
        assert_eq!(obj["state"], "committed");
        assert_eq!(obj["resource_version"], 8);
        assert_eq!(obj["operation_id"], record.operation_id.as_str());

        // A failed ack carries the structured terminal error instead.
        let mut failed = OperationRecord::new(3);
        failed.state = OperationState::Failed;
        failed.terminal_error = Some(StructuredErrorBody::dependency_not_ready(
            Some("BOOTING".to_string()),
            None,
            500,
        ));
        let json = serde_json::to_value(OperationAck::from_record(&failed)).unwrap();
        let obj = json.as_object().unwrap();
        assert_eq!(obj["state"], "failed");
        assert_eq!(obj["terminal_error"]["code"], "dependency_not_ready");
        assert_eq!(obj["terminal_error"]["current_phase"], "BOOTING");
        // OCP: no internal fields leak into the ack's terminal_error.
        assert!(obj["terminal_error"].get("operation_id").is_none());
        assert!(obj["terminal_error"].get("current_version").is_none());
    }

    #[test]
    fn test_build_router_with_operation_store() {
        let mut state = test_app_state();
        state.operations = Some(crate::service::operation_tracker::new_operation_tracker(
            crate::service::operation_store::OperationStore::new_shared(),
        ));
        let _router = build_router(state);
    }

    /// ADR-059 §6 — `GET /api/operations/{id}` is what lets a client
    /// surface a Node-side failure (e.g. a failed upgrade) the moment the
    /// NodeEvent `error` reply lands, instead of waiting out its own
    /// timeout. The failed record's node message rides in
    /// `terminal_error.phase_detail`; an unknown id answers 404.
    #[tokio::test]
    async fn get_operation_reports_failed_record_and_404s_unknown_ids() {
        let mut state = test_app_state();
        let store = crate::service::operation_store::OperationStore::new_shared();
        state.operations = Some(crate::service::operation_tracker::new_operation_tracker(
            store.clone(),
        ));

        let record = OperationRecord::new(0);
        let op_id = record.operation_id.clone();
        store.insert(record);
        store.fail(
            &op_id,
            StructuredErrorBody {
                code: acowork_core::error_codes::StructuredErrorCode::OperationUncertain,
                phase_detail: Some("upgrade 'com.example' failed: disk busy".to_string()),
                ..Default::default()
            },
        );

        let Json(ack) = get_operation(State(state.clone()), Path(op_id.as_str().to_string()))
            .await
            .expect("tracked operation answers 200");
        assert_eq!(ack.state, OperationState::Failed);
        assert_eq!(
            ack.terminal_error
                .as_ref()
                .and_then(|e| e.phase_detail.as_deref()),
            Some("upgrade 'com.example' failed: disk busy")
        );

        let err = get_operation(State(state), Path("no-such-operation".to_string()))
            .await
            .expect_err("unknown operation answers 404");
        assert_eq!(err.code, 404);
    }

    // ── 2026-09-07 incident follow-up: structured error layer ─────────

    /// `ApiError::structured` is the generic constructor for endpoints
    /// that need an HTTP status (`503` / `422` / `504`) without a
    /// dedicated helper. Pin the wire shape so a future refactor of
    /// the JSON encoding cannot silently lose the structured body —
    /// the Desktop's retry / toast logic depends on `structured.code`.
    #[test]
    fn api_error_structured_carries_status_message_and_body() {
        use acowork_core::error_codes::{RetryHint, StructuredErrorCode};
        use axum::http::StatusCode;
        let body = acowork_core::error_codes::StructuredErrorBody {
            code: StructuredErrorCode::HandshakeTimeout,
            phase_detail: Some("start_node_command_timeout agent=foo".to_string()),
            retry_hint: Some(RetryHint {
                retry_after_ms: Some(1500),
                retry_count: 5,
            }),
            ..Default::default()
        };
        let err = ApiError::structured(StatusCode::GATEWAY_TIMEOUT, "node did not answer", body);
        // HTTP layer: status code lifted to top-level `code`.
        assert_eq!(err.code, 504);
        assert_eq!(err.error, "node did not answer");
        // Protocol layer: structured body preserved untouched.
        let (
            structured_code,
            structured_phase_detail,
            structured_retry_after_ms,
            structured_retry_count,
        ) = {
            let s = err
                .structured
                .as_ref()
                .expect("structured must be Some when constructed via ::structured()");
            (
                s.code,
                s.phase_detail.clone(),
                s.retry_hint.as_ref().and_then(|r| r.retry_after_ms),
                s.retry_hint.as_ref().map(|r| r.retry_count),
            )
        };
        assert_eq!(structured_code, StructuredErrorCode::HandshakeTimeout);
        assert_eq!(
            structured_phase_detail.as_deref(),
            Some("start_node_command_timeout agent=foo")
        );
        assert_eq!(structured_retry_after_ms, Some(1500));
        assert_eq!(structured_retry_count, Some(5));
        // Wire encoding: status + human + nested structured all present.
        let json = serde_json::to_value(&err).unwrap();
        assert_eq!(json["code"], 504);
        assert_eq!(json["error"], "node did not answer");
        assert_eq!(json["structured"]["code"], "handshake_timeout");
        assert_eq!(json["structured"]["retry_hint"]["retry_count"], 5);
    }

    /// `ApiError::structured` is the only path that carries
    /// `structured: Some(_)` for HTTP 503 / 422 / 504 — the legacy
    /// `internal` / `bad_request` / `service_unavailable` helpers
    /// intentionally leave it `None`. Pin this contract so a future
    /// helper consolidation does not accidentally drop the body on
    /// the wire (the Desktop distinguishes 503-with-body from
    /// 503-without-body via this field).
    #[test]
    fn legacy_api_error_helpers_have_no_structured_body() {
        use axum::http::StatusCode;
        // 500 / 400 / 404 / 503 / 504 / 401 / 409 / 422 — none of
        // these carry a structured body (the closed
        // `StructuredErrorCode` set has its own dedicated constructors
        // where a body is meaningful).
        for err in [
            ApiError::internal("boom"),
            ApiError::bad_request("nope"),
            ApiError::not_found("missing"),
            ApiError::unauthorized("denied"),
            ApiError::service_unavailable("down"),
            ApiError::gateway_timeout("late"),
            ApiError::conflict("not ready"),
            ApiError::unprocessable_entity("invalid"),
        ] {
            assert!(
                err.structured.is_none(),
                "legacy helper must NOT auto-fill a structured body; got {:?} for {} {}",
                err.structured,
                err.code,
                err.error
            );
        }
        // And the dedicated structured helper does.
        let structured_err = ApiError::structured(
            StatusCode::SERVICE_UNAVAILABLE,
            "mqtt offline",
            acowork_core::error_codes::StructuredErrorBody::default(),
        );
        assert!(structured_err.structured.is_some());
    }
}
