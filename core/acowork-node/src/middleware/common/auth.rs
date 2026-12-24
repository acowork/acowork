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
//!
//! # The local data plane (loopback ticket)
//!
//! The Desktop and the Node on the *same machine* do not need to walk out
//! through the Gateway to read a file that sits on the same disk. The Gateway
//! still authorizes: it mints a short-lived, node-scoped `LocalTicket`
//! ([`acowork_core::local_plane`]) signed with this node's own token, and the
//! Desktop presents it on `:19900` directly. This layer accepts that ticket
//! **beside** the node token — the node-token branch is unchanged, so the
//! Gateway, the reverse tunnel and every remote caller keep working exactly
//! as before.
//!
//! A ticket is strictly narrower than the node token: it expires, it names one
//! node, it grants at most one capability family per request (`/agents/**`,
//! `/shell*`, `/relay/**`), it allow-lists agent instances, and it carries the
//! identity-assertion headers the Gateway would have injected. On that branch
//! — and only that branch — this layer drops the caller's own assertion
//! headers and installs the ticket's, exactly as the Gateway does; on the
//! node-token branch the Gateway has already done so.
//!
//! Three limits keep the ticket from being a wider door than the Gateway:
//! it is accepted **only from a loopback peer** (this listener is on
//! `0.0.0.0`, and the Gateway cannot tell which machine the caller is on);
//! the agent surface is the [`covers_agent_route`] allow-list, not everything
//! under `/agents/{id}/`; and it is **read-only** — the Gateway gates agent
//! writes at `manage` while a ticket is minted at `can_use`, and the Runtime
//! has no ACL of its own to fall back on.

use std::sync::Arc;

use acowork_core::local_plane::{
    CAP_AGENTS, CAP_LSP, CAP_SHELL, LOCAL_TICKET_HEADER, LOCAL_TICKET_QUERY, LocalTicket,
    covers_agent_route, is_identity_assertion_header, verify,
};
use axum::Router;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use std::net::SocketAddr;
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

    let (node_id, expected) = {
        let identity = identity.read().await;
        (identity.node_id.clone(), identity.node_token.clone())
    };
    let Some(expected) = expected else {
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

    // Local data plane: a same-machine Desktop presenting a Gateway-minted
    // ticket instead of the node token.
    if let Some(raw) = local_ticket(&request) {
        // A ticket is a **loopback** credential — the Gateway mints it for a
        // Desktop that shares this machine with the Node, and the Gateway has
        // no way to tell which machine the caller sits on. This listener is
        // on `0.0.0.0` (see the module docs), so without this check the same
        // ticket is a replayable LAN bearer token for its five-minute life.
        // Fail closed: no peer address (a test router without ConnectInfo) is
        // not loopback either.
        let peer = request
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ci| ci.0.ip());
        // `to_canonical`: a dual-stack listener reports an IPv4 loopback
        // client as `::ffff:127.0.0.1`, which `Ipv6Addr::is_loopback` is not.
        if !peer.is_some_and(|ip| ip.to_canonical().is_loopback()) {
            tracing::warn!(
                path = %path,
                peer = ?peer,
                "Node rejected request: local ticket presented off loopback"
            );
            return forbidden(&path, "local ticket is only accepted from loopback");
        }
        return match accept_local_ticket(&node_id, &expected, &path, &raw, request) {
            Ok(request) => next.run(request).await,
            Err(reason) => forbidden(&path, reason),
        };
    }

    tracing::warn!(
        path = %path,
        "Node rejected request: missing/invalid X-ACowork-Node-Token"
    );
    forbidden(&path, "invalid node token")
}

