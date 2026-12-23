//! Local data-plane ticket mint (Desktop ↔ its own Node, over loopback).
//!
//! The Desktop and the Node on the *same machine* should not walk out through
//! the Gateway — and, in a relay deployment, out to the cloud and back — to
//! read a file that sits on the same disk. The Gateway stays the authority for
//! **who may do what**; this endpoint hands that decision to the Desktop as a
//! short-lived, node-scoped ticket the Node accepts (see
//! [`acowork_core::local_plane`]).
//!
//! What this does **not** change: the Node's `X-ACowork-Node-Token` gate, the
//! reverse tunnel, and every remote caller's path. A ticket is a second,
//! narrower way in on the node's loopback, minted per user and per node.
//!
//! ## The decision, reusing today's rules
//!
//! Nothing here re-derives an authorization rule:
//!
//! - node visibility — [`ownership::can_view`];
//! - per-agent reach — [`ownership::can_use`], the same value `GET /api/agents`
//!   renders into `can_use`;
//! - shell — [`permission::caller_can_shell`], the same one `shell_access` asks;
//! - identity assertions — [`runtime_scope_headers`], the same derivation the
//!   auth middleware injects on proxied requests (session scope, admin scope,
//!   chat membership).

use axum::extract::{Extension, State};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde::Deserialize;

use acowork_core::local_plane::{
    CAP_AGENTS, CAP_LSP, CAP_SHELL, LocalTicket, TICKET_TTL_SECS, sign,
};

use crate::http::auth_middleware::{AuthContext, runtime_scope_headers, scope_value};
use crate::http::permission;
use crate::http::routes::{ApiError, AppState};
use crate::startup::ownership;

pub fn local_plane_routes() -> Router<AppState> {
    Router::new().route("/api/local-plane/ticket", post(mint_ticket))
}

#[derive(Deserialize)]
struct MintRequest {
    /// The node the caller believes is on its own machine. The Gateway cannot
    /// know "same machine" — it only knows this caller may use this node.
    node_id: String,
}

async fn mint_ticket(
    State(state): State<AppState>,
    Extension(ctx): Extension<AuthContext>,
    Json(req): Json<MintRequest>,
) -> Response {
    match mint(&state, &ctx, &req.node_id).await {
        Ok((raw, ticket)) => Json(serde_json::json!({
            "ticket": raw,
            "expires_at": ticket.e,
            "node_id": ticket.n,
            "user_id": ticket.u,
            "caps": ticket.c,
            "agents": ticket.a,
        }))
        .into_response(),
        Err(e) => e.into_response(),
    }
}

