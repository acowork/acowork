//! ADR-091 §5.5/§5.7: Gateway-side reverse proxy for the Node's LSP registry API.
//!
//! `/api/nodes/{node_id}/lsp-admin/{*tail}` → Node `http://{http_endpoint}/lsp/{tail}`.
//!
//! Deliberately a second route next to the ADR-089 relay passthrough
//! (`/api/nodes/{id}/lsp/*`), for the two reasons the ADR records:
//!
//! 1. **Different tier.** The passthrough is read-only tooling traffic and
//!    needs `can_view`; this surface creates and deletes registry entries and
//!    runs install scripts, so every method that is not a read needs
//!    `can_manage` (D14).
//! 2. **Different readiness.** The passthrough requires the relay to be up
//!    (`lsp_endpoint`); the registry API has to work precisely when it is not
//!    — a missing or misconfigured language server is what brought the user to
//!    this screen. Only `online` + `http_endpoint` are required here (§5.5).
//!
//! Permission is decided here, not on the Node: the Node holds one credential
//! (its node token) and has no notion of a caller identity, so it cannot tell
//! a viewer from a manager (§5.7). The node token is injected on the forwarded
//! request and stays the Node's only auth boundary.
//!
//! There is no WebSocket branch — the registry surface is plain HTTP, so this
//! handler is a buffered forward in both directions.

use axum::body::Body;
use axum::extract::{Extension, Path, RawQuery, State};
use axum::http::{HeaderMap, HeaderName, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::any;
use axum::{Json, Router};
use reqwest::header::HeaderValue;

use crate::http::auth_middleware::AuthContext;
use crate::http::nodes_api::node_owner_rec;
use crate::http::proxy::is_hop_by_hop_header;
use crate::http::routes::{ApiError, AppState};
use crate::service::node_transport::{
    DEFAULT_CALL_TIMEOUT, NodeAnswer, NodeRequest, NodeTransportError, REASON_NODE_OFFLINE,
};
use crate::startup::ownership::{self, OwnerRecord};

pub fn lsp_admin_routes() -> Router<AppState> {
    Router::new().route("/api/nodes/{id}/lsp-admin/{*tail}", any(proxy_lsp_admin))
}

/// Ownership tier a registry call needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tier {
    /// Reveals node state (server list, install state, script text).
    View,
    /// Changes node state, or runs a script on it.
    Manage,
}

/// Reads are `GET`/`HEAD`; everything else mutates the registry or executes a
/// script (D14: custom create / `PUT` / `DELETE` / `install` are the manage
/// set).
fn required_tier(method: &Method) -> Tier {
    match *method {
        Method::GET | Method::HEAD => Tier::View,
        _ => Tier::Manage,
    }
}

/// Why a request was refused before it reached the Node.
#[derive(Debug, PartialEq, Eq)]
enum Rejection {
    /// Unknown node, or one whose visibility excludes the caller — rendered as
    /// 404 so the two are indistinguishable (no existence leak, same rule as
    /// the ADR-089 passthrough).
    Invisible,
    /// Visible but not manageable — the caller may still read the list, so
    /// this is a real 403 with an actionable message.
    Forbidden,
}

/// Decide the gate from a caller context and the node's ownership row.
///
/// `auth == None` is Local mode / machine actor: ADR-087 D8 gives the single
/// local user full manage rights, so nothing here is refused.
///
/// Split out from [`gate`] so the tier matrix is assertable without an
/// `AppState` and a node registry.
fn decide(
    tier: Tier,
    auth: Option<&AuthContext>,
    rec: Option<&OwnerRecord>,
) -> Result<(), Rejection> {
    let Some(ctx) = auth else {
        return Ok(());
    };
    if !ownership::can_view(rec, &ctx.user_id, ctx.is_admin()) {
        return Err(Rejection::Invisible);
    }
    if tier == Tier::Manage && !ownership::can_manage(rec, &ctx.user_id, ctx.is_admin()) {
        return Err(Rejection::Forbidden);
    }
    Ok(())
}

