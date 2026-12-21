//! Authentication middleware (ADR-076 §决策 3, ADR-114).
//!
//! Every `/api/*` request must carry `Authorization: Bearer <access_token>`;
//! the verified identity is injected as [`AuthContext`] for downstream
//! handlers.
//!
//! ADR-114 removed the `local` short-circuit. There is no deployment mode
//! in which this middleware is a pass-through: the account system is always
//! present, so an unauthenticated caller is always unauthenticated. What
//! *does* vary is whether the account system has been initialised yet —
//! that is the first-boot gate's job (see [`crate::http::restricted_mode`]),
//! not this middleware's.
//!
//! It is layered *inside* CORS (so a 401 still carries
//! `Access-Control-Allow-Origin` and the browser can read the error) and
//! *outside* every route (so a new route cannot forget to opt in).

use axum::{
    extract::{Request, State},
    http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Json, Response},
};

use acowork_core::account::Role;
use acowork_core::auth::TokenKind;

use serde_json::json;

use crate::http::routes::AppState;
use crate::service::auth::token::now_unix;

/// The authenticated identity of a request (ADR-076 §决策 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthContext {
    pub user_id: String,
    pub role: Role,
    /// ADR-076 §决策 4: admin-only "view as user X" (read-only).
    pub as_user: Option<String>,
}

impl AuthContext {
    /// Whose data this request may touch.
    ///
    /// A plain user is always themselves — `as_user` is ignored unless it
    /// was granted as an admin, which is enforced at construction.
    pub fn effective_user_id(&self) -> &str {
        match (&self.as_user, self.is_admin()) {
            (Some(u), true) => u,
            _ => &self.user_id,
        }
    }

    pub fn is_admin(&self) -> bool {
        matches!(self.role, Role::Admin)
    }
}

/// Trusted-identity headers injected for the user service (ADR-084 §决策 7).
///
/// The wire contract lives in `acowork-core` so this side and the service
/// cannot drift apart.
pub use acowork_core::auth::{AUTH_AS_USER_HEADER, AUTH_ROLE_HEADER, AUTH_USER_HEADER};

/// The Gateway-owned session-scope header consumed by the Runtime
/// (ADR-076 §决策 4).
///
/// **The Gateway is its only trusted writer.** The reverse proxy forwards
/// every inbound header verbatim (`proxy_to_runtime_with_method`), so a
/// client-supplied `x-user-id` would otherwise reach the Runtime first and
/// claim someone else's sessions. The middleware therefore *removes* it on
/// every request and re-inserts the token-derived value only after the
/// caller has been authenticated.
pub const USER_SCOPE_HEADER: &str = "x-user-id";

/// The caller's Chat-session membership, injected alongside
/// [`USER_SCOPE_HEADER`] on agent-proxy requests (design 27 §8.2). Same
/// trust rule: the Runtime may only ever see the Gateway-derived value,
/// so a client-supplied copy is stripped before authentication.
pub const CHAT_SCOPE_HEADER: &str = "x-acowork-chat-scope";

/// The administrator's own uid, injected beside [`USER_SCOPE_HEADER`]
/// (ADR-076 §决策 4).
///
/// `x-user-id: *` says "unfiltered read", which is all the Runtime needs to
/// know for reading. It cannot say *who* the admin is, and since an
/// execution session may only be written by its initiator, an admin needs an
/// identity on the wire too. Present exactly when the caller is an
/// administrator acting as itself — an `as_user` request is a plain user and
/// carries the impersonated id in `x-user-id` only.
pub const ADMIN_SCOPE_HEADER: &str = "x-acowork-scope-admin";

/// Is `name` one of the headers that assert **who the caller is** — the family
/// whose only trusted writer is this module (ADR-076 §决策 4)?
///
/// Every reverse proxy in the Gateway forwards inbound headers, so every one of
/// them has to drop this family first: a client-supplied copy would reach the
/// downstream service as an identity the caller asserted about itself. Stated
/// as one predicate, beside the constants, for two reasons:
///
/// - a proxy says the *rule* ("identity headers never cross") instead of
///   enumerating constants, and cannot forget one;
/// - a new identity header is stripped everywhere by construction, because it
///   is added here and nowhere else.
///
/// The enumeration this replaced was already incomplete rather than wrong
/// (`mcp_proxy` stripped `x-auth-role` but forwarded the session-scope pair) —
/// which is the failure mode a per-site list always has. The ADR-076 red line
/// deliberately does **not** list this function's callers: this file is the one
/// place the constants may appear, and a proxy that merely asks "is this an
/// identity header?" is not a writer.
pub fn is_identity_assertion_header(name: &str) -> bool {
    // `HeaderName::as_str()` is lowercase-normalised, and every constant here
    // is lowercase, so exact matching is also the case-insensitive answer.
    matches!(
        name,
        USER_SCOPE_HEADER
            | ADMIN_SCOPE_HEADER
            | CHAT_SCOPE_HEADER
            | acowork_core::auth::AUTH_USER_HEADER
            | acowork_core::auth::AUTH_ROLE_HEADER
            | acowork_core::auth::AUTH_AS_USER_HEADER
    )
}