async fn mint(
    state: &AppState,
    ctx: &AuthContext,
    node_id: &str,
) -> Result<(String, LocalTicket), ApiError> {
    // No token ⇒ the node is unknown or has not enrolled: it cannot verify a
    // ticket, and the caller cannot reach it anyway.
    let Some(node_token) = crate::http::proxy::node_token_for(state, node_id).await else {
        return Err(ApiError::not_found(&format!(
            "Node '{node_id}' not found or not enrolled"
        )));
    };
    let node_rec = state.ownership.as_ref().and_then(|o| o.get_node(node_id));
    if !ownership::can_view(node_rec.as_ref(), &ctx.user_id, ctx.is_admin()) {
        return Err(ApiError::forbidden("node is not visible to this account"));
    }

    let allowed_agents = {
        let gw = state.gateway_state.read().await;
        gw.installed_agents
            .values()
            .filter(|a| a.node_id == node_id)
            .map(|a| a.instance_id.clone())
            .collect::<Vec<_>>()
    }
    .into_iter()
    .filter(|id| {
        let rec = state.ownership.as_ref().and_then(|o| o.get_agent(id));
        ownership::can_use(rec.as_ref(), &ctx.user_id, ctx.is_admin())
    })
    .collect::<Vec<_>>();

    let mut caps = Vec::new();
    if !allowed_agents.is_empty() {
        caps.push(CAP_AGENTS.to_string());
    }
    if permission::caller_can_shell(Some(ctx), node_rec.as_ref()) {
        caps.push(CAP_SHELL.to_string());
    }
    // The LSP relay passthrough gates on node visibility, which we just passed.
    caps.push(CAP_LSP.to_string());

    // Identity assertions the Runtime would have seen through the Gateway.
    // The chat membership list is the one dynamic piece — a ticket is a
    // snapshot, and the Desktop re-mints on expiry or on a 403.
    let user = ctx.effective_user_id().to_string();
    let chats = match crate::service::intent::chat_client::service_port(&state.gateway_state).await
    {
        Some(port) => crate::service::intent::chat_client::list_session_ids(port, &user)
            .await
            .unwrap_or_default(),
        None => Vec::new(),
    };
    let admin_uid = (ctx.is_admin() && ctx.as_user.is_none()).then(|| ctx.user_id.clone());
    let headers = runtime_scope_headers(&scope_value(ctx), admin_uid.as_deref(), &chats);
    let h = headers
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|v| (name.as_str().to_string(), v.to_string()))
        })
        .collect::<Vec<_>>();

    let now = acowork_core::auth::now_unix().max(0) as u64;
    let ticket = LocalTicket {
        n: node_id.to_string(),
        u: user,
        e: now + TICKET_TTL_SECS,
        c: caps,
        a: allowed_agents,
        h,
    };
    let raw = sign(&node_token, &ticket);
    Ok((raw, ticket))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::startup::ownership::{OwnerRecord, Visibility};
    use crate::startup::state::AgentInfo;
    use acowork_core::account::Role;
    use acowork_core::local_plane::{TicketError, verify};
    use std::sync::Arc;
    use tokio::sync::RwLock;

    const NODE: &str = "n-1";
    const OWN: &str = "agent-own";
    const OTHER: &str = "agent-other";

    fn agent_info(instance: &str, node: &str) -> AgentInfo {
        AgentInfo {
            instance_id: instance.to_string(),
            agent_id: "com.example.x".to_string(),
            version: "1.0.0".to_string(),
            name: "X".to_string(),
            install_path: "/tmp/x".to_string(),
            manifest: acowork_core::AgentManifest {
                config: Default::default(),
                labels: Vec::new(),
                mcp_servers: Vec::new(),
                agent_id: "com.example.x".to_string(),
                version: "1.0.0".to_string(),
                name: "X".to_string(),
                role: None,
                avatar: None,
                builtin_avatar: None,
                description: String::new(),
                author: "t".to_string(),
                runtime_version: "0.1.0".to_string(),
                permissions: vec![],
                triggers: vec![],
                llm: Default::default(),
                memory: Default::default(),
                identity_deps: vec![],
                tools: vec![],
                capabilities: Default::default(),
                resources: Default::default(),
                sandbox: Default::default(),
                dev: false,
                skills: Default::default(),
                subagents: Default::default(),
            },
            node_id: node.to_string(),
        }
    }

    async fn state_with_node() -> (AppState, String) {
        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-local-plane-{}",
            uuid::Uuid::new_v4()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let mut gw = crate::startup::state::GatewayState::new(&dir.to_string_lossy());
        gw.user_verifier = Some(crate::http::test_support::verifier());
        let store = Arc::new(std::sync::Mutex::new(crate::mqtt::NodeTokenStore::load(
            &dir,
        )));
        let token = store.lock().unwrap().upsert(NODE);
        gw.mqtt_broker_auth = Some(crate::mqtt::broker::BrokerAuth {
            auth_enabled: true,
            enrollment_tokens: Arc::new(std::sync::Mutex::new(Default::default())),
            node_tokens: store,
            publisher_token: "publisher-token".to_string(),
            http_token: None,
        });
        let mut agent = agent_info(OWN, NODE);
        agent.node_id = NODE.to_string();
        gw.installed_agents.insert(OWN.to_string(), agent.clone());
        agent.instance_id = OTHER.to_string();
        gw.installed_agents.insert(OTHER.to_string(), agent);

        let mut state = AppState::new(
            Arc::new(RwLock::new(gw)),
            Arc::new(crate::http::auth::HttpAuth::new(false)),
        );
        let ownership = crate::service::ownership_policy::new_ownership_policy_in(&dir);
        let mut node_rec = OwnerRecord::new(Some("alice".to_string()));
        node_rec.visibility = Visibility::Shared;
        ownership.put_node(NODE, node_rec);
        let mut own = OwnerRecord::new(Some("alice".to_string()));
        own.visibility = Visibility::Private;
        ownership.put_agent(OWN, own);
        let mut other = OwnerRecord::new(Some("bob".to_string()));
        other.visibility = Visibility::Private;
        ownership.put_agent(OTHER, other);
        state.ownership = Some(ownership);
        (state, token)
    }

    fn caller(id: &str, admin: bool) -> AuthContext {
        AuthContext {
            user_id: id.to_string(),
            role: if admin { Role::Admin } else { Role::User },
            as_user: None,
        }
    }

    fn caps(t: &LocalTicket) -> Vec<&str> {
        t.c.iter().map(String::as_str).collect()
    }

    #[tokio::test]
    async fn ticket_carries_only_what_the_caller_may_use() {
        let (state, node_token) = state_with_node().await;

        let (raw, _) = mint(&state, &caller("alice", false), NODE)
            .await
            .expect("owner mints");
        let t = verify(&node_token, NODE, &raw, 0).expect("verifies under the node token");
        assert_eq!(t.u, "alice");
        assert_eq!(t.a, vec![OWN.to_string()], "bob's agent is not on the list");
        assert!(t.has_cap(CAP_AGENTS) && t.has_cap(CAP_SHELL) && t.has_cap(CAP_LSP));
        assert!(
            t.h.iter().any(|(k, _)| k.eq_ignore_ascii_case("x-user-id")),
            "identity assertions travel with the ticket"
        );

        let (raw, _) = mint(&state, &caller("bob", false), NODE)
            .await
            .expect("guest of a shared node still mints");
        let t = verify(&node_token, NODE, &raw, 0).unwrap();
        assert_eq!(
            t.a,
            vec![OTHER.to_string()],
            "bob reaches his own agent only — alice's stays out"
        );
        assert!(!t.has_cap(CAP_SHELL), "shell is owner-only");
        assert!(t.has_cap(CAP_LSP));
        assert_eq!(caps(&t).len(), 2, "no caps beyond agents + lsp");
    }

    #[tokio::test]
    async fn unknown_node_gets_no_ticket() {
        let (state, _) = state_with_node().await;
        assert!(
            mint(&state, &caller("alice", false), "n-unknown")
                .await
                .is_err()
        );
        // A stranger on a shared node reaches the node's passthrough (LSP) but
        // nothing that is owned: no agent, no shell.
        let node_token = crate::http::proxy::node_token_for(&state, NODE)
            .await
            .unwrap();
        let (raw, _) = mint(&state, &caller("mallory", false), NODE).await.unwrap();
        let t = verify(&node_token, NODE, &raw, 0).unwrap();
        assert!(t.a.is_empty());
        assert_eq!(caps(&t), vec![CAP_LSP]);
    }

    #[tokio::test]
    async fn ticket_is_bound_to_its_node() {
        let (state, node_token) = state_with_node().await;
        let (raw, _) = mint(&state, &caller("alice", false), NODE).await.unwrap();
        assert!(matches!(
            verify(&node_token, "n-other", &raw, 0),
            Err(TicketError::WrongNode)
        ));
    }
}
