//! Admin-only *write* gate for the Gateway-global settings surface.
//!
//! The settings a deployment shares — the Gateway config itself, provider
//! definitions and their API keys, the embedding model/provider selection,
//! the MCP catalog, the cross-provider fallback chain, the cache, the vault
//! lock — are not owned by any account, so `permission_middleware` classifies
//! their routes `Target::None` and waves every authenticated caller through.
//! One write there changes the deployment for every account on it, and
//! several of them (a provider base URL, an MCP server entry, a model
//! download) are a place to put a credential or a program. That is the same
//! authority `Tier::Admin` already carries elsewhere (ADR-087), applied to
//! the routes the ownership ACL never sees.
//!
//! Reads stay open: a plain user may look at the global configuration — the
//! Desktop renders those tabs read-only — they just may not change it.
//!
//! **No loopback exception.** The peer address is never consulted here. A
//! Gateway on `127.0.0.1` still serves every account on that machine, and
//! `role = user` on the administrator's own desktop is the ordinary case, not
//! an attack. The one place loopback *is* a trust signal is the first-boot
//! setup call (ADR-114, `restricted_mode.rs`) — before any account exists.
//!
//! Placement: inside `auth_middleware` (it reads the `AuthContext` that gate
//! injects) and outside every route, so a new settings handler cannot be
//! added without passing it.

use axum::{
    extract::Request,
    http::{Method, StatusCode},
    middleware::Next,
    response::{IntoResponse, Json, Response},
};
use serde_json::json;

use crate::http::auth_middleware::AuthContext;

/// Route prefixes whose **mutations** are deployment-wide.
///
/// A prefix matches itself or a `/`-delimited child — never a sibling that
/// merely shares the characters (`/api/config` does not match
/// `/api/configuration`).
const ADMIN_WRITE_PREFIXES: &[&str] = &[
    "/api/config",              // log level, upload cap, deployment mode
    "/api/logs",                // deleting the Gateway's log files
    "/api/relay",               // relay tunnel enable / disable
    // `/api/providers` is deliberately NOT here any more: its handlers own
    // the rule per row/key — 公共 rows and keys stay administrator-only,
    // while an ordinary account may manage the keys and custom provider
    // rows it owns (see `provider_api::Caller`). A blanket gate here would
    // have to reject those legal user writes.
    "/api/models",              // model catalog and per-provider model list
    "/api/embedding-models",    // download / select / delete embedding models
    "/api/embedding-providers", // embedding provider and its API key
    "/api/mcp-catalog",         // MCP server definitions
    "/api/settings",            // cross-provider fallback chain
    "/api/cache",               // global cache cleanup
    "/api/vault",               // lock / unlock: one keystore, every account
    // Replacing THIS host's binaries is deployment-wide. The node-scoped
    // sibling (`/api/updates/nodes/{id}/apply`) is not on this list on
    // purpose: it is one machine's upgrade, so it is authorized by that
    // node's manage list in the handler (ADR-087 D4), the same rule that
    // governs renaming the node or installing an agent onto it.
    "/api/updates/apply",
];

/// Whether `method` + `path` is a mutation of deployment-global settings.
fn is_admin_write(method: &Method, path: &str) -> bool {
    if matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS) {
        return false;
    }
    ADMIN_WRITE_PREFIXES.iter().any(|prefix| {
        path.strip_prefix(prefix)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
    })
}

