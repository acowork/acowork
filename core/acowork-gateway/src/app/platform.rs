//! App → Platform API (ADR-116).
//!
//! The deliberately narrow surface an app's *backend* may call. It is
//! read-oriented and default-deny: every operation maps to a capability the
//! app declared in `app.toml`, and an undeclared operation is rejected. The
//! platform does NOT expose a host SDK that lets an app mutate agent config,
//! stop a Runtime, rewrite the MCP catalog or read another app's data — that
//! is the boundary between an application and a plug-in.
//!
//! An app reaches this API with the internal service token its supervisor
//! injected plus an `X-App-Id` header. The app's webview never sees a platform
//! token; it talks to its own backend, which forwards platform reads.

use std::convert::Infallible;
use std::time::Duration;

use axum::{
    Json, Router,
    extract::{Extension, Path, State},
    http::{HeaderMap, StatusCode, header},
    response::{
        IntoResponse,
        sse::{Event, KeepAlive, Sse},
    },
    routing::{get, post},
};
use futures_util::stream::StreamExt;
use tokio_stream::wrappers::IntervalStream;

use crate::http::auth_middleware::AuthContext;
use crate::http::routes::AppState;

pub const CAP_IDENTITY_READ: &str = "identity.read";
pub const CAP_CONTEXT_READ: &str = "context.read";
pub const CAP_AGENTS_READ: &str = "agents.read";
pub const CAP_NOTIFY: &str = "notify";
pub const CAP_SECRETS_READ: &str = "secrets.read";
pub const CAP_EVENTS: &str = "events.subscribe";

pub fn platform_routes() -> Router<AppState> {
    Router::new()
        .route("/api/platform/identity", get(identity))
        .route("/api/platform/context", get(context))
        .route("/api/platform/agents", get(agents))
        .route("/api/platform/notify", post(notify))
        .route("/api/platform/events", get(events))
        .route("/api/platform/secrets/{name}", get(secret))
}

/// Resolve the calling app and check one declared capability.
///
/// Returns `None` when the caller is a normal user (no app id) — which is fine,
/// the Desktop may read these endpoints too — or `Some(error_response)` when
/// an app asked for something it did not declare.
fn authorize(
    state: &AppState,
    headers: &HeaderMap,
    capability: &str,
) -> Option<axum::response::Response> {
    let app_id = headers
        .get("x-app-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    if app_id.is_empty() {
        return None;
    }
    let allowed = state
        .gateway_state
        .try_read()
        .ok()
        .and_then(|gw| {
            gw.app_registry
                .read()
                .ok()
                .and_then(|r| r.get(&app_id).cloned())
        })
        .map(|m| m.permissions.platform.iter().any(|p| p == capability))
        .unwrap_or(false);
    if allowed {
        None
    } else {
        Some(
            (
                StatusCode::FORBIDDEN,
                Json(serde_json::json!({
                    "error": "capability_not_declared",
                    "app_id": app_id,
                    "capability": capability,
                })),
            )
                .into_response(),
        )
    }
}