/// Scope value meaning "no filtering" — the administrator view.
pub const SCOPE_ALL: &str = "*";

/// ADR-076 §决策 10: the trusted REST actor forwarded to PM / Doc.
///
/// This is the authenticated identity ([`AuthContext::effective_user_id`]).
/// The `human` fallback covers the two cases in which a request reaches a
/// proxy path *without* an identity: the internal-service-token branch and
/// the node-token branch, both of which are machine callers rather than
/// users. It is not a "local mode" leftover (ADR-114 removed that mode).
pub const LOCAL_HUMAN_ACTOR: &str = "human";

/// Resolve the REST actor to inject on the PM / Doc reverse-proxy paths.
pub fn trusted_rest_actor(auth: Option<&AuthContext>) -> String {
    auth.map(|c| c.effective_user_id().to_string())
        .unwrap_or_else(|| LOCAL_HUMAN_ACTOR.to_string())
}

/// Derive the Runtime-side session scope from an authenticated identity.
///
/// A plain user is always themselves; `as_user` applies only to an
/// administrator (already enforced at `AuthContext` construction).
fn scope_value(ctx: &AuthContext) -> String {
    match (ctx.as_user.as_deref(), ctx.is_admin()) {
        (Some(u), true) => u.to_string(),
        (_, true) => SCOPE_ALL.to_string(),
        _ => ctx.user_id.clone(),
    }
}

/// The Gateway's own trusted writer for the Runtime-side scope headers —
/// the same pair `auth_middleware` injects on proxy requests.
///
/// Out-of-band Gateway→Runtime calls (design 27 §5.5.4 card answers) must
/// carry them too, but the identity-injection red line (ADR-076 §决策 3/4)
/// allows exactly two writers of the header family. This function lives
/// beside the constants so the derivation stays single-sourced: a route
/// importing `USER_SCOPE_HEADER` directly is a lint failure; a route
/// calling this keeps the "derived from the verified token" property.
pub fn runtime_scope_headers(scope: &str, admin_uid: Option<&str>, chats: &[String]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    if let Ok(v) = HeaderValue::from_str(scope) {
        headers.insert(HeaderName::from_static(USER_SCOPE_HEADER), v);
    }
    // An unfiltered scope without its admin identity would read as a
    // local-mode caller, which is writable everywhere — so the pair travels
    // together or not at all.
    if scope == SCOPE_ALL
        && let Some(uid) = admin_uid
        && let Ok(v) = HeaderValue::from_str(uid)
    {
        headers.insert(HeaderName::from_static(ADMIN_SCOPE_HEADER), v);
    }
    // Mirror the proxy's membership injection: the Runtime authorizes
    // `Members`-visible sessions (card answers resolve the bound
    // execution session) against this set. An empty set is a valid
    // "no membership" header — fail closed, never a bypass.
    if let Ok(v) = HeaderValue::from_str(&chats.join(",")) {
        headers.insert(HeaderName::from_static(CHAT_SCOPE_HEADER), v);
    }
    headers
}

