//! Local data-plane ticket (Desktop ↔ its own Node, by loopback).
//!
//! A Desktop and the Node on the *same machine* should not have to walk out
//! through the Gateway (and, in a relay deployment, out to the cloud and back)
//! to read a file that is sitting on the same disk. The Gateway still decides
//! **who** may do **what** — this module only carries that decision to the
//! Node so the Node can accept the short hop without a Gateway round trip.
//!
//! ## Why an additive credential, not a replacement
//!
//! The Node's `:19900` listener has exactly one gate today:
//! `X-ACowork-Node-Token` (ADR-055 Phase 5a). That credential is about to be
//! untouched — the Gateway, the reverse tunnel and every remote Desktop keep
//! using it exactly as before. A *local ticket* is a second, narrower way in:
//!
//! - minted only by the Gateway, only for a Node the caller can use;
//! - bound to one `node_id`, one user, a few minutes;
//! - carries the capabilities (`agents` / `shell` / `lsp`) and, for `agents`,
//!   the explicit instance-id allowlist the Gateway just authorized;
//! - carries the identity-assertion headers the Gateway would have injected
//!   (`x-user-id` / `x-auth-*` / `x-acowork-chat-scope`), so the Runtime sees
//!   the same caller it would have seen through the Gateway.
//!
//! ## Wire format
//!
//! `v1.<b64url(payload-json)>.<b64url(hmac-sha256(node_token, "v1." + payload))>`
//!
//! The node token is the shared secret: the Gateway already holds it
//! (`node_token_for`) and so does the Node, so no new key distribution and no
//! new authority — whoever can mint a ticket can already call the node
//! directly. Verification is constant-time.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Header a local caller presents on `:19900`.
pub const LOCAL_TICKET_HEADER: &str = "X-ACowork-Local-Ticket";

/// Query parameter the same ticket may travel in.
///
/// A browser `WebSocket` cannot set a request header, and the two node
/// channels that need it most — `/shell` and `/relay/lsp/{lang}` — are
/// WebSockets. The Node strips this parameter before forwarding so it never
/// reaches the Runtime as a stray query key.
pub const LOCAL_TICKET_QUERY: &str = "acowork_ticket";

/// Capability: the `/agents/{id}/**` Runtime proxy surface.
pub const CAP_AGENTS: &str = "agents";
/// Capability: the `/shell` WS and `/shell/sessions*` routes (ADR-130).
pub const CAP_SHELL: &str = "shell";
/// Capability: the `/relay/**` LSP relay passthrough (ADR-089).
pub const CAP_LSP: &str = "lsp";

/// Lifetime of a minted ticket.
///
/// Short on purpose: it is a capability snapshot (chat membership included),
/// and the Desktop re-mints on expiry or on a `403`. Five minutes is long
/// enough that the mint is rare and short enough that a revoked participant
/// loses access without the Node holding any revocation state.
pub const TICKET_TTL_SECS: u64 = 300;

/// `/api/agents/{id}/<prefix>` route families the local data plane serves.
///
/// The Gateway API namespace is **not** the Runtime's. A Gateway route is a
/// pure reverse proxy onto the Runtime path its handler names, and that path
/// is root-level (`/sessions/…`, `/workspaces/…`) only for these families:
///
/// - the rest of the agent surface is either **Gateway-owned** for real
///   (`permissions`, `cron`, `memory/**`, `start`/`stop`, … — nothing on the
///   Node to answer it), or
/// - a Runtime route that itself lives under `/agents/{id}/…` (`config`,
///   `tools`, `builtin-tools`, `avatar-config`, …), which the Node's
///   `/agents/{id}/*` hop would strip one prefix too many from.
///
/// Both mis-route into a 404. Everything outside this list therefore stays on
/// the Gateway — the only component that knows the full mapping.
///
/// **Read-only on purpose.** The Gateway gates agent writes at `manage`
/// (owner ∨ admin) while a ticket is minted at `can_use` (owner ∨ guest ∨
/// admin), so a ticket that could write would hand a guest the manage tier
/// straight through to a Runtime that has no ACL of its own. Every family
/// below sits at `view`/`use` for reads (ADR-087 `permission::classify`), so
/// a `can_use` ticket covers exactly what they name.
pub const LOCAL_AGENT_PREFIXES: &[&str] = &[
    "sessions",
    "workspaces",
    "git",
    "search",
    "files",
    "health",
];

