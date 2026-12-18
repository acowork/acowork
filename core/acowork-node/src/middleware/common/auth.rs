//! Node token authentication middleware (ADR-055 Phase 5a §6.8).
//!
//! # Why a layer and not a per-handler call
//!
//! Every route exposed on the node HTTP listener (`:19900`, `proxy_bind`
//! defaults to `0.0.0.0`) is an auth boundary: inbound requests MUST
//! present the Gateway-issued `node_token` in `X-ACowork-Node-Token`.
//! That policy used to live in a helper each handler had to remember to
//! call — and two routers (`fs_browse`, `storage_api`) never called it,
//! so the whole-disk directory listing and the cache cleanup were
//! reachable by anyone who could open the port. A route that forgets the
//! call is a hole; a layer that guards the router cannot be forgotten.
//!
//! [`guard`] is therefore applied by every `router()` constructor. The
//! only exempt path is `/health` ([`PUBLIC_PATHS`]): the LSP relay's
//! self-exit watchdog and the node's own HTTP watchdog probe it, and
//! neither can present a token.
//!
//! **Fail closed.** A node without a token has not enrolled, and the
//! Gateway cannot address it (it learns the endpoint from the enrollment
//! handshake), so no legitimate caller exists.

use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{HeaderName, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Router;
use tokio::sync::RwLock;

use crate::model::identity::NodeIdentity;

/// The header the Gateway injects on every node-scoped request.
pub const NODE_TOKEN_HEADER: &str = "X-ACowork-Node-Token";

/// Paths that stay unauthenticated — see the module docs.
pub const PUBLIC_PATHS: &[&str] = &["/health"];

/// The live identity handle the middleware reads `node_token` from.
pub type SharedIdentity = Arc<RwLock<NodeIdentity>>;

/// Wrap `router` with the node-token gate.
///
/// Every `router()` in this crate ends with this call; a new route added
/// to a guarded router is guarded by construction.
pub fn guard(router: Router, identity: SharedIdentity) -> Router {
    router.layer(axum::middleware::from_fn_with_state(
        identity,
        require_node_token,
    ))
}

/// Axum middleware: refuse any request that does not present the node token.
async fn require_node_token(
    State(identity): State<SharedIdentity>,
    request: Request,
    next: Next,
) -> Response {
    let path = request.uri().path().to_string();
    if PUBLIC_PATHS.contains(&path.as_str()) {
        return next.run(request).await;
    }

    let Some(expected) = identity.read().await.node_token.clone() else {
        tracing::warn!(
            path = %path,
            "Node rejected request: this node has not enrolled yet (no token)"
        );
        return forbidden(&path, "node has no enrollment token yet");
    };

    let provided = request
        .headers()
        .get(NODE_TOKEN_HEADER)
        .and_then(|value| value.to_str().ok());
    if provided.is_some_and(|provided| constant_time_eq(provided.as_bytes(), expected.as_bytes())) {
        return next.run(request).await;
    }

    tracing::warn!(
        path = %path,
        "Node rejected request: missing/invalid X-ACowork-Node-Token"
    );
    forbidden(&path, "invalid node token")
}

/// The `403` every auth failure answers with.
///
/// `id` carries the request path: the old per-handler form passed the
/// agent/instance id, which a router-level layer does not have. The
/// response shape (`error` + `id`, `x-error-origin: node`) is unchanged.
fn forbidden(id: &str, reason: &str) -> Response {
    (
        StatusCode::FORBIDDEN,
        [(
            HeaderName::from_static("x-error-origin"),
            HeaderValue::from_static("node"),
        )],
        axum::Json(serde_json::json!({
            "error": reason,
            "id": id,
        })),
    )
        .into_response()
}

/// Constant-time byte equality — same discipline as the Gateway's
/// `EnrollmentTokenStore::validate_token`: never leaks prefix/length
/// mismatch timing to a remote attacker probing the header value.
pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut result = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        result |= x ^ y;
    }
    result == 0
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::routing::get;
    use tower::ServiceExt;

    use crate::model::identity::EnrollmentState;

    fn identity(node_token: Option<&str>) -> SharedIdentity {
        Arc::new(RwLock::new(NodeIdentity {
            node_id: "0f0e0d0c-0b0a-4009-8007-060504030201".to_string(),
            node_name: "node-1".to_string(),
            node_token: node_token.map(str::to_string),
            gateway_addr: None,
            enrollment: EnrollmentState::Enrolled,
            created_at: chrono::Utc::now(),
            enrolled_at: None,
            device_seed: None,
        }))
    }

    fn app(node_token: Option<&str>) -> Router {
        let router = Router::new()
            .route("/health", get(|| async { "ok" }))
            .route("/private", get(|| async { "secret" }));
        guard(router, identity(node_token))
    }

    fn request(uri: &str, token: Option<&str>) -> Request<Body> {
        let mut builder = axum::http::Request::builder().uri(uri).method("GET");
        if let Some(token) = token {
            builder = builder.header(NODE_TOKEN_HEADER, token);
        }
        builder.body(Body::empty()).unwrap()
    }

    #[test]
    fn constant_time_eq_matches_and_rejects() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"abcd"));
        assert!(!constant_time_eq(b"", b"x"));
    }

    #[tokio::test]
    async fn a_node_without_a_token_refuses_every_private_route() {
        let resp = app(None)
            .oneshot(request("/private", Some("anything")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn a_missing_or_wrong_token_is_refused() {
        for token in [None, Some("wrong-token")] {
            let resp = app(Some("secret-token"))
                .oneshot(request("/private", token))
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::FORBIDDEN);
            assert_eq!(
                resp.headers().get("x-error-origin").unwrap(),
                HeaderValue::from_static("node")
            );
        }
    }

    #[tokio::test]
    async fn the_matching_token_reaches_the_handler() {
        let resp = app(Some("secret-token"))
            .oneshot(request("/private", Some("secret-token")))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    /// The relay / node watchdogs probe `/health` without a token; a gate
    /// that also covered it would make the node self-heal into a restart
    /// loop.
    #[tokio::test]
    async fn health_stays_public_even_without_a_token() {
        let resp = app(None).oneshot(request("/health", None)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }
}