/// Whether an `as_user` value is safe to put in an HTTP header.
///
/// Header values reject control characters, and a value that fails to
/// build must never degrade into "no filtering" — so an out-of-shape
/// `as_user` is rejected at the boundary instead of being coerced.
fn is_valid_scope_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}
/// Paths reachable without a login token (ADR-076 §决策 3).
///
/// Kept deliberately tiny: what a client needs *before* it can log in —
/// liveness/readiness, the bootstrap probe, the login and refresh calls,
/// the first-boot setup call (ADR-114: the first administrator has to be
/// creatable over HTTP so the Desktop's onboarding flow can do it), the
/// first-login call (a freshly-created account has no password yet),
/// the pairing-redeem call (a scanned phone holds only a one-time QR token,
/// not a pair — see 方案③),
/// and logout (a client with an expired access token must still be able to
/// drop a dead session). The legacy Gateway token file is never exposed.
fn is_public_path(path: &str) -> bool {
    if matches!(
        path,
        "/health"
            | "/api/status"
            | "/api/bootstrap"
            | "/api/auth/login"
            | "/api/auth/refresh"
            | "/api/auth/logout"
            | "/api/auth/first-login"
            | "/api/auth/pair/redeem"
            // ADR-114: first-boot administrator creation. Reachable without
            // a token precisely because no token can exist yet — and
            // guarded by the restricted-mode gate, which only lets a
            // **loopback peer** through it. See
            // `crate::http::restricted_mode`.
            | "/api/auth/setup"
    ) {
        return true;
    }
    // ADR-112: workspace static-asset preview. The capability ticket in the
    // path **is** the credential, verified in the handler
    // (`workspace_preview::verify_ticket`) before a single byte is proxied.
    // It has to be exempt here because this prefix is loaded by the browser as
    // the preview iframe's document *and* as every CSS / JS / font sub-
    // resource — none of which can carry an `Authorization` header. The
    // bearer-gated `/workspace-files/…` route stays exactly as it was; this is
    // an additional, narrower entry point (GET, read-only, TTL, bound to one
    // agent + workspace).
    if path.starts_with(crate::http::workspace_preview::PREVIEW_PATH_PREFIX) {
        return true;
    }
    // ADR-116: app webview channels. Same reason as the workspace preview —
    // an iframe document and its sub-resource loads cannot carry an
    // `Authorization` header. Four channels only: `ui` (static bundle
    // bytes), `fonts` (the machine fonts the app serves for the documents it
    // opens — the copy the user already owns, never a package's bytes),
    // `api` (app REST, session ticket verified in `app::proxy` before a byte
    // is forwarded), and `session` (one-time ticket → cookie exchange).
    // Control-plane paths (`/api/apps`, `/api/apps/{id}/enable|disable`,
    // `/api/apps/{id}/session-ticket`) deliberately do NOT match here and
    // stay behind the bearer gate.
    if let Some(rest) = path.strip_prefix("/api/apps/")
        && let Some((id, tail)) = rest.split_once('/')
    {
        let channel = tail.split('/').next().unwrap_or("");
        if !id.is_empty() && matches!(channel, "ui" | "fonts" | "api" | "session") {
            return true;
        }
    }
    // `/api/providers/{id}/logo` — a public brand mark (a models.dev SVG), no
    // user data in it. It has to be reachable without a token because the
    // Desktop renders it via `<img src>`, and an `<img>` cannot carry an
    // `Authorization` header. Without this the model menu and the Harness
    // provider list get a 401 per row now that accounts are always on.
    //
    // Exactly two segments after the prefix, and the second must be `logo`:
    // a looser suffix test would also match
    // `/api/providers/{id}/keys/{account_id}` for an account literally named
    // "logo", publishing that provider's masked keys.
    let Some(rest) = path.strip_prefix("/api/providers/") else {
        return false;
    };
    let mut parts = rest.split('/');
    let (Some(id), Some("logo"), None) = (parts.next(), parts.next(), parts.next()) else {
        return false;
    };
    !id.is_empty() && !id.contains('?')
}

