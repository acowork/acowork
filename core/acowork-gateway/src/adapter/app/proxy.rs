//! The single cross-boundary HTTP channel for hosted apps (ADR-116).
//!
//! `/api/apps/{id}/…` is the only way the Desktop or an app page reaches an
//! app process. Three sub-channels, and nothing else:
//!
//! | Public path | Upstream | Auth |
//! |---|---|---|
//! | `/api/apps/{id}/ui/*` | `/ui/*` (app's own bundle) | public static bytes |
//! | `/api/apps/{id}/fonts/*` | `/fonts/*` (machine fonts it serves) | public static bytes |
//! | `/api/apps/{id}/live` | `/live` (SSE doc snapshots, design doc 39) | public (path-scoped) |
//! | `/api/apps/{id}/api/*` | `/*` (app's own REST) | app session ticket |
//! | `/api/apps/{id}/session` | — | one-time ticket → cookie exchange |
//!
//! MCP is deliberately **not** on this channel: agents reach an app's MCP
//! server through its declared `mcp.gateway_path` (`/api/pm/mcp`,
//! `/api/doc/mcp`), which keeps the machine-token and `X-MCP-Actor`
//! validation path exactly as ADR-064/ADR-101 defined it.
//!
//! Every forwarded request has client-asserted identity headers removed and
//! trusted ones injected, so an app never has to guess who is calling:
//! `X-App-Id`, `X-App-User`, `X-Actor`, `x-actor-admin`. The Gateway never
//! reads an app's data directory and never interprets its tool semantics.