fn rejection_response(rejection: Rejection, node_id: &str) -> Response {
    match rejection {
        Rejection::Invisible => ApiError::not_found("node not found").into_response(),
        Rejection::Forbidden => (
            StatusCode::FORBIDDEN,
            Json(serde_json::json!({
                "error": format!("managing LSP servers on node {node_id} requires owner or admin rights"),
                "code": "forbidden",
            })),
        )
            .into_response(),
    }
}

/// Node-state failures on the way to the registry (ADR-089 D4 vocabulary,
/// minus `relay_not_ready`: registry traffic does not need a live relay).
#[derive(Debug)]
enum Unavailable {
    Offline,
    NoEndpoint,
    NotEnrolled,
}

fn unavailable_response(failure: Unavailable) -> Response {
    let (message, code) = match failure {
        Unavailable::Offline => ("node is offline", "node_offline"),
        Unavailable::NoEndpoint => (
            "node has not reported an HTTP endpoint",
            "node_endpoint_missing",
        ),
        Unavailable::NotEnrolled => (
            "node is not enrolled; cannot authenticate to its proxy",
            "node_not_enrolled",
        ),
    };
    (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(serde_json::json!({ "error": message, "code": code })),
    )
        .into_response()
}

#[allow(clippy::too_many_arguments)] // axum handler: extractor list, not an API
pub async fn proxy_lsp_admin(
    State(state): State<AppState>,
    Path((node_id, tail)): Path<(String, String)>,
    method: Method,
    headers: HeaderMap,
    RawQuery(query): RawQuery,
    auth: Option<Extension<AuthContext>>,
    body: axum::body::Bytes,
) -> Response {
    let tier = required_tier(&method);

    // Ownership row + node record: one registry read each, both needed before
    // any forwarding decision.
    let rec = node_owner_rec(&state, &node_id);
    if let Err(rejection) = decide(tier, auth.as_ref().map(|e| &e.0), rec.as_ref()) {
        tracing::warn!(node_id = %node_id, method = %method, ?tier, "Refused LSP registry admin call");
        return rejection_response(rejection, &node_id);
    }

    // ADR-134 §5.6: the route, the credential and the reachability verdict
    // belong to the transport seam. Re-deriving them here (online, advertise,
    // tunnel, token) is the per-call-site duplication that made relay-mode
    // nodes fail one path at a time. What stays here is this handler's own
    // wire contract: which refusal shape the LSP panel renders.
    let path = lsp_path(&tail, query.as_deref());
    let request = NodeRequest::new(method, &path)
        .headers(forwardable_headers(&headers))
        .bytes(body.as_ref())
        // An install pulls a language server; the node may legitimately
        // spend minutes on it. Every other registry call keeps the seam's
        // default budget.
        .timeout(if is_long_running(&tail) {
            None
        } else {
            Some(DEFAULT_CALL_TIMEOUT)
        });

    let Ok(transport) = state.node_transport() else {
        return ApiError::service_unavailable("Node transport not initialized").into_response();
    };
    let answer = match transport.call(&node_id, request).await {
        Ok(answer) => answer,
        Err(e) => return registry_refusal(e, &node_id),
    };

    passthrough(answer)
}

/// The node's own contract (`/lsp/{tail}`, no `/api` prefix — §5.5), with
/// the query string appended verbatim.
fn lsp_path(tail: &str, query: Option<&str>) -> String {
    let mut path = format!("/lsp/{tail}");
    if let Some(q) = query.filter(|q| !q.is_empty()) {
        path.push('?');
        path.push_str(q);
    }
    path
}

/// Whether the node owns the clock on this call (install / uninstall pull
/// or delete a language server).
fn is_long_running(tail: &str) -> bool {
    tail.ends_with("/install") || tail.ends_with("/uninstall")
}