/// Bearer-token gate (ADR-076 §决策 3, ADR-114).
///
/// ADR-114 removed the `local` short-circuit: there is no longer a
/// deployment in which an unauthenticated caller may reach a `/api/*`
/// handler. The account system is always present; whether the *first*
/// administrator exists yet is a separate question, answered by the
/// first-boot gate in [`crate::http::restricted_mode`].
pub async fn auth_middleware(
    State(state): State<AppState>,
    mut req: Request,
    next: Next,
) -> Response {
    // Never forward a client-asserted identity: the header is re-derived
    // from the verified token below, and only for authenticated callers.
    req.headers_mut().remove(USER_SCOPE_HEADER);
    req.headers_mut().remove(ADMIN_SCOPE_HEADER);
    req.headers_mut().remove(CHAT_SCOPE_HEADER);

    // CORS preflight must never be gated — the browser sends no
    // `Authorization` on `OPTIONS`.
    if req.method() == Method::OPTIONS || is_public_path(req.uri().path()) {
        return next.run(req).await;
    }

    // ADR-055 Phase 5a machine identity: a Node presenting a valid
    // `X-ACowork-Node-Token` is a trusted internal actor. The middleware
    // accepts it here instead of forcing the Node to obtain a
    // user-level Bearer token (which it has no use for), and the
    // per-route `node_tokens.any_token_matches` check still applies as
    // a defense-in-depth gate at the route entry. The store is consulted
    // regardless of `mqtt.auth_enabled`: enrollment mints a node token in
    // both modes (`decide_enroll` only makes the *enrollment* token
    // mandatory under auth), so an enrolled Node authenticates over HTTP
    // even when the broker itself is permissive. With no enrollment ever
    // performed the store is empty and the header simply falls through.
    if let Some(node_token) = req
        .headers()
        .get("X-ACowork-Node-Token")
        .and_then(|v| v.to_str().ok())
    {
        let broker_auth = state.gateway_state.read().await.mqtt_broker_auth.clone();
        let authorized = broker_auth
            .as_ref()
            .map(|auth| {
                auth.node_tokens
                    .lock()
                    .map(|store| store.any_token_matches(node_token))
                    .unwrap_or(false)
            })
            .unwrap_or(false);
        if authorized {
            return next.run(req).await;
        }
        // Header was supplied but the token is unknown — fall through to
        // the user-token path so a misconfigured Node still gets a
        // meaningful 401 rather than a silent bypass.
    }

    // Internal services the Gateway itself spawned (`acowork-pm` today) call
    // back into Gateway HTTP over loopback. They have no user account and no
    // use for a user-level Bearer token, but under `multi_user` every
    // `/api/*` route is gated below — so without this branch they can never
    // reach the API at all. `acowork-pm` reads it from
    // `ACOWORK_PM_GATEWAY_TOKEN`, which the supervisor injects at spawn.
    //
    // Shape and intent mirror the `X-ACowork-Node-Token` branch above: the
    // middleware proves *who* the caller is, and deliberately does **not**
    // decide *what* it may read. Authorization stays in each route (and in
    // the calling service), so a new Gateway endpoint PM needs later needs no
    // change here — keeping a path allowlist in this middleware would freeze
    // today's needs into the auth layer and make every new requirement an
    // auth-layer edit.
    if let Some(token) = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty())
    {
        let expected = state
            .gateway_state
            .read()
            .await
            .internal_service_token
            .clone();
        if let Some(expected) = expected
            && crate::mqtt::enrollment::constant_time_eq(expected.as_bytes(), token.as_bytes())
        {
            return next.run(req).await;
        }
        // Not the service token — fall through to the user-token path so the
        // caller gets a meaningful 401 instead of a silent bypass.
    }

    // ADR-084 §决策 2: the account system lives in the user service now, so
    // the Gateway verifies with the Ed25519 public key that service publishes
    // and never touches the account store. The supervisor loads it once the
    // service is ready; until then nothing can be verified, and the only safe
    // answer is "not ready" — answering 401 would tell a client with a
    // perfectly good token that it is bad, and letting the request through
    // would authenticate nobody.
    let verifier = state.gateway_state.read().await.user_verifier.clone();
    let Some(verifier) = verifier else {
        return service_unavailable(
            "the user service is not ready yet; authentication is unavailable",
        );
    };

    let header_token = req
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .map(str::trim)
        .filter(|t| !t.is_empty());
    // ADR-089 D2: browser `WebSocket` cannot set headers, so the LSP
    // relay WS bridge authenticates with `?access_token=` — accepted
    // ONLY for upgrade requests (a plain HTTP caller must use the
    // header, keeping the token out of URLs, caches and logs for
    // everything else). `log_request_origin` redacts it regardless.
    let is_ws_upgrade = req
        .headers()
        .get(header::CONNECTION)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().contains("upgrade"))
        && req
            .headers()
            .get(header::UPGRADE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.eq_ignore_ascii_case("websocket"));
    let query_token: Option<String> = if header_token.is_none() && is_ws_upgrade {
        query_param(req.uri().query(), "access_token")
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    } else {
        None
    };
    let token = header_token.or(query_token.as_deref());

    let Some(token) = token else {
        return unauthorized("missing bearer token");
    };

    // Same claims -> identity mapping `AuthService::verify_access` performed
    // in the Gateway before the extraction (ADR-084 §决策 2): an unknown role
    // claim is the least-privileged `user`.
    let (user_id, role) = match verifier.verify_kind(token, TokenKind::Access, now_unix()) {
        Ok(claims) => (
            claims.sub,
            Role::from_claim(claims.role.as_deref().unwrap_or("user")),
        ),
        Err(e) => return unauthorized(&e.to_string()),
    };

    // ADR-076 §决策 4: `as_user` is an admin-only read view. A non-admin
    // presenting it anywhere is a client bug or an attack — reject rather
    // than silently ignore, so it can never look like it worked.
    //
    // The read-only half is enforced here, not downstream: writes are
    // authorized against the injected scope, and `as_user` *becomes* that
    // scope — so without this guard an admin could DELETE a session while
    // the Runtime recorded the owner as the impersonated user. Admins can
    // reach the same session anyway; the point is that the audit trail must
    // not name someone who never made the request (§9 开放问题 5).
    let as_user = query_param(req.uri().query(), "as_user");
    if let Some(u) = &as_user {
        if !matches!(req.method(), &Method::GET | &Method::HEAD) {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({
                    "error": "forbidden",
                    "code": "not_authorized",
                    "message": "as_user is a read-only view and cannot be used on a write request",
                })),
            )
                .into_response();
        }
        if !matches!(role, Role::Admin) || !is_valid_scope_id(u) {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({
                    "error": "forbidden",
                    "code": "not_authorized",
                    "message": "as_user requires an administrator token and a well-formed user id",
                })),
            )
                .into_response();
        }
    }

    let ctx = AuthContext {
        user_id,
        role,
        as_user,
    };

    // ADR-076 §决策 4: hand the Runtime the scope the Gateway derived
    // from the token — the only value it will ever see, because the same
    // header was removed from the inbound request above.
    let scope = scope_value(&ctx);
    let Ok(scope_header) = HeaderValue::from_str(&scope) else {
        // Unreachable for a validated id; fail closed regardless.
        return unauthorized("invalid session scope");
    };
    req.headers_mut().insert(USER_SCOPE_HEADER, scope_header);
    // `x-user-id: *` is a read capability, not an identity: the Runtime also
    // needs to know whose sessions this administrator may *write*, and
    // `*` cannot say. An `as_user` request is a plain user (its `x-user-id`
    // is the impersonated account) and gets no admin header.
    if ctx.is_admin()
        && ctx.as_user.is_none()
        && let Ok(v) = HeaderValue::from_str(&ctx.user_id)
    {
        req.headers_mut()
            .insert(HeaderName::from_static(ADMIN_SCOPE_HEADER), v);
    }

    // Design 27 §8.2: `Members`-visible execution sessions resolve against
    // the caller's Chat membership on the Runtime side. Only the agent
    // proxy surface reads the header, so only those paths pay the loopback
    // hop — and failure is silent by design: an absent membership set
    // hides `Members` sessions (fail closed), it never fails the request.
    //
    // ponytail: no cache, because §8.3 requires a removed participant to
    // lose access on the very next request. Upgrade path if this shows up
    // in a profile: per-user TTL cache invalidated on participant writes
    // (the Gateway is already the only writer of those).
    let membership_uid = ctx.effective_user_id();
    if req.uri().path().starts_with("/api/agents/")
        && let Some(port) =
            crate::service::intent::chat_client::service_port(&state.gateway_state).await
    {
        match crate::service::intent::chat_client::list_session_ids(port, membership_uid).await {
            Ok(ids) => {
                if let Ok(v) = HeaderValue::from_str(&ids.join(",")) {
                    req.headers_mut().insert(CHAT_SCOPE_HEADER, v);
                }
            }
            Err(e) => {
                tracing::debug!(error = %e, "chat scope injection skipped")
            }
        }
    }

    req.extensions_mut().insert(ctx);
    next.run(req).await
}

