//! The one way the Gateway talks to a Node over HTTP (ADR-134).
//!
//! A node is reachable two ways: directly, at the `http_endpoint` it
//! advertises, or through its **node-tunnel** — the reverse tunnel the node
//! dials out through (ADR-134 §4). Which one applies is decided HERE, once,
//! so no caller can forget it.
//!
//! Forgetting it is exactly how the rename / fs-browse / cache-cleanup /
//! lsp-admin paths kept failing in relay mode: there the advertised address
//! is the node's private IP, which the Gateway host cannot dial, and the
//! only working route is the tunnel the node already established.
//!
//! Every caller goes through [`node_http_request`], which also attaches the
//! node token — node HTTP is fail-closed on it once the node is enrolled
//! (ADR-055 Phase 5a), so it is the credential, not a per-caller decision.

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode};

use crate::adapter::node_tunnel::{NodeDataPlane, resolve_data_plane};
use crate::http::routes::{ApiError, AppState};

/// A node's answer, buffered.
///
/// Buffering is deliberate: the callers are control-plane calls (rename, a
/// directory listing, a cleanup report, an LSP registry call) whose answers
/// are small JSON documents. The streaming surfaces (agent proxy, shell) keep
/// their own paths.
#[derive(Debug)]
pub(crate) struct NodeHttpAnswer {
    pub(crate) status: StatusCode,
    pub(crate) body: Bytes,
}

impl NodeHttpAnswer {
    pub(crate) fn is_success(&self) -> bool {
        self.status.is_success()
    }

    /// The body as text (lossy — a node answer is never required to be
    /// valid UTF-8, and the callers surface it as an error message).
    pub(crate) fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).to_string()
    }

    pub(crate) fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T, ApiError> {
        serde_json::from_slice(&self.body)
            .map_err(|e| ApiError::internal(&format!("unreadable node answer: {e}")))
    }
}

/// The node's advertised HTTP endpoint, when it has one.
async fn node_advertise(state: &AppState, node_id: &str) -> Option<String> {
    let topo = state.node_topology.as_ref()?;
    let node = topo.get(node_id).await?;
    node.info
        .as_ref()
        .map(|i| i.http_endpoint.clone())
        .filter(|ep| !ep.is_empty())
}

/// The data plane for one node: tunnel, direct, or unavailable.
///
/// This is the single decision point. The agent proxy and the shell proxy
/// use it too, so "is this node reachable" has exactly one answer in the
/// Gateway.
pub(crate) async fn node_plane(state: &AppState, node_id: &str) -> NodeDataPlane {
    let is_local = crate::http::proxy::node_is_local(state, node_id).await;
    let advertise = node_advertise(state, node_id).await;
    resolve_data_plane(
        &state.node_tunnel_registry,
        node_id,
        is_local,
        advertise.as_deref(),
    )
}

/// One HTTP call to a node — through the tunnel when the node has one,
/// directly otherwise.
///
/// `path_and_query` is origin-form (`/node/name`, `/fs/browse?path=…`): the
/// node keys off the path, and the tunnel carries the request line as-is.
pub(crate) async fn node_http_request(
    state: &AppState,
    node_id: &str,
    method: Method,
    path_and_query: &str,
    mut headers: HeaderMap,
    body: Option<&[u8]>,
) -> Result<NodeHttpAnswer, ApiError> {
    // The node token IS the credential for node HTTP (ADR-055 Phase 5a) —
    // attached here so no caller can forget it.
    if let Some(token) = crate::http::proxy::node_token_for(state, node_id).await
        && let Ok(value) = HeaderValue::from_str(&token)
    {
        headers.insert(acowork_core::auth::NODE_TOKEN_HEADER, value);
    }

    match node_plane(state, node_id).await {
        NodeDataPlane::Tunnel => {
            let registry = state.node_tunnel_registry.as_ref().ok_or_else(|| {
                ApiError::service_unavailable(&format!(
                    "node '{node_id}' has no tunnel registry — cannot reach it"
                ))
            })?;
            let response =
                crate::adapter::node_tunnel::proxy_http_via_tunnel(
                    registry,
                    node_id,
                    &method,
                    path_and_query,
                    &headers,
                    body,
                )
                .await
                .map_err(|e| {
                    ApiError::service_unavailable(&format!(
                        "Failed to reach node '{node_id}': {e}"
                    ))
                })?;
            let (parts, body) = response.into_parts();
            let bytes = axum::body::to_bytes(body, 32 * 1024 * 1024)
                .await
                .map_err(|e| {
                    ApiError::service_unavailable(&format!(
                        "Failed to reach node '{node_id}': unreadable answer: {e}"
                    ))
                })?;
            Ok(NodeHttpAnswer {
                status: parts.status,
                body: bytes,
            })
        }
        NodeDataPlane::Unavailable { reason } => Err(ApiError::service_unavailable(&format!(
            "node '{node_id}' is unreachable: {reason}"
        ))),
        NodeDataPlane::Direct => {
            let endpoint = crate::http::proxy::node_http_endpoint(state, node_id).await?;
            node_http_direct(
                node_id,
                &endpoint,
                &method,
                path_and_query,
                &headers,
                body,
            )
            .await
        }
    }
}