/// The caller's headers minus the hop-by-hop ones — those belong to the
/// Gateway↔Desktop hop, not to the Gateway↔Node one.
fn forwardable_headers(headers: &HeaderMap) -> HeaderMap {
    let mut forwarded = HeaderMap::new();
    for (name, value) in headers.iter() {
        if !is_hop_by_hop_header(name) {
            forwarded.insert(name.clone(), value.clone());
        }
    }
    forwarded
}

/// Hand the node's answer over verbatim — status, headers, bytes. The
/// registry's JSON is the panel's contract; rewriting it here (or dropping
/// its `Content-Type`) makes the UI guess.
fn passthrough(answer: NodeAnswer) -> Response {
    let mut builder = Response::builder().status(answer.status);
    let out = builder
        .headers_mut()
        .expect("builder with a status is infallible");
    for (name, value) in &answer.headers {
        if !is_hop_by_hop_header(name) {
            out.insert(name.clone(), value.clone());
        }
    }
    builder
        .body(Body::from(answer.body))
        .unwrap_or_else(|_| {
            (
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to build LSP registry proxy response",
            )
                .into_response()
        })
}

/// A seam failure in this handler's vocabulary.
fn registry_refusal(e: NodeTransportError, node_id: &str) -> Response {
    tracing::warn!(node_id = %node_id, error = %e, "Failed to proxy to node LSP registry");
    match e {
        // Indistinguishable from a node the caller may not see (ADR-087 D6).
        NodeTransportError::Unknown(_) => rejection_response(Rejection::Invisible, node_id),
        NodeTransportError::Unavailable { reason, .. } if reason == REASON_NODE_OFFLINE => {
            unavailable_response(Unavailable::Offline)
        }
        NodeTransportError::NotEnrolled(_) => unavailable_response(Unavailable::NotEnrolled),
        NodeTransportError::Unavailable { .. } => unavailable_response(Unavailable::NoEndpoint),
        NodeTransportError::Unreachable { .. } | NodeTransportError::Unreadable(_) => {
            node_unreachable_response(&e.to_string())
        }
    }
}