/// The `/api/*` contract for "the user service is not up yet": 503 with
/// `Retry-After`, matching what `user_proxy` returns so the Desktop's
/// `with503Retry` handles both the same way.
fn service_unavailable(message: &str) -> Response {
    let mut response = (
        StatusCode::SERVICE_UNAVAILABLE,
        Json(json!({ "error": "user service not ready", "message": message })),
    )
        .into_response();
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("2"));
    response
}

fn unauthorized(message: &str) -> Response {
    (
        StatusCode::UNAUTHORIZED,
        [(header::WWW_AUTHENTICATE, "Bearer")],
        Json(json!({ "error": "unauthorized", "message": message })),
    )
        .into_response()
}

/// Percent-decoded-enough lookup of one query parameter.
///
/// Only used for `as_user`, which is a UUID: no percent-encoding is ever
/// expected, and a malformed value simply fails to match an account later.
fn query_param(query: Option<&str>, key: &str) -> Option<String> {
    query?.split('&').find_map(|pair| {
        let (k, v) = pair.split_once('=')?;
        (k == key).then(|| v.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn ctx(user: &str, role: Role, as_user: Option<&str>) -> AuthContext {
        AuthContext {
            user_id: user.into(),
            role,
            as_user: as_user.map(str::to_string),
        }
    }

    #[test]
    fn plain_user_is_always_self() {
        let c = ctx("u-1", Role::User, None);
        assert_eq!(c.effective_user_id(), "u-1");
        // as_user is rejected before construction for non-admins; even if
        // one slipped through, it must not take effect.
        let c = ctx("u-1", Role::User, Some("u-2"));
        assert_eq!(c.effective_user_id(), "u-1");
    }

    #[test]
    fn admin_as_user_switches_the_effective_identity() {
        let c = ctx("admin-1", Role::Admin, Some("u-2"));
        assert_eq!(c.effective_user_id(), "u-2");
        assert!(c.is_admin());
    }

    #[test]
    fn public_paths_are_the_pre_login_surface() {
        for p in [
            "/health",
            "/api/status",
            "/api/bootstrap",
            "/api/auth/login",
            "/api/auth/refresh",
            "/api/auth/logout",
            "/api/auth/first-login",
        ] {
            assert!(is_public_path(p), "{p} should be public");
        }
        for p in [
            "/api/auth/me",
            "/api/auth/change-password",
            "/api/agents",
            "/api/users",
            "/api/agents/foo/sessions",
        ] {
            assert!(!is_public_path(p), "{p} must require auth");
        }
    }

    #[test]
    fn workspace_preview_prefix_is_public_for_exactly_that_prefix() {
        // ADR-112: the preview iframe's document *and* its CSS / JS / font
        // sub-resources are plain browser loads — no header, no token. The
        // capability ticket in the path is the credential, so the middleware
        // must let the whole prefix through and the handler must verify.
        for p in [
            "/workspace-preview/v1.1000.00112233445566778899aabbccddeeff/agent-1/ws-1/index.html",
            "/workspace-preview/v1.1000.00112233445566778899aabbccddeeff/agent-1/ws-1/styles.css",
            "/workspace-preview/",
        ] {
            assert!(is_public_path(p), "{p} should be public");
        }
        // The bearer-gated asset route must NOT have been widened with it.
        for p in [
            "/workspace-files/agent-1/ws-1/index.html",
            "/ws-files/agent-1/index.html",
            "/workspace-preview",
            "/workspace-previewer/x",
        ] {
            assert!(!is_public_path(p), "{p} must require auth");
        }
    }

    #[test]
    fn provider_logo_is_public_but_the_rest_of_the_provider_api_is_not() {
        // The Desktop renders provider marks with `<img src>`, which cannot
        // carry an Authorization header — so this one route has to be
        // reachable unauthenticated or every row 401s (ADR-114: the auth
        // gate is unconditional; there is no mode without it).
        assert!(is_public_path("/api/providers/anthropic/logo"));
        assert!(is_public_path("/api/providers/custom-my-proxy/logo"));

        // The suffix match must not leak the rest of the provider API. These
        // are the routes that return masked keys, base URLs and account ids.
        for p in [
            "/api/providers",
            "/api/providers/anthropic",
            "/api/providers/anthropic/keys/abc-123",
            // A key id that merely ends in "logo" is not a logo request.
            "/api/providers/anthropic/keys/logo",
        ] {
            assert!(!is_public_path(p), "{p} must require auth");
        }
    }

    #[test]
    fn scope_value_maps_identity_to_runtime_scope() {
        // Plain user → themselves, even if as_user somehow survives.
        assert_eq!(scope_value(&ctx("u-1", Role::User, Some("u-2"))), "u-1");
        // Admin without as_user → the explicit "no filtering" sentinel.
        assert_eq!(scope_value(&ctx("a-1", Role::Admin, None)), SCOPE_ALL);
        // Admin with as_user → that user.
        assert_eq!(scope_value(&ctx("a-1", Role::Admin, Some("u-2"))), "u-2");
    }

    /// The family predicate is the one list a proxy consults. Its *coverage* is
    /// the security property: a header that is missing here is forwarded to a
    /// downstream service as if the Gateway had written it.
    #[test]
    fn the_identity_family_covers_every_trusted_writer_header() {
        for name in [
            USER_SCOPE_HEADER,
            ADMIN_SCOPE_HEADER,
            CHAT_SCOPE_HEADER,
            acowork_core::auth::AUTH_USER_HEADER,
            acowork_core::auth::AUTH_ROLE_HEADER,
            acowork_core::auth::AUTH_AS_USER_HEADER,
        ] {
            assert!(
                is_identity_assertion_header(name),
                "{name} must be stripped"
            );
        }
        // Peers, not identity: these are ordinary forwarded headers.
        for name in [
            "x-mcp-actor",
            "authorization",
            "content-type",
            "x-acowork-node-token",
        ] {
            assert!(
                !is_identity_assertion_header(name),
                "{name} is not an identity claim and must not be dropped by the family rule"
            );
        }
        // The comparison is exact against a lowercase set, and `HeaderName`'s
        // own `as_str()` is what makes that the case-insensitive answer.
        assert!(is_identity_assertion_header("x-user-id"));
        assert!(!is_identity_assertion_header("X-User-Id"));
    }

    #[test]
    fn scope_ids_are_validated_before_becoming_headers() {
        assert!(is_valid_scope_id("4f8a1c2e-0000-4000-8000-000000000001"));
        assert!(is_valid_scope_id("u_alice-1"));
        // Rejected: empty, oversized, control chars, header-injection
        // shaped, non-ascii.
        assert!(!is_valid_scope_id(""));
        assert!(!is_valid_scope_id(&"a".repeat(65)));
        assert!(!is_valid_scope_id("u-1\r\nX-Admin: 1"));
        assert!(!is_valid_scope_id("u 1"));
        assert!(!is_valid_scope_id("用户一"));
    }

    /// ADR-064 Phase 3 regression: `acowork-pm` is spawned by the Gateway and
    /// calls back over loopback to read the agent directory. Under `multi_user`
    /// every `/api/*` route is gated, so without the internal-service token
    /// branch PM's `agent_exists` 401s and every *add-member* is rejected with
    /// a misleading 400 "agent not found". The branch must open for the
    /// service token, stay shut for everyone else, and — because it proves
    /// identity only — must not be a path allowlist.
    #[tokio::test]
    async fn internal_service_token_authenticates_but_only_that_token_does() {
        use axum::body::Body;
        use axum::http::Request;
        use axum::{Router, routing::get};
        use tower::ServiceExt;

        let dir = crate::test_support::unique_temp_dir("mw-svc");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        const SERVICE_TOKEN: &str = "svc-token-abc";
        let app = |token: Option<&'static str>| {
            let mut gw = crate::startup::state::GatewayState::new(&dir.to_string_lossy());
            gw.user_verifier = Some(crate::http::test_support::verifier());
            gw.internal_service_token = token.map(str::to_string);
            let st = crate::http::routes::AppState::new(
                Arc::new(tokio::sync::RwLock::new(gw)),
                Arc::new(crate::http::auth::HttpAuth::new(false)),
            );
            Router::new()
                .route("/api/agents", get(|| async { "ok" }))
                .layer(axum::middleware::from_fn_with_state(st, auth_middleware))
        };
        let call = |bearer: &str| {
            Request::builder()
                .uri("/api/agents")
                .header("authorization", format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap()
        };

        // The service token authenticates: PM can read the agent directory.
        let resp = app(Some(SERVICE_TOKEN))
            .oneshot(call(SERVICE_TOKEN))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        // Identity only, no path allowlist: a *new* endpoint PM needs later
        // must not require an auth-layer edit. `GET /api/agents` and whatever
        // else the caller reaches are decided by the route, not here.
        let any_path = |bearer: &str| {
            Request::builder()
                .uri("/api/some/future/endpoint")
                .header("authorization", format!("Bearer {bearer}"))
                .body(Body::empty())
                .unwrap()
        };
        let resp = app(Some(SERVICE_TOKEN))
            .oneshot(any_path(SERVICE_TOKEN))
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::NOT_FOUND,
            "the gate must authenticate the service and then let the router answer, \
             not 404 it as an unknown path (which would mean a path allowlist exists)"
        );

        // A near-miss token is NOT the service: it must fall through to the
        // user-token path and get a real 401, not a silent bypass.
        let resp = app(Some(SERVICE_TOKEN))
            .oneshot(call("svc-token-abd"))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // No service spawned (`internal_service_token = None`) → fail closed,
        // even for the token value that would otherwise have matched.
        let resp = app(None).oneshot(call(SERVICE_TOKEN)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    /// The whole point of ADR-076 §决策 4's transport: a client-asserted
    /// `x-user-id` must never survive to the Runtime, and an authenticated
    /// caller must get exactly one, derived from the token.
    #[tokio::test]
    async fn middleware_strips_client_scope_and_injects_the_token_scope() {
        use axum::body::Body;
        use axum::http::Request;
        use axum::{Router, routing::get};
        use tower::ServiceExt;

        let dir = crate::test_support::unique_temp_dir("mw-scope");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // ADR-084: no account store in the Gateway — a token minted with
        // the fixture key is what the gate now verifies.
        let admin_token = crate::http::test_support::access_token("root", "admin");

        let state = || {
            let mut gw = crate::startup::state::GatewayState::new(&dir.to_string_lossy());
            gw.user_verifier = Some(crate::http::test_support::verifier());
            crate::http::routes::AppState::new(
                Arc::new(tokio::sync::RwLock::new(gw)),
                Arc::new(crate::http::auth::HttpAuth::new(false)),
            )
        };

        // Terminal handler: echo the scope header the Runtime would see.
        async fn echo_scope(req: Request<Body>) -> String {
            req.headers()
                .get(USER_SCOPE_HEADER)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("<none>")
                .to_string()
        }

        let app = || {
            Router::new()
                .route("/api/agents", get(echo_scope))
                // Write endpoint, for the read-only guard on `as_user`.
                .route("/api/agents/{sid}", axum::routing::delete(echo_scope))
                .layer(axum::middleware::from_fn_with_state(
                    state(),
                    auth_middleware,
                ))
        };
        let call = |uri: &str, token: Option<&str>| {
            let mut b = Request::builder()
                .uri(uri)
                .header(USER_SCOPE_HEADER, "u-victim");
            if let Some(t) = token {
                b = b.header("authorization", format!("Bearer {t}"));
            }
            b.body(Body::empty()).unwrap()
        };
        let body_of = |resp: Response| async move {
            axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap()
        };

        // No token: 401 (nothing downstream). ADR-114 — there is no longer a
        // deployment in which an unauthenticated caller reaches a handler.
        let resp = app().oneshot(call("/api/agents", None)).await.unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);

        // Valid admin token: the forged "u-victim" is gone and the
        // token-derived scope ("*" = no filtering) is what the Runtime sees.
        let resp = app()
            .oneshot(call("/api/agents", Some(&admin_token)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(&body_of(resp).await[..], SCOPE_ALL.as_bytes());

        // as_user narrows an admin to one user's scope...
        let resp = app()
            .oneshot(call("/api/agents?as_user=u-alice", Some(&admin_token)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(&body_of(resp).await[..], b"u-alice");

        // ...but a scope value that could not be a header fails closed.
        let resp = app()
            .oneshot(call("/api/agents?as_user=bad%20value", Some(&admin_token)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // §9 开放问题 5: `as_user` is read-only. On a write it must be
        // rejected outright — forwarding it would make the Runtime
        // authorize (and later attribute) the write to the impersonated
        // user, so the audit trail would name someone who never asked.
        let write = |uri: &str, token: Option<&str>| {
            let mut b = Request::builder()
                .method("DELETE")
                .uri(uri)
                .header(USER_SCOPE_HEADER, "u-victim");
            if let Some(t) = token {
                b = b.header("authorization", format!("Bearer {t}"));
            }
            b.body(Body::empty()).unwrap()
        };
        let resp = app()
            .oneshot(write(
                "/api/agents/sess-1?as_user=u-alice",
                Some(&admin_token),
            ))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::FORBIDDEN);

        // The same write without `as_user` still works as the admin.
        let resp = app()
            .oneshot(write("/api/agents/sess-1", Some(&admin_token)))
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(&body_of(resp).await[..], SCOPE_ALL.as_bytes());
    }

    /// Design 27 §8.2: a forged `x-acowork-chat-scope` must never reach
    /// the Runtime — same strip-and-rederive rule as `x-user-id`. The
    /// injection itself is skipped here because no user service is up in
    /// the fixture (the absent header is the fail-closed shape).
    #[tokio::test]
    async fn forged_chat_scope_header_is_stripped() {
        use axum::body::Body;
        use axum::http::Request;
        use axum::{Router, routing::get};
        use tower::ServiceExt;

        let dir = crate::test_support::unique_temp_dir("mw-chatscope");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let user_token = crate::http::test_support::access_token("u-alice", "user");

        let mut gw = crate::startup::state::GatewayState::new(&dir.to_string_lossy());
        gw.user_verifier = Some(crate::http::test_support::verifier());
        let st = crate::http::routes::AppState::new(
            Arc::new(tokio::sync::RwLock::new(gw)),
            Arc::new(crate::http::auth::HttpAuth::new(false)),
        );

        async fn echo_chat_scope(req: Request<Body>) -> String {
            req.headers()
                .get(CHAT_SCOPE_HEADER)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("<none>")
                .to_string()
        }

        let app = Router::new()
            .route("/api/agents/{id}/sessions", get(echo_chat_scope))
            .layer(axum::middleware::from_fn_with_state(st, auth_middleware));

        let call = |token: Option<&str>| {
            let mut b = Request::builder()
                .uri("/api/agents/a-1/sessions")
                .header(CHAT_SCOPE_HEADER, "cs-forged");
            if let Some(t) = token {
                b = b.header("authorization", format!("Bearer {t}"));
            }
            b.body(Body::empty()).unwrap()
        };

        // multi_user, valid user token: forged value stripped; with no
        // user service in the fixture nothing is injected — the Runtime
        // sees an absent header, which means no `Members` reads (fail
        // closed), never the forged set.
        let resp = app.oneshot(call(Some(&user_token))).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            &axum::body::to_bytes(resp.into_body(), 1 << 20)
                .await
                .unwrap()[..],
            b"<none>",
            "forged chat scope must not survive to the Runtime"
        );
    }

    /// The app webview channels reach the browser without a bearer token (an iframe and its
    /// sub-resources cannot set one). A font request has to be one of them or every hosted app
    /// draws tofu: its `fetch('/fonts/<family>')` would be answered 401, not a font.
    #[test]
    fn app_webview_channels_are_public_fonts_included() {
        for path in [
            "/api/apps/deckcraft/ui/",
            "/api/apps/deckcraft/ui/app.css",
            "/api/apps/deckcraft/fonts/SimSun",
            "/api/apps/deckcraft/fonts/宋体",
            "/api/apps/deckcraft/session",
        ] {
            assert!(
                super::is_public_path(path),
                "{path} must be reachable without a token"
            );
        }
        // Control plane and anything unrecognised stay behind the gate.
        for path in [
            "/api/apps",
            "/api/apps/deckcraft/enable",
            "/api/apps/deckcraft/secret",
        ] {
            assert!(
                !super::is_public_path(path),
                "{path} must stay bearer-gated"
            );
        }
    }
}
