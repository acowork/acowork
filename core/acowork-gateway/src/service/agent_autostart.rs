//! Agent autostart service (ADR-133 / G-001).
//!
//! MQTT dispatch asks a node to bring up preferred bots through this trait
//! instead of calling the free function with raw ownership / control handles.
//! The domain keeps [`autostart_node_agents`] for the policy pass; the trait
//! wraps it with late-bound ownership + node-control slots.

use std::sync::Arc;

use async_trait::async_trait;

pub use crate::middleware::domain::lifecycle::agent_autostart::autostart_node_agents;

use crate::adapter::mqtt::node_control::NodeControlClient;
use crate::startup::ownership::SharedOwnershipStore;
use crate::startup::state::SharedState;

/// Build the production agent-autostart service (deps attached later at boot).
pub fn new_gateway_agent_autostart(state: SharedState) -> Arc<dyn AgentAutostartService> {
    Arc::new(
        crate::middleware::domain::lifecycle::agent_autostart::GatewayAgentAutostart::new(state),
    )
}

/// Declarative per-node autostart pass (preference → `ensure_agents`).
#[async_trait]
pub trait AgentAutostartService: Send + Sync {
    /// Late-bind ownership + node-control handles constructed at Gateway boot.
    fn attach(
        &self,
        owners: Option<SharedOwnershipStore>,
        control: Option<NodeControlClient>,
    );

    /// Ask `node_id` to bring up every installed instance whose preference is on.
    async fn autostart_node_agents(&self, node_id: &str);
}