async fn identity(
    State(state): State<AppState>,
    headers: HeaderMap,
    auth: Option<Extension<AuthContext>>,
) -> impl IntoResponse {
    if let Some(err) = authorize(&state, &headers, CAP_IDENTITY_READ) {
        return err;
    }
    let user_id = auth
        .as_ref()
        .map(|Extension(c)| c.effective_user_id().to_string())
        .or_else(|| {
            headers
                .get("x-actor")
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "human".to_string());
    let role = if auth.as_ref().is_some_and(|Extension(c)| c.is_admin()) {
        "admin"
    } else {
        "user"
    };
    Json(serde_json::json!({
        "user_id": user_id,
        "role": role,
        "app_id": headers.get("x-app-id").and_then(|v| v.to_str().ok()),
    }))
    .into_response()
}

async fn context(State(state): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    if let Some(err) = authorize(&state, &headers, CAP_CONTEXT_READ) {
        return err;
    }
    let gw = state.gateway_state.read().await;
    let (http_port, mqtt_port) = gw
        .config
        .as_ref()
        .map(|c| (c.http.port, c.mqtt.port))
        .unwrap_or((gw.http_port, 19875));
    Json(serde_json::json!({
        "platform": "acowork",
        "instance_id": gw.instance_id,
        "advertise_host": gw.advertise_host,
        "http_port": http_port,
        "mqtt_port": mqtt_port,
        "started_at": gw.started_at.to_rfc3339(),
    }))
    .into_response()
}

async fn agents(State(state): State<AppState>, headers: HeaderMap) -> impl IntoResponse {
    if let Some(err) = authorize(&state, &headers, CAP_AGENTS_READ) {
        return err;
    }
    let gw = state.gateway_state.read().await;
    let list: Vec<_> = gw
        .installed_agents
        .values()
        .map(|a| {
            serde_json::json!({
                "instance_id": a.instance_id,
                "agent_id": a.agent_id,
                "name": a.name,
            })
        })
        .collect();
    Json(serde_json::json!({ "agents": list })).into_response()
}

async fn notify(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> impl IntoResponse {
    if let Some(err) = authorize(&state, &headers, CAP_NOTIFY) {
        return err;
    }
    let payload: serde_json::Value = serde_json::from_slice(&body)
        .unwrap_or(serde_json::Value::Null);
    let level = payload
        .get("level")
        .and_then(|v| v.as_str())
        .unwrap_or("info");
    let message = payload
        .get("message")
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    // A notification is a platform-side hint, never a command. Recording it
    // in the structured log keeps the surface side-effect free.
    tracing::info!(app = ?headers.get(header::HOST), level, message, "app notification");
    Json(serde_json::json!({ "accepted": true })).into_response()
}

/// SSE event channel for apps that declared `events.subscribe`.
/// Emits a heartbeat every 15s; richer event fan-out can layer on later.
async fn events(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Some(err) = authorize(&state, &headers, CAP_EVENTS) {
        return err;
    }
    let app_id = headers
        .get("x-app-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unknown")
        .to_string();
    let stream = IntervalStream::new(tokio::time::interval(Duration::from_secs(15))).map(
        move |_| {
            let data = serde_json::json!({
                "type": "heartbeat",
                "app_id": app_id,
                "ts": now_unix(),
            });
            Ok::<Event, Infallible>(Event::default().event("platform").data(data.to_string()))
        },
    );
    Sse::new(stream)
        .keep_alive(KeepAlive::new().interval(Duration::from_secs(15)))
        .into_response()
}

/// App-scoped Vault secret read. Keys are namespaced as `app/{app_id}/{name}`
/// so one app cannot read another app's secrets. Requires `secrets.read`.
async fn secret(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> impl IntoResponse {
    if let Some(err) = authorize(&state, &headers, CAP_SECRETS_READ) {
        return err;
    }
    if name.is_empty() || name.contains('/') || name.contains("..") {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid secret name" })),
        )
            .into_response();
    }
    let app_id = headers
        .get("x-app-id")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    if app_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "x-app-id required" })),
        )
            .into_response();
    }
    // App secrets live under `{apps_root}/app-secrets/{app_id}/{name}` — inside
    // the app tree, not the Gateway data dir. The Gateway never crosses into
    // another app's directory. Full Vault-backed encryption can replace this
    // file store without changing the HTTP shape.
    let gw = state.gateway_state.read().await;
    let Some(apps_root) = gw.config.as_ref().map(|c| c.apps_root()) else {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({ "error": "app root unavailable" })),
        )
            .into_response();
    };
    drop(gw);
    let path = apps_root
        .join(acowork_core::app::APP_SECRETS_DIR_NAME)
        .join(&app_id)
        .join(&name);
    match std::fs::read_to_string(&path) {
        Ok(value) => Json(serde_json::json!({ "name": name, "value": value })).into_response(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({ "error": "secret_not_found", "name": name })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({ "error": e.to_string() })),
        )
            .into_response(),
    }
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