use axum::{
    Router,
    body::{Body, Bytes},
    extract::{Path, RawQuery, State},
    http::{HeaderMap, HeaderValue, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::any,
};
use futures_util::TryStreamExt;
use tower_http::compression::CompressionLayer;

use crate::app::registry::resolve_app_port;
use crate::app::ticket::{
    SESSION_HEADER, SESSION_TTL_SECS, read_session_cookie, session_cookie, verify_session_ticket,
};
use crate::http::proxy::{is_hop_by_hop_header, runtime_http_client};
use crate::http::routes::AppState;
use crate::http::workspace_preview::now_unix;

/// ADR-127: the `ui` channel is cacheable static bytes. Brotli is applied by
/// `CompressionLayer` from `Accept-Encoding` (streaming — never re-buffers).
///
/// `/live` (design doc 39 SSE) is registered **without** compression: brotli
/// would buffer the event stream and destroy near-real-time fan-out.
pub fn app_proxy_routes() -> Router<AppState> {
    let compressed = Router::new()
        .route("/api/apps/{id}/{*rest}", any(app_proxy_handler))
        // Feature `compression-br` only — brotli alone, no gzip/deflate.
        .layer(CompressionLayer::new());
    Router::new()
        .route("/api/apps/{id}/live", any(app_live_proxy_handler))
        .merge(compressed)
}

/// Exact `/live` path — Path only captures `{id}` (no `{*rest}`).
async fn app_live_proxy_handler(
    State(state): State<AppState>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    method: Method,
    body: Bytes,
) -> Response {
    proxy_app_request(state, id, "live".into(), query, headers, method, body).await
}

/// Headers a client must never be allowed to assert into an app process.
const FORBIDDEN_CLIENT_HEADERS: &[&str] = &[
    "x-actor",
    "x-actor-admin",
    "x-mcp-actor",
    "x-app-id",
    "x-app-user",
    "x-app-session",
    "x-app-platform-url",
    "authorization",
    "cookie",
    "x-acowork-node-token",
];

async fn app_proxy_handler(
    State(state): State<AppState>,
    Path((id, rest)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    method: Method,
    body: Bytes,
) -> Response {
    proxy_app_request(state, id, rest, query, headers, method, body).await
}

async fn proxy_app_request(
    state: AppState,
    id: String,
    rest: String,
    query: Option<String>,
    headers: HeaderMap,
    method: Method,
    body: Bytes,
) -> Response {
    // ADR-127 D6: host `disabled` no longer gates the proxy. Availability is
    // "is the process ready" (`resolve_app_port`), not a per-user hide flag.
    let manifest = {
        let gw = state.gateway_state.read().await;
        match gw
            .app_registry
            .read()
            .ok()
            .and_then(|r| r.get(&id).cloned())
        {
            Some(m) => m,
            None => {
                return (
                    StatusCode::NOT_FOUND,
                    axum::Json(serde_json::json!({ "error": "app not found" })),
                )
                    .into_response();
            }
        }
    };

    // One-time ticket → scoped cookie exchange. Kept for apps that prefer
    // cookie-authenticated sub-resource loads; the JavaScript SDK uses the
    // header path instead (see SESSION_HEADER).
    if rest == "session" && method == Method::POST {
        return exchange_session(&state, &id, &headers, &body);
    }

    // Control-plane routes are registered as exact routes in `app::api`;
    // never let them fall through to the upstream app.
    if matches!(
        rest.as_str(),
        "session" | "enable" | "disable" | "session-ticket" | "mcp" | "versions" | "rollback"
    ) {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": "not an app channel" })),
        )
            .into_response();
    }

    let Some((channel, upstream_path)) = channel_for(&rest, &manifest.ui.path) else {
        return (
            StatusCode::NOT_FOUND,
            axum::Json(serde_json::json!({ "error": "unknown app channel" })),
        )
            .into_response();
    };

    // Static bundle bytes are public (no user data). App REST calls must
    // present a verified session ticket bound to this app.
    let user_id = if channel == "ui" {
        None
    } else {
        match authenticated_user(&state, &id, &headers) {
            Ok(user) => Some(user),
            Err(response) => return *response,
        }
    };

    let (port, platform_url) = {
        let gw = state.gateway_state.read().await;
        (
            resolve_app_port(&gw, &manifest),
            format!("http://127.0.0.1:{}", gw.http_port),
        )
    };
    let Some(port) = port else {
        return service_unavailable("app service not ready");
    };

    // `normalize_ui_path` returns an absolute in-service path (`/ui/x`),
    // while the `api` channel returns a bare tail (`projects`). Normalise to
    // one form before building the URL — otherwise the UI channel becomes
    // `http://host//ui/` and the upstream answers 404.
    let path = upstream_path.trim_start_matches('/');
    let target_url = match query {
        Some(q) => format!("http://127.0.0.1:{port}/{path}?{q}"),
        None => format!("http://127.0.0.1:{port}/{path}"),
    };

    let forwarded = build_forwarded_headers(&headers, &id, user_id.as_deref(), &platform_url);
    // SSE `/live` must not inherit the 30s Runtime client timeout.
    let client = if rest == "live" || rest.starts_with("live/") {
        crate::http::proxy::runtime_stream_http_client()
    } else {
        runtime_http_client()
    };
    let mut request = client.request(method, &target_url);
    for (name, value) in forwarded.iter() {
        request = request.header(name, value);
    }
    if !body.is_empty() {
        request = request.body(body.to_vec());
    }

    match request.send().await {
        Ok(upstream) => {
            let status = StatusCode::from_u16(upstream.status().as_u16())
                .unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            let mut builder = Response::builder().status(status);
            for (name, value) in upstream.headers().iter() {
                if is_hop_by_hop_header(name) || name == header::SET_COOKIE {
                    continue;
                }
                // Length is wrong once we stream (and again once CompressionLayer
                // rewrites the body); drop it so hyper uses chunked encoding.
                if name == header::CONTENT_LENGTH {
                    continue;
                }
                builder = builder.header(name, value);
            }
            // Bundle bytes only — machine fonts under `/fonts` are not content-
            // hashed and must not be frozen as `immutable`.
            if channel == "ui" && !upstream_path.trim_start_matches('/').starts_with("fonts") {
                builder = builder.header(header::CACHE_CONTROL, ui_cache_control(&upstream_path));
            }
            // ADR-127: local UI iframe is `http://127.0.0.1:<ui-static>/…` and
            // still fetches fonts from the Gateway — allow that cross-origin GET.
            if channel == "ui" {
                builder = builder.header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*");
            }
            // ADR-127 D7: never buffer the upstream body — stream it through.
            let stream = upstream.bytes_stream().map_err(std::io::Error::other);
            builder.body(Body::from_stream(stream)).unwrap_or_else(|_| {
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "failed to build proxy response",
                )
                    .into_response()
            })
        }
        Err(e) => {
            tracing::warn!(app = %id, error = %e, url = %target_url, "failed to proxy to app");
            (
                StatusCode::BAD_GATEWAY,
                axum::Json(serde_json::json!({
                    "error": "failed to connect to app service",
                    "detail": e.to_string(),
                })),
            )
                .into_response()
        }
    }
}

/// ADR-127 §3.3: hashed assets are immutable; the entry document is not.
fn ui_cache_control(upstream_path: &str) -> &'static str {
    let leaf = upstream_path
        .rsplit('/')
        .next()
        .unwrap_or(upstream_path)
        .trim();
    // `/ui/` and `/ui` resolve to a directory index; bare names without a
    // dotted extension are treated the same (SPA fallbacks).
    if leaf.is_empty() || leaf.eq_ignore_ascii_case("index.html") || !leaf.contains('.') {
        "no-cache"
    } else {
        "public, max-age=31536000, immutable"
    }
}