pub async fn admin_write_gate(req: Request, next: Next) -> Response {
    if !is_admin_write(req.method(), req.uri().path()) {
        return next.run(req).await;
    }
    // No injected identity = a machine actor (node token / internal service
    // token) or a path the auth gate already answered. Same rule as
    // `permission_middleware`: pass through — per-route credential checks
    // still apply.
    let allowed = match req.extensions().get::<AuthContext>() {
        None => true,
        // An `as_user` request is the impersonated account talking: it never
        // carries admin authority (ADR-076 §决策 4 — view-as is read-only).
        Some(ctx) => ctx.is_admin() && ctx.as_user.is_none(),
    };
    if allowed {
        return next.run(req).await;
    }
    (
        StatusCode::FORBIDDEN,
        Json(json!({
            "error": "forbidden",
            "code": "admin_required",
            "message": "changing global settings requires an administrator account",
        })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{Router, body::Body, http::Request as HttpRequest, routing::any};
    use tower::ServiceExt;

    use acowork_core::account::Role;

    async fn reached() -> &'static str {
        "ok"
    }

    fn app() -> Router {
        Router::new()
            .route("/api/config", any(reached))
            .route("/api/providers/{provider}", any(reached))
            .route("/api/configuration", any(reached))
            .layer(axum::middleware::from_fn(admin_write_gate))
    }

    fn ctx(user: &str, role: Role, as_user: Option<&str>) -> AuthContext {
        AuthContext {
            user_id: user.to_string(),
            role,
            as_user: as_user.map(str::to_string),
        }
    }

    async fn call(method: &str, path: &str, who: AuthContext) -> StatusCode {
        let mut req = HttpRequest::builder()
            .method(method)
            .uri(path)
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert(who);
        app().oneshot(req).await.unwrap().status()
    }

    #[tokio::test]
    async fn a_plain_user_reads_global_settings_but_cannot_write_them() {
        let user = || ctx("bob", Role::User, None);
        assert_eq!(call("GET", "/api/config", user()).await, StatusCode::OK);
        assert_eq!(
            call("PUT", "/api/config", user()).await,
            StatusCode::FORBIDDEN,
            "log level / upload cap / deployment mode are deployment-wide"
        );
        assert_eq!(
            call("POST", "/api/providers/acme", user()).await,
            StatusCode::OK,
            "provider writes are no longer blanket-admin: provider_api owns the \
             per-row/per-key rule (公共 = admin, private = owner)"
        );
    }

    #[tokio::test]
    async fn an_admin_may_write() {
        let admin = || ctx("root", Role::Admin, None);
        assert_eq!(call("PUT", "/api/config", admin()).await, StatusCode::OK);
        assert_eq!(
            call("POST", "/api/providers/acme", admin()).await,
            StatusCode::OK
        );
    }

    #[tokio::test]
    async fn view_as_never_carries_admin_write_authority() {
        assert_eq!(
            call("PUT", "/api/config", ctx("root", Role::Admin, Some("bob"))).await,
            StatusCode::FORBIDDEN,
            "impersonation is read-only"
        );
    }

    #[tokio::test]
    async fn a_machine_actor_without_an_account_passes_through() {
        let mut req = HttpRequest::builder()
            .method("PUT")
            .uri("/api/config")
            .body(Body::empty())
            .unwrap();
        req.extensions_mut().insert("no-context-marker");
        assert_eq!(app().oneshot(req).await.unwrap().status(), StatusCode::OK);
    }

    #[test]
    fn providers_are_no_longer_gated_here() {
        assert!(!is_admin_write(&Method::POST, "/api/providers"));
        assert!(!is_admin_write(&Method::PUT, "/api/providers/openai"));
        assert!(!is_admin_write(
            &Method::DELETE,
            "/api/providers/openai/keys/abc"
        ));
    }

    #[test]
    fn the_prefix_match_is_segment_delimited() {
        assert!(is_admin_write(&Method::PUT, "/api/config"));
        assert!(is_admin_write(&Method::DELETE, "/api/logs"));
        assert!(is_admin_write(&Method::POST, "/api/relay/enable"));
        assert!(!is_admin_write(&Method::PUT, "/api/configuration"));
        assert!(!is_admin_write(&Method::GET, "/api/config"));
        // Per-account surfaces are not on the list and must stay untouched.
        assert!(!is_admin_write(&Method::PUT, "/api/user/profile"));
        // Replacing this host's binaries is a deployment-wide write; reading
        // the update status is not, and a single node's upgrade belongs to
        // that node's own manage list — not to this gate.
        assert!(is_admin_write(&Method::POST, "/api/updates/apply"));
        assert!(!is_admin_write(
            &Method::POST,
            "/api/updates/nodes/abc/apply"
        ));
        assert!(!is_admin_write(&Method::GET, "/api/updates"));
    }
}