/// The ticket presented as a header, or as `?acowork_ticket=` for the two
/// WebSocket channels (a browser `WebSocket` cannot set headers).
fn local_ticket(request: &Request) -> Option<String> {
    if let Some(value) = request
        .headers()
        .get(LOCAL_TICKET_HEADER)
        .and_then(|value| value.to_str().ok())
    {
        return Some(value.to_string());
    }
    request.uri().query()?.split('&').find_map(|pair| {
        pair.strip_prefix(LOCAL_TICKET_QUERY)?
            .strip_prefix('=')
            .map(str::to_string)
    })
}

/// Which capability a node path needs, plus — for `/agents/{id}/**` — the
/// agent instance the ticket must allow-list. `None` = not on the local data
/// plane at all (`/fs/browse`, `/node/info`, `/lsp/**`, … stay Gateway-only).
///
/// The agent surface is an **allow-list** ([`covers_agent_route`]): the Node
/// path is the Gateway API's `<rest>` verbatim, which is a Runtime root path
/// only for a handful of families. An unlisted tail (`config`, `tools`,
/// `permissions`, `memory/**`, …) has no counterpart behind this proxy, and
/// admitting it would also open the Gateway's `manage`-tier writes (config,
/// builtin-tools, manifest, …) to a `can_use` ticket.
fn ticket_scope(path: &str) -> Option<(&'static str, Option<&str>)> {
    if let Some(rest) = path.strip_prefix("/agents/") {
        let (id, tail) = rest.split_once('/').unwrap_or((rest, ""));
        return (!id.is_empty() && covers_agent_route(tail)).then_some((CAP_AGENTS, Some(id)));
    }
    if path == "/shell" || path.starts_with("/shell/") {
        return Some((CAP_SHELL, None));
    }
    if path == "/relay" || path.starts_with("/relay/") {
        return Some((CAP_LSP, None));
    }
    None
}

/// Verify a ticket and enforce its scope. On success the request goes on as
/// the Gateway would have sent it: ticket gone, caller-asserted identity gone,
/// ticket identity installed, ticket query key stripped.
fn accept_local_ticket(
    node_id: &str,
    node_token: &str,
    path: &str,
    raw: &str,
    mut request: Request,
) -> Result<Request, &'static str> {
    let now = acowork_core::auth::now_unix().max(0) as u64;
    let ticket = match verify(node_token, node_id, raw, now) {
        Ok(ticket) => ticket,
        Err(err) => {
            tracing::warn!(
                path = %path,
                error = ?err,
                "Node rejected request: local ticket refused"
            );
            return Err("invalid local ticket");
        }
    };
    let Some((cap, agent)) = ticket_scope(path) else {
        tracing::warn!(
            path = %path,
            "Node rejected request: local ticket does not cover this path"
        );
        return Err("local ticket does not cover this path");
    };
    if !ticket.has_cap(cap) || agent.is_some_and(|id| !ticket.allows_agent(id)) {
        tracing::warn!(
            path = %path,
            cap,
            "Node rejected request: local ticket lacks the capability for this path"
        );
        return Err("local ticket lacks this capability");
    }
    // Read-only plane: a ticket is minted at `can_use` (a guest included)
    // while the Gateway gates every agent write at `manage` — and the Runtime
    // has no ACL of its own, so a write admitted here would be a write the
    // Gateway would have refused. Writes (and the shell, which is its own
    // capability) keep their Gateway gate.
    if cap == CAP_AGENTS && !matches!(*request.method(), Method::GET | Method::HEAD) {
        tracing::warn!(
            path = %path,
            method = %request.method(),
            "Node rejected request: the local data plane is read-only"
        );
        return Err("the local data plane is read-only");
    }

    install_identity(&ticket, request.headers_mut());
    strip_ticket_query(request.uri_mut());
    Ok(request)
}