/// Is `tail` — the part of a Node path after `/agents/{id}/`, which is also
/// the Gateway API's `<rest>` for these families — on the local data plane?
pub fn covers_agent_route(tail: &str) -> bool {
    let head = tail.split('/').next().unwrap_or_default();
    LOCAL_AGENT_PREFIXES.contains(&head)
}

// ---------------------------------------------------------------------------
// Identity assertions (ADR-076 §决策 4)
// ---------------------------------------------------------------------------
//
// A ticket carries the assertion headers the Gateway would have injected, and
// the Node installs them exactly as the Gateway does — strip the caller's own
// copy, then write the verified values. The names and the predicate live here
// so the Gateway and the Node cannot drift apart.

/// The session-scope header consumed by the Runtime.
pub const USER_SCOPE_HEADER: &str = "x-user-id";
/// The caller's Chat-session membership, beside [`USER_SCOPE_HEADER`].
pub const CHAT_SCOPE_HEADER: &str = "x-acowork-chat-scope";
/// The administrator's own uid, beside `x-user-id: *`.
pub const ADMIN_SCOPE_HEADER: &str = "x-acowork-scope-admin";

/// Does `name` assert **who the caller is** — the family whose only trusted
/// writer is the Gateway (or a ticket the Gateway signed)?
///
/// Every proxy forwards inbound headers, so every one of them must drop this
/// family first: a client-supplied copy would arrive downstream as an identity
/// the caller asserted about itself. `name` is a `HeaderName::as_str()`
/// (lowercase-normalised) and every constant is lowercase, so exact matching
/// is also the case-insensitive answer.
pub fn is_identity_assertion_header(name: &str) -> bool {
    matches!(
        name,
        USER_SCOPE_HEADER
            | ADMIN_SCOPE_HEADER
            | CHAT_SCOPE_HEADER
            | crate::auth::AUTH_USER_HEADER
            | crate::auth::AUTH_ROLE_HEADER
            | crate::auth::AUTH_AS_USER_HEADER
    )
}

/// The signed payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalTicket {
    /// `node_id` this ticket is valid for — the Node refuses a mismatch.
    pub n: String,
    /// Effective user id the Gateway authenticated.
    pub u: String,
    /// Expiry, unix seconds.
    pub e: u64,
    /// Capabilities, a subset of [`CAP_AGENTS`] / [`CAP_SHELL`] / [`CAP_LSP`].
    #[serde(default)]
    pub c: Vec<String>,
    /// Agent instance ids the caller may reach through `agents`.
    #[serde(default)]
    pub a: Vec<String>,
    /// Identity-assertion headers to inject (`name`, `value`) on the way in.
    #[serde(default)]
    pub h: Vec<(String, String)>,
}

impl LocalTicket {
    /// Whether the ticket grants `cap`.
    pub fn has_cap(&self, cap: &str) -> bool {
        self.c.iter().any(|c| c == cap)
    }

    /// Whether the ticket grants `cap` for this agent instance.
    pub fn allows_agent(&self, agent_id: &str) -> bool {
        self.has_cap(CAP_AGENTS) && self.a.iter().any(|a| a == agent_id)
    }
}

/// Reasons a presented ticket is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TicketError {
    /// Malformed, or the signature does not match the node token.
    Invalid,
    /// Expired (`e <= now`).
    Expired,
    /// Signed by a credential for a different node.
    WrongNode,
}

impl std::fmt::Display for TicketError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            TicketError::Invalid => "invalid local ticket",
            TicketError::Expired => "local ticket expired",
            TicketError::WrongNode => "local ticket is for another node",
        })
    }
}

/// Sign `ticket` with the node token.
pub fn sign(node_token: &str, ticket: &LocalTicket) -> String {
    let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(ticket).unwrap_or_default());
    let signing_input = format!("v1.{payload}");
    let mac = URL_SAFE_NO_PAD.encode(hmac_sha256(node_token.as_bytes(), signing_input.as_bytes()));
    format!("{signing_input}.{mac}")
}

