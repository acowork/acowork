//! Node topology service (ADR-133 / G-002 / ADR-055).
//!
//! Owns the Gateway's node presence surface used by HTTP — registry reads,
//! local-node resolution, credential revoke, and replay-guard forget —
//! so adapters stop locking `AppState.node_registry` / `node_tokens` /
//! `node_replay_guard` directly.
//!
//! MQTT dispatch keeps its own Arcs; boot dual-wires the **same** Arcs
//! behind this service. [`NodeTopologyService::shared_registry`] is the
//! escape hatch for bundles that still need the raw handle (e.g.
//! `delete_node` → [`crate::adapter::mqtt::dispatch::NodeCleanup`]).
//!
//! **Leftover — do not route through this trait:**
//! [`crate::adapter::http::proxy::node_token_for`] reads
//! `GatewayState.mqtt_broker_auth.node_tokens` (broker CONNECT SoT), not
//! `AppState.node_tokens`. Revoke for `DELETE /api/nodes/{id}` still goes
//! through [`NodeTopologyService::revoke_token`].

use std::sync::Arc;

use async_trait::async_trait;

use crate::adapter::mqtt::SharedNodeTokenStore;
use crate::adapter::mqtt::dispatch::NodeReplayGuard;
use crate::middleware::domain::mqtt_control::node_registry::{
    self, NodeInfoState, SharedNodeRegistry,
};

/// Build the production topology service around the shared MQTT Arcs.
pub fn new_node_topology_service(
    registry: SharedNodeRegistry,
    tokens: Option<SharedNodeTokenStore>,
    replay_guard: Option<Arc<NodeReplayGuard>>,
) -> Arc<dyn NodeTopologyService> {
    Arc::new(GatewayNodeTopology {
        registry,
        tokens,
        replay_guard,
    })
}

/// Node presence + credential surface used by HTTP adapters.
#[async_trait]
pub trait NodeTopologyService: Send + Sync {
    /// All known nodes (online + offline), sorted by id.
    async fn list_nodes(&self) -> Vec<NodeInfoState>;

    /// One node record, if known.
    async fn get(&self, node_id: &str) -> Option<NodeInfoState>;

    /// Gateway own-machine node id (ADR-113 deployment query).
    async fn local_node_id(&self) -> Option<String>;

    /// Whether `node_id` is the anchored local node (incl. offline).
    async fn is_local_node(&self, node_id: &str) -> bool;

    /// Revoke the long-lived node token. Returns whether a row was removed.
    fn revoke_token(&self, node_id: &str) -> bool;

    /// Drop the replay-guard entry so a deleted id cannot resurrect.
    fn forget_replay(&self, node_id: &str);

    /// Remove the in-memory registry row only (presence bookkeeping).
    /// Full teardown (retained clear + agent projection) stays on the
    /// MQTT `NodeCleanup` bundle — see module docs.
    async fn remove_presence(&self, node_id: &str);

    /// Shared registry Arc (NodeCleanup / tests / late attach).
    fn shared_registry(&self) -> SharedNodeRegistry;

    /// Shared token store Arc, when wired.
    fn shared_tokens(&self) -> Option<SharedNodeTokenStore>;

    /// Shared replay guard Arc, when wired.
    fn shared_replay_guard(&self) -> Option<Arc<NodeReplayGuard>>;
}

struct GatewayNodeTopology {
    registry: SharedNodeRegistry,
    tokens: Option<SharedNodeTokenStore>,
    replay_guard: Option<Arc<NodeReplayGuard>>,
}

#[async_trait]
impl NodeTopologyService for GatewayNodeTopology {
    async fn list_nodes(&self) -> Vec<NodeInfoState> {
        self.registry.read().await.list_nodes()
    }

    async fn get(&self, node_id: &str) -> Option<NodeInfoState> {
        self.registry.read().await.get(node_id).cloned()
    }

    async fn local_node_id(&self) -> Option<String> {
        node_registry::local_node_id(&self.registry).await
    }

    async fn is_local_node(&self, node_id: &str) -> bool {
        self.registry.read().await.is_local_node(node_id)
    }

    fn revoke_token(&self, node_id: &str) -> bool {
        let Some(store) = self.tokens.as_ref() else {
            return false;
        };
        match store.lock() {
            Ok(mut store) => store.remove(node_id),
            Err(poisoned) => poisoned.into_inner().remove(node_id),
        }
    }

    fn forget_replay(&self, node_id: &str) {
        if let Some(guard) = self.replay_guard.as_ref() {
            guard.forget(node_id);
        }
    }

    async fn remove_presence(&self, node_id: &str) {
        self.registry.write().await.remove(node_id);
    }

    fn shared_registry(&self) -> SharedNodeRegistry {
        self.registry.clone()
    }

    fn shared_tokens(&self) -> Option<SharedNodeTokenStore> {
        self.tokens.clone()
    }

    fn shared_replay_guard(&self) -> Option<Arc<NodeReplayGuard>> {
        self.replay_guard.clone()
    }
}