/// Which upstream channel a `/api/apps/{id}/…` path belongs to.
///
/// `ui` and `fonts` are public static bytes (bundle and the machine fonts an app serves for
/// the documents it opens); `api` is the app's own REST and stays behind the session ticket.
/// Anything else is not an app channel at all — the Gateway never becomes a generic proxy.
pub(crate) fn channel_for(rest: &str, declared_ui_path: &str) -> Option<(&'static str, String)> {
    if rest == "ui" || rest.starts_with("ui/") {
        return Some(("ui", normalize_ui_path(rest, declared_ui_path)));
    }
    // The machine fonts a document names: the app reads them itself and never ships them in
    // a package (the licence forbids it). Same public treatment as its bundle, no user data.
    if rest == "fonts" || rest.starts_with("fonts/") {
        return Some(("ui", rest.to_string()));
    }
    // Design doc 39: live document snapshots (SSE). Public like `/ui` for M1 so
    // EventSource from the iframe can connect without custom headers; the app
    // scopes by workspace-relative `path` query. Ticket auth is a follow-up.
    if rest == "live" || rest.starts_with("live/") {
        return Some(("ui", rest.to_string()));
    }
    rest.strip_prefix("api/")
        .map(|tail| ("api", tail.to_string()))
}

/// `/ui/` → the app's declared ui path; `/ui/foo.css` keeps its tail.
fn normalize_ui_path(rest: &str, declared: &str) -> String {
    let tail = rest.strip_prefix("ui").unwrap_or("");
    let tail = tail.trim_start_matches('/');
    let base = declared.trim_end_matches('/');
    if tail.is_empty() {
        format!("{base}/")
    } else {
        format!("{base}/{tail}")
    }
}

/// 失败时返回的是**已经构造好的**拒绝响应（`Response` 是 128 字节的大值），
/// 所以错误侧装箱：这条路径只在一次未授权调用上分配一次，而 `Ok` 侧零成本，
/// 换掉的是每个调用点都要多传一个 `&mut` 出参或拆成两个函数。
fn authenticated_user(
    state: &AppState,
    app_id: &str,
    headers: &HeaderMap,
) -> Result<String, Box<Response>> {
    let ticket = headers
        .get(SESSION_HEADER)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
        .or_else(|| read_session_cookie(headers));
    let Some(ticket) = ticket else {
        return Err(Box::new(
            (
                StatusCode::UNAUTHORIZED,
                axum::Json(serde_json::json!({ "error": "missing app session" })),
            )
                .into_response(),
        ));
    };
    match verify_session_ticket(&state.app_session_secret, &ticket, app_id, now_unix()) {
        Ok((_, user)) => Ok(user),
        Err(e) => Err(Box::new(
            (
                StatusCode::UNAUTHORIZED,
                axum::Json(serde_json::json!({
                    "error": "invalid app session",
                    "reason": format!("{e:?}"),
                })),
            )
                .into_response(),
        )),
    }
}

fn exchange_session(state: &AppState, app_id: &str, headers: &HeaderMap, body: &Bytes) -> Response {
    let payload: serde_json::Value = match serde_json::from_slice(body) {
        Ok(v) => v,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                axum::Json(serde_json::json!({ "error": "expected {ticket: string}" })),
            )
                .into_response();
        }
    };
    let ticket = payload
        .get("ticket")
        .and_then(|v| v.as_str())
        .or_else(|| headers.get(SESSION_HEADER).and_then(|v| v.to_str().ok()));
    let Some(ticket) = ticket else {
        return (
            StatusCode::BAD_REQUEST,
            axum::Json(serde_json::json!({ "error": "missing ticket" })),
        )
            .into_response();
    };
    let (expires_at, user) =
        match verify_session_ticket(&state.app_session_secret, ticket, app_id, now_unix()) {
            Ok(v) => v,
            Err(e) => {
                return (
                    StatusCode::UNAUTHORIZED,
                    axum::Json(serde_json::json!({
                        "error": "invalid app session",
                        "reason": format!("{e:?}"),
                    })),
                )
                    .into_response();
            }
        };
    let max_age = expires_at.saturating_sub(now_unix()).min(SESSION_TTL_SECS);
    let cookie = session_cookie(app_id, ticket, max_age);
    let Ok(cookie_value) = HeaderValue::from_str(&cookie) else {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            axum::Json(serde_json::json!({ "error": "failed to encode session cookie" })),
        )
            .into_response();
    };
    let mut response =
        axum::Json(serde_json::json!({ "app_id": app_id, "user": user })).into_response();
    response
        .headers_mut()
        .insert(header::SET_COOKIE, cookie_value);
    response
}