/// Verify a presented ticket against this Node's token and id.
///
/// `node_id` is the Node's own identity: a ticket minted for another node is
/// refused even if the signature is valid (two nodes behind one gateway must
/// not be able to accept each other's tickets after a re-enrollment).
pub fn verify(
    node_token: &str,
    node_id: &str,
    raw: &str,
    now: u64,
) -> Result<LocalTicket, TicketError> {
    let mut parts = raw.split('.');
    let (Some("v1"), Some(payload), Some(mac), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(TicketError::Invalid);
    };
    let expected = URL_SAFE_NO_PAD.encode(hmac_sha256(
        node_token.as_bytes(),
        format!("v1.{payload}").as_bytes(),
    ));
    if !constant_time_eq(mac.as_bytes(), expected.as_bytes()) {
        return Err(TicketError::Invalid);
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(payload)
        .map_err(|_| TicketError::Invalid)?;
    let ticket: LocalTicket = serde_json::from_slice(&bytes).map_err(|_| TicketError::Invalid)?;
    if ticket.n != node_id {
        return Err(TicketError::WrongNode);
    }
    if ticket.e <= now {
        return Err(TicketError::Expired);
    }
    Ok(ticket)
}

/// HMAC-SHA256, spelled out over `sha2` (already a dependency) so the ticket
/// does not pull a new crate into the workspace.
fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&Sha256::digest(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.update(k.map(|b| b ^ 0x36));
    inner.update(msg);
    let inner = inner.finalize();
    let mut outer = Sha256::new();
    outer.update(k.map(|b| b ^ 0x5c));
    outer.update(inner);
    outer.finalize().into()
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> LocalTicket {
        LocalTicket {
            n: "node-1".into(),
            u: "u-alice".into(),
            e: 1_000,
            c: vec![CAP_AGENTS.into(), CAP_SHELL.into()],
            a: vec!["inst-1".into()],
            h: vec![("x-user-id".into(), "u-alice".into())],
        }
    }

    #[test]
    fn round_trip() {
        let t = sample();
        let raw = sign("tok", &t);
        assert_eq!(verify("tok", "node-1", &raw, 999).unwrap(), t);
    }

    #[test]
    fn wrong_secret_wrong_node_and_expiry() {
        let raw = sign("tok", &sample());
        assert_eq!(
            verify("other", "node-1", &raw, 999),
            Err(TicketError::Invalid)
        );
        assert_eq!(
            verify("tok", "node-2", &raw, 999),
            Err(TicketError::WrongNode)
        );
        assert_eq!(
            verify("tok", "node-1", &raw, 1_000),
            Err(TicketError::Expired)
        );
    }

    #[test]
    fn tampered_payload_is_invalid() {
        let raw = sign("tok", &sample());
        let (head, rest) = raw.split_once('.').unwrap();
        let (payload, mac) = rest.split_once('.').unwrap();
        let forged = format!("{head}.{}x.{mac}", &payload[..payload.len() - 1]);
        assert_eq!(
            verify("tok", "node-1", &forged, 999),
            Err(TicketError::Invalid)
        );
        assert_eq!(
            verify("tok", "node-1", "v1.only-two-parts", 999),
            Err(TicketError::Invalid)
        );
    }

    #[test]
    fn agent_scoping() {
        let t = sample();
        assert!(t.allows_agent("inst-1"));
        assert!(!t.allows_agent("inst-2"));
        assert!(!LocalTicket { c: vec![], ..t }.allows_agent("inst-1"));
    }

    /// The data plane is an allow-list, not "anything under /agents/{id}":
    /// a Gateway-owned route (`permissions`, `cron`) or a Runtime route that
    /// is itself agent-prefixed (`config`, `tools`) has no Node counterpart
    /// and must stay on the Gateway.
    #[test]
    fn the_agent_surface_is_an_allow_list() {
        assert!(covers_agent_route("sessions/20260914_1/messages"));
        assert!(covers_agent_route("workspaces/tree"));
        assert!(covers_agent_route("git/status"));
        assert!(covers_agent_route("health"));
        assert!(!covers_agent_route("config"));
        assert!(!covers_agent_route("tools"));
        assert!(!covers_agent_route("permissions"));
        assert!(!covers_agent_route("cron"));
        assert!(!covers_agent_route("memory/stats"));
        assert!(!covers_agent_route("latest-session"));
        assert!(!covers_agent_route(""));
        // A prefix has to be a whole segment, not a string prefix.
        assert!(!covers_agent_route("sessionsX"));
    }
}
