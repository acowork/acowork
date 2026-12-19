//! HTTP over a node tunnel session (ADR-134 §5.4).
//!
//! The Gateway speaks HTTP/1.1 with **hyper** on a yamux stream — the tunnel
//! carries bytes, the HTTP client carries HTTP. Nothing here parses a status
//! line by hand: chunked responses, `304`/`204`/`HEAD`, trailers and streaming
//! bodies are hyper's contract, and connection reuse is
//! [`super::http_pool::HttpPool`]'s.

use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use http_body_util::Full;
use hyper::Request;
use reqwest::Method;

use super::registry::SharedNodeTunnelRegistry;

/// Forward one HTTP request through the node's tunnel to its loopback
/// `:19900` reverse proxy. The request body is still fully buffered (the
/// callers hand us `&[u8]`); the **response** body streams.
pub async fn proxy_http_via_tunnel(
    registry: &SharedNodeTunnelRegistry,
    node_id: &str,
    method: &Method,
    path_and_query: &str,
    headers: &HeaderMap,
    body: Option<&[u8]>,
) -> Result<Response, String> {
    let session = registry
        .session(node_id)
        .ok_or_else(|| format!("node-tunnel: no live session for {node_id}"))?;
    session
        .http()
        .send(&session, || {
            build_request(method, path_and_query, headers, body)
        })
        .await
}

/// Translate the outbound half of a proxied request into a hyper request.
///
/// `Host` is the tunnel's own loopback view of the Node — the request line
/// the Node's reverse proxy sees is origin-form, so the authority carries no
/// routing meaning here (the Node keys off the path).
fn build_request(
    method: &Method,
    path_and_query: &str,
    headers: &HeaderMap,
    body: Option<&[u8]>,
) -> Result<Request<Full<Bytes>>, String> {
    let mut builder = Request::builder()
        .method(method.clone())
        .uri(path_and_query);
    for (name, value) in headers.iter() {
        // Hop-by-hop headers describe the Gateway↔caller hop only, and the
        // framing headers are recomputed from the body we actually send.
        if is_hop_by_hop(name)
            || name == axum::http::header::HOST
            || name == axum::http::header::CONTENT_LENGTH
        {
            continue;
        }
        builder = builder.header(name, value);
    }
    builder = builder.header(axum::http::header::HOST, "127.0.0.1");

    let payload = Bytes::copy_from_slice(body.unwrap_or(&[]));
    builder
        .body(Full::new(payload))
        .map_err(|e| format!("building tunnel HTTP request: {e}"))
}

fn is_hop_by_hop(name: &axum::http::HeaderName) -> bool {
    matches!(
        name.as_str(),
        "connection"
            | "keep-alive"
            | "proxy-authenticate"
            | "proxy-authorization"
            | "te"
            | "trailers"
            | "transfer-encoding"
            | "upgrade"
    )
}

/// Convenience: is the node's tunnel currently live?
pub fn tunnel_online(registry: &Option<SharedNodeTunnelRegistry>, node_id: &str) -> bool {
    registry
        .as_ref()
        .is_some_and(|r| r.is_online(node_id))
}

/// Build an error response for a tunnel proxy failure.
pub fn tunnel_error_response(detail: String) -> Response {
    (
        StatusCode::BAD_GATEWAY,
        axum::Json(serde_json::json!({
            "error": "Failed to proxy via node tunnel",
            "detail": detail,
        })),
    )
        .into_response()
}