fn build_forwarded_headers(
    headers: &HeaderMap,
    app_id: &str,
    user: Option<&str>,
    platform_url: &str,
) -> HeaderMap {
    let mut out = HeaderMap::new();
    for (name, value) in headers.iter() {
        if is_hop_by_hop_header(name) {
            continue;
        }
        let lower = name.as_str().to_ascii_lowercase();
        if FORBIDDEN_CLIENT_HEADERS.contains(&lower.as_str()) {
            continue;
        }
        out.insert(name.clone(), value.clone());
    }
    if let Ok(v) = HeaderValue::from_str(app_id) {
        out.insert("x-app-id", v);
    }
    if let Some(user) = user
        && let Ok(v) = HeaderValue::from_str(user)
    {
        out.insert("x-app-user", v.clone());
        // PM / Doc already read `X-Actor` as the trusted REST actor.
        out.insert("x-actor", v);
    }
    out.insert("x-actor-admin", HeaderValue::from_static("false"));
    out.insert("x-app-session-verified", HeaderValue::from_static("true"));
    // The Gateway tells the app where the App → Platform API lives. The app
    // combines this with the internal service token its supervisor injected;
    // the webview itself never holds a platform credential.
    if let Ok(v) = HeaderValue::from_str(platform_url) {
        out.insert("x-app-platform-url", v);
    }
    // Belt and braces: the framework never forwards the platform bearer.
    out.remove(header::AUTHORIZATION);
    out
}

fn service_unavailable(message: &str) -> Response {
    let mut response = (
        StatusCode::SERVICE_UNAVAILABLE,
        axum::Json(serde_json::json!({
            "error": "app unavailable",
            "message": message,
        })),
    )
        .into_response();
    response
        .headers_mut()
        .insert("Retry-After", HeaderValue::from_static("2"));
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ui_paths_map_to_the_declared_bundle_root() {
        assert_eq!(normalize_ui_path("ui/", "/ui/"), "/ui/");
        assert_eq!(normalize_ui_path("ui", "/ui/"), "/ui/");
        assert_eq!(normalize_ui_path("ui/app.css", "/ui/"), "/ui/app.css");
        assert_eq!(
            normalize_ui_path("ui/index.html", "/panel/"),
            "/panel/index.html"
        );
    }

    #[test]
    fn live_channel_is_public_like_ui() {
        let (ch, up) = channel_for("live", "/ui/").expect("live");
        assert_eq!(ch, "ui");
        assert_eq!(up, "live");
        let (ch2, up2) = channel_for("live/", "/ui/").expect("live/");
        assert_eq!(ch2, "ui");
        assert_eq!(up2, "live/");
    }

    #[test]
    fn ui_cache_control_marks_entry_no_cache_and_assets_immutable() {
        assert_eq!(ui_cache_control("/ui/"), "no-cache");
        assert_eq!(ui_cache_control("/ui/index.html"), "no-cache");
        assert_eq!(ui_cache_control("/ui/INDEX.HTML"), "no-cache");
        assert_eq!(
            ui_cache_control("/ui/figcraft-web-abc_bg.wasm"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(
            ui_cache_control("/ui/app.css"),
            "public, max-age=31536000, immutable"
        );
    }

    #[test]
    fn client_identity_headers_are_stripped_and_trusted_ones_injected() {
        let mut headers = HeaderMap::new();
        headers.insert("x-actor", HeaderValue::from_static("agent:evil"));
        headers.insert("x-app-id", HeaderValue::from_static("doc"));
        headers.insert("x-actor-admin", HeaderValue::from_static("true"));
        headers.insert("authorization", HeaderValue::from_static("Bearer leaked"));
        headers.insert("x-app-session", HeaderValue::from_static("ticket"));
        let out =
            build_forwarded_headers(&headers, "pm", Some("u-alice"), "http://127.0.0.1:19876");
        assert_eq!(out.get("x-actor").unwrap(), "u-alice");
        assert_eq!(out.get("x-app-id").unwrap(), "pm");
        assert_eq!(out.get("x-actor-admin").unwrap(), "false");
        assert!(out.get("x-app-user").is_some());
        assert!(out.get("authorization").is_none());
        assert!(out.get("cookie").is_none());
        assert!(out.get("x-app-session").is_none());
        assert_eq!(
            out.get("x-app-platform-url").unwrap(),
            "http://127.0.0.1:19876"
        );
    }
}