/// A node that is not listening is a 502 with the gateway as origin — the
/// UI must be able to tell "your node is gone" from "the registry says no".
fn node_unreachable_response(detail: &str) -> Response {
    (
        StatusCode::BAD_GATEWAY,
        [(
            HeaderName::from_static("x-error-origin"),
            HeaderValue::from_static("gateway"),
        )],
        Json(serde_json::json!({
            "error": "failed to connect to the node LSP registry API",
            "code": "node_unreachable",
            "detail": detail,
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use acowork_core::account::Role;
    use ownership::OwnerRecord;

    fn ctx(user_id: &str, role: Role) -> AuthContext {
        AuthContext {
            user_id: user_id.to_string(),
            role,
            as_user: None,
        }
    }

    /// A private node owned by `alice`.
    fn private_node() -> OwnerRecord {
        OwnerRecord::new(Some("alice".to_string()))
    }

    /// A node whose metadata is public to every logged-in user (ADR-087 D6:
    /// that widens *view* only).
    fn public_node() -> OwnerRecord {
        OwnerRecord {
            visibility: ownership::Visibility::Public,
            ..OwnerRecord::new(Some("alice".to_string()))
        }
    }

    #[test]
    fn only_reads_are_view_tier() {
        assert_eq!(required_tier(&Method::GET), Tier::View);
        assert_eq!(required_tier(&Method::HEAD), Tier::View);
        // Install is a POST and must not slip through as a read.
        for write in [Method::POST, Method::PUT, Method::DELETE, Method::PATCH] {
            assert_eq!(required_tier(&write), Tier::Manage, "{write}");
        }
    }

    /// §5.7: the gate must be the ADR-087 matrix, not a coarse "logged in".
    #[test]
    fn gate_matrix_for_a_private_node() {
        let rec = private_node();

        // Owner: reads and writes.
        assert!(decide(Tier::View, Some(&ctx("alice", Role::User)), Some(&rec)).is_ok());
        assert!(decide(Tier::Manage, Some(&ctx("alice", Role::User)), Some(&rec)).is_ok());

        // Stranger: neither — a private node's registry is not readable.
        assert_eq!(
            decide(Tier::View, Some(&ctx("bob", Role::User)), Some(&rec)),
            Err(Rejection::Invisible)
        );
        assert_eq!(
            decide(Tier::Manage, Some(&ctx("bob", Role::User)), Some(&rec)),
            Err(Rejection::Invisible)
        );

        // Admin sees everything (ADR-087 D7: that is how an unclaimed node is
        // found and claimed).
        assert!(decide(Tier::Manage, Some(&ctx("carol", Role::Admin)), Some(&rec)).is_ok());

        // Local mode / machine actor: no ownership layer (ADR-087 D8).
        assert!(decide(Tier::Manage, None, None).is_ok());
    }

    /// A guest may use a node's tooling but must not reshape it — the
    /// distinction the two tiers exist for (ADR-087 D9).
    #[test]
    fn a_public_or_guest_node_is_readable_but_not_writable() {
        let rec = public_node();
        let stranger = ctx("bob", Role::User);
        assert!(decide(Tier::View, Some(&stranger), Some(&rec)).is_ok());
        assert_eq!(
            decide(Tier::Manage, Some(&stranger), Some(&rec)),
            Err(Rejection::Forbidden)
        );

        let guest_rec = OwnerRecord {
            guests: vec!["bob".to_string()],
            ..OwnerRecord::new(Some("alice".to_string()))
        };
        assert!(decide(Tier::View, Some(&stranger), Some(&guest_rec)).is_ok());
        assert_eq!(
            decide(Tier::Manage, Some(&stranger), Some(&guest_rec)),
            Err(Rejection::Forbidden)
        );
    }

    /// No ownership row (a node enrolled before ADR-087) is ownerless, which
    /// D7 makes admin-only at every tier — fail-closed, not readable.
    #[test]
    fn an_ownerless_node_is_admin_only() {
        assert_eq!(
            decide(Tier::View, Some(&ctx("bob", Role::User)), None),
            Err(Rejection::Invisible)
        );
        assert_eq!(
            decide(Tier::Manage, Some(&ctx("bob", Role::User)), None),
            Err(Rejection::Invisible)
        );
        assert!(decide(Tier::Manage, Some(&ctx("admin", Role::Admin)), None).is_ok());
    }

    /// The path is the Node's own contract (`/lsp/...`, no `/api` prefix —
    /// §5.5), so the tail must be forwarded verbatim, query and body
    /// included.
    #[test]
    fn forwards_the_tail_and_query_to_the_node_route() {
        assert_eq!(
            lsp_path("servers/rust/install", Some("dry=true")),
            "/lsp/servers/rust/install?dry=true"
        );
        // No query → no dangling `?`.
        assert_eq!(lsp_path("servers", None), "/lsp/servers");
        assert_eq!(lsp_path("servers", Some("")), "/lsp/servers");
    }

    /// Hop-by-hop headers belong to the Gateway↔Desktop hop and must not
    /// travel to the Node.
    #[test]
    fn hop_by_hop_headers_are_not_forwarded() {
        let mut headers = HeaderMap::new();
        headers.insert("connection", HeaderValue::from_static("keep-alive"));
        headers.insert("x-acowork-node-token", HeaderValue::from_static("tok"));
        let forwarded = forwardable_headers(&headers);
        assert!(!forwarded.contains_key("connection"));
        assert_eq!(
            forwarded
                .get("x-acowork-node-token")
                .and_then(|v| v.to_str().ok()),
            Some("tok")
        );
    }

    /// A node that is not listening is a 502 with the gateway as origin — the
    /// UI must be able to tell "your node is gone" from "the registry says no".
    #[test]
    fn an_unreachable_node_is_a_bad_gateway() {
        let resp = node_unreachable_response("connection refused");
        assert_eq!(resp.status(), StatusCode::BAD_GATEWAY);
        assert_eq!(
            resp.headers()
                .get("x-error-origin")
                .and_then(|v| v.to_str().ok()),
            Some("gateway")
        );
    }
}