/// Drop the credential and every caller-asserted identity header, then write
/// the ticket's own assertions — the same two-step the Gateway performs.
fn install_identity(ticket: &LocalTicket, headers: &mut HeaderMap) {
    let dropped: Vec<HeaderName> = headers
        .keys()
        .filter(|name| {
            let name = name.as_str();
            is_identity_assertion_header(name) || name.eq_ignore_ascii_case(LOCAL_TICKET_HEADER)
        })
        .cloned()
        .collect();
    for name in dropped {
        headers.remove(name);
    }
    for (name, value) in &ticket.h {
        let (Ok(name), Ok(value)) = (
            HeaderName::from_bytes(name.as_bytes()),
            HeaderValue::from_str(value),
        ) else {
            continue;
        };
        headers.insert(name, value);
    }
}

/// The ticket is a credential: it must not reach the Runtime as a query key.
fn strip_ticket_query(uri: &mut Uri) {
    let Some(query) = uri.query().map(str::to_string) else {
        return;
    };
    if !query
        .split('&')
        .any(|pair| pair.starts_with(LOCAL_TICKET_QUERY))
    {
        return;
    }
    let kept: Vec<&str> = query
        .split('&')
        .filter(|pair| !pair.starts_with(LOCAL_TICKET_QUERY))
        .collect();
    // A path-and-query URI parses back into an origin-form `Uri`.
    let rebuilt = if kept.is_empty() {
        uri.path().to_string()
    } else {
        format!("{}?{}", uri.path(), kept.join("&"))
    };
    if let Ok(rebuilt) = rebuilt.parse::<Uri>() {
        *uri = rebuilt;
    }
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
    use acowork_core::local_plane::sign;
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
            gateway_id: None,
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

    // ---------------------------------------------------------------------
    // Local data plane (loopback ticket)
    // ---------------------------------------------------------------------

    const NODE_ID: &str = "0f0e0d0c-0b0a-4009-8007-060504030201";
    const TOKEN: &str = "secret-token";

    /// Answers with `x-user-id` and the URI the handler actually saw — so a
    /// test can tell whether the identity was installed and the ticket query
    /// key stripped.
    async fn echo_identity(headers: HeaderMap, uri: Uri) -> String {
        format!(
            "{}|{}",
            headers
                .get("x-user-id")
                .and_then(|value| value.to_str().ok())
                .unwrap_or("-"),
            uri
        )
    }

    fn ticket_app() -> Router {
        let router = Router::new()
            .route("/agents/{id}/{*rest}", get(echo_identity))
            .route("/shell", get(echo_identity))
            .route("/node/info", get(echo_identity));
        guard(router, identity(Some(TOKEN)))
    }

    fn ticket(caps: &[&str], agents: &[&str]) -> String {
        sign(
            TOKEN,
            &LocalTicket {
                n: NODE_ID.to_string(),
                u: "alice".to_string(),
                e: acowork_core::auth::now_unix().max(0) as u64 + 300,
                c: caps.iter().map(|cap| cap.to_string()).collect(),
                a: agents.iter().map(|id| id.to_string()).collect(),
                h: vec![("x-user-id".to_string(), "alice".to_string())],
            },
        )
    }

    fn ticket_request(uri: &str, ticket: &str, forged: Option<&str>) -> Request<Body> {
        let mut builder = axum::http::Request::builder()
            .uri(uri)
            .method("GET")
            .header(LOCAL_TICKET_HEADER, ticket);
        if let Some(forged) = forged {
            builder = builder.header("x-user-id", forged);
        }
        with_peer(builder.body(Body::empty()).unwrap(), LOOPBACK)
    }

    /// Attach the peer address the ticket branch reads. The real server gets
    /// it from `into_make_service_with_connect_info`; a test router has to
    /// insert it, and "no extension" is a non-loopback peer (fail closed).
    fn with_peer(mut request: Request<Body>, addr: Option<&str>) -> Request<Body> {
        if let Some(addr) = addr {
            request
                .extensions_mut()
                .insert(ConnectInfo(addr.parse::<SocketAddr>().unwrap()));
        }
        request
    }

    const LOOPBACK: Option<&str> = Some("127.0.0.1:50000");

    fn ticket_request_as(
        method: Method,
        uri: &str,
        header_ticket: Option<&str>,
        peer: Option<&str>,
    ) -> Request<Body> {
        let mut builder = axum::http::Request::builder().uri(uri).method(method);
        if let Some(ticket) = header_ticket {
            builder = builder.header(LOCAL_TICKET_HEADER, ticket);
        }
        with_peer(builder.body(Body::empty()).unwrap(), peer)
    }

    async fn send(app: Router, request: Request<Body>) -> (StatusCode, String) {
        let resp = app.oneshot(request).await.unwrap();
        let status = resp.status();
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        (status, String::from_utf8_lossy(&body).to_string())
    }

    #[tokio::test]
    async fn a_ticket_reaches_only_its_allow_listed_agent() {
        let ticket = ticket(&[CAP_AGENTS], &["a1"]);
        let (status, body) = send(
            ticket_app(),
            ticket_request("/agents/a1/sessions", &ticket, None),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, "alice|/agents/a1/sessions");

        let (status, _) = send(
            ticket_app(),
            ticket_request("/agents/a2/sessions", &ticket, None),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "agent outside the allow-list"
        );
    }

    /// The caller's own assertion never survives the ticket branch: the ticket
    /// is the only writer.
    #[tokio::test]
    async fn a_forged_identity_header_is_replaced_by_the_tickets() {
        let ticket = ticket(&[CAP_AGENTS], &["a1"]);
        let (status, body) = send(
            ticket_app(),
            ticket_request("/agents/a1/sessions", &ticket, Some("mallory")),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, "alice|/agents/a1/sessions");
    }

    #[tokio::test]
    async fn a_ticket_grants_one_capability_family_only() {
        let agents_only = ticket(&[CAP_AGENTS], &["a1"]);
        let (status, _) = send(ticket_app(), ticket_request("/shell", &agents_only, None)).await;
        assert_eq!(status, StatusCode::FORBIDDEN, "no shell cap");

        let shell = ticket(&[CAP_SHELL], &[]);
        let (status, _) = send(ticket_app(), ticket_request("/shell", &shell, None)).await;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = send(
            ticket_app(),
            ticket_request("/agents/a1/sessions", &shell, None),
        )
        .await;
        assert_eq!(
            status,
            StatusCode::FORBIDDEN,
            "shell cap does not open agents"
        );

        // `/node/info` is not on the local data plane at all.
        let (status, _) = send(
            ticket_app(),
            ticket_request(
                "/node/info",
                &ticket(&[CAP_SHELL, CAP_AGENTS], &["a1"]),
                None,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    /// The WebSocket channels carry the ticket as a query key; it reaches the
    /// handler stripped, and not at all with the rest of the query dropped.
    #[tokio::test]
    async fn a_query_ticket_is_accepted_and_stripped() {
        let shell = ticket(&[CAP_SHELL], &[]);
        let (status, body) = send(
            ticket_app(),
            ticket_request_as(
                Method::GET,
                &format!("/shell?cols=80&{LOCAL_TICKET_QUERY}={shell}"),
                None,
                LOOPBACK,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, "alice|/shell?cols=80");

        let (status, body) = send(
            ticket_app(),
            ticket_request_as(
                Method::GET,
                &format!("/shell?{LOCAL_TICKET_QUERY}={shell}"),
                None,
                LOOPBACK,
            ),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body, "alice|/shell");
    }

    #[tokio::test]
    async fn a_ticket_from_another_node_or_past_expiry_is_refused() {
        let wrong_node = sign(
            TOKEN,
            &LocalTicket {
                n: "another-node".to_string(),
                u: "alice".to_string(),
                e: acowork_core::auth::now_unix().max(0) as u64 + 300,
                c: vec![CAP_SHELL.to_string()],
                a: Vec::new(),
                h: Vec::new(),
            },
        );
        let (status, _) = send(ticket_app(), ticket_request("/shell", &wrong_node, None)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let expired = sign(
            TOKEN,
            &LocalTicket {
                n: NODE_ID.to_string(),
                u: "alice".to_string(),
                e: 1,
                c: vec![CAP_SHELL.to_string()],
                a: Vec::new(),
                h: Vec::new(),
            },
        );
        let (status, _) = send(ticket_app(), ticket_request("/shell", &expired, None)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        // Signed with something that is not this node's token.
        let other_secret = sign(
            "not-this-nodes-token",
            &LocalTicket {
                n: NODE_ID.to_string(),
                u: "alice".to_string(),
                e: acowork_core::auth::now_unix().max(0) as u64 + 300,
                c: vec![CAP_SHELL.to_string()],
                a: Vec::new(),
                h: Vec::new(),
            },
        );
        let (status, _) = send(ticket_app(), ticket_request("/shell", &other_secret, None)).await;
        assert_eq!(status, StatusCode::FORBIDDEN);
    }

    /// The ticket opens a read-only window onto the agent surface: a write is
    /// refused even with a valid agents ticket from loopback. The Gateway's
    /// own ACL (manage vs use) is not re-checked here, so allowing writes
    /// would let a guest ticket write what only the owner may.
    #[tokio::test]
    async fn a_ticket_cannot_write() {
        let agents = ticket(&[CAP_AGENTS], &["a1"]);
        for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
            let (status, _) = send(
                ticket_app(),
                ticket_request_as(method.clone(), "/agents/a1/sessions", Some(&agents), LOOPBACK),
            )
            .await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{method} must be refused");
        }

        let (status, _) = send(
            ticket_app(),
            ticket_request_as(Method::HEAD, "/agents/a1/sessions", Some(&agents), LOOPBACK),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "HEAD is a read");
    }

    /// A ticket is a loopback credential. The node listens on 0.0.0.0, so a
    /// peer on the LAN must not be able to replay one; a request without a
    /// peer address fails closed for the same reason.
    #[tokio::test]
    async fn a_ticket_is_refused_from_a_non_loopback_peer() {
        let agents = ticket(&[CAP_AGENTS], &["a1"]);
        let (status, _) = send(
            ticket_app(),
            ticket_request_as(
                Method::GET,
                "/agents/a1/sessions",
                Some(&agents),
                Some("192.168.3.9:50000"),
            ),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN);

        let (status, _) = send(
            ticket_app(),
            ticket_request_as(Method::GET, "/agents/a1/sessions", Some(&agents), None),
        )
        .await;
        assert_eq!(status, StatusCode::FORBIDDEN, "no peer address fails closed");

        for peer in ["[::1]:50000", "[::ffff:127.0.0.1]:50000"] {
            let (status, _) = send(
                ticket_app(),
                ticket_request_as(Method::GET, "/agents/a1/sessions", Some(&agents), Some(peer)),
            )
            .await;
            assert_eq!(status, StatusCode::OK, "{peer} is loopback");
        }
    }

    /// The ticket only reaches the agent routes the desktop borrows from the
    /// Gateway — a tail the Gateway owns (`/permissions`, `/cron`, …) is not
    /// on the node at all, and one the Runtime keeps under the agent prefix
    /// (`/config`, `/tools`, …) would be reached with the prefix stripped and
    /// 404. Both are refused here rather than forwarded.
    #[tokio::test]
    async fn a_ticket_only_reaches_the_agent_surface() {
        let agents = ticket(&[CAP_AGENTS], &["a1"]);
        for uri in ["/agents/a1/permissions", "/agents/a1/config", "/agents/a1/tools"] {
            let (status, _) = send(ticket_app(), ticket_request(uri, &agents, None)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{uri} must be refused");
        }

        let (status, _) = send(
            ticket_app(),
            ticket_request("/agents/a1/workspaces/tree", &agents, None),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
    }
}