/// One HTTP call to a node's advertised endpoint (the direct data plane).
///
/// Split out of [`node_http_request`] so the wire behaviour — path, query,
/// headers and body forwarded verbatim — is testable without a node
/// registry and a tunnel registry.
async fn node_http_direct(
    node_id: &str,
    endpoint: &str,
    method: &Method,
    path_and_query: &str,
    headers: &HeaderMap,
    body: Option<&[u8]>,
) -> Result<NodeHttpAnswer, ApiError> {
    let url = format!("{endpoint}{path_and_query}");
    let mut request = crate::http::proxy::runtime_http_client().request(method.clone(), &url);
    for (name, value) in headers.iter() {
        request = request.header(name, value);
    }
    if let Some(body) = body {
        request = request.body(body.to_vec());
    }
    let response = request.send().await.map_err(|e| {
        ApiError::service_unavailable(&format!(
            "Failed to reach node '{node_id}' at {url}: {e}"
        ))
    })?;
    let status = response.status();
    let bytes = response.bytes().await.unwrap_or_default();
    Ok(NodeHttpAnswer {
        status,
        body: bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The node's own route contract: the path, the query and the body
    /// arrive verbatim, and the node token rides along as the credential.
    #[tokio::test]
    async fn forwards_the_path_query_body_and_token_verbatim() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let node = tokio::spawn(async move {
            let app = axum::Router::new().route(
                "/lsp/servers/{name}/install",
                axum::routing::post(
                    |axum::extract::Path(name): axum::extract::Path<String>,
                     headers: HeaderMap,
                     axum::extract::RawQuery(q): axum::extract::RawQuery,
                     body: axum::body::Bytes| async move {
                        format!(
                            "{}|{}|{}|{}",
                            name,
                            headers
                                .get(acowork_core::auth::NODE_TOKEN_HEADER)
                                .and_then(|v| v.to_str().ok())
                                .unwrap_or("<missing>"),
                            q.unwrap_or_default(),
                            String::from_utf8_lossy(&body)
                        )
                    },
                ),
            );
            axum::serve(listener, app).await.unwrap();
        });

        let mut headers = HeaderMap::new();
        headers.insert(
            acowork_core::auth::NODE_TOKEN_HEADER,
            HeaderValue::from_static("tok"),
        );
        let answer = node_http_direct(
            "node-1",
            &format!("http://127.0.0.1:{port}"),
            &Method::POST,
            "/lsp/servers/rust/install?dry=true",
            &headers,
            Some(br#"{"yes":true}"#),
        )
        .await
        .expect("node answered");

        assert_eq!(answer.status, StatusCode::OK);
        assert_eq!(answer.text(), r#"rust|tok|dry=true|{"yes":true}"#);
        node.abort();
    }

    /// A node that is not listening is an error, not a silent empty answer —
    /// the callers turn it into a 502.
    #[tokio::test]
    async fn an_unreachable_node_is_an_error() {
        // Port 1: nothing accepts there.
        let err = node_http_direct(
            "node-1",
            "http://127.0.0.1:1",
            &Method::GET,
            "/servers",
            &HeaderMap::new(),
            None,
        )
        .await
        .expect_err("node is not listening");
        assert!(
            err.to_string().contains("node-1"),
            "the error must name the node: {err}"
        );
    }
}
