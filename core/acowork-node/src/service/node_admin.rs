//! Node administration service — the one-shot operations an operator runs
//! against a live broker without a local daemon (ADR-055 §6.13, ADR-075 D4).
//!
//! This is the boundary the CLI calls. It carries no transport type: the
//! temporary MQTT session, the retained-snapshot read and the republish
//! order belong to the implementation.
//!
//! `enroll` is deliberately absent. Its temporary session also serves
//! agent commands, so it wires the MQTT command dispatcher — that is
//! composition, and it lives in the process entry (`crate::control`), not
//! behind a service.

use crate::model::config::NodeConfig;
use crate::model::error::NodeError;

#[async_trait::async_trait]
pub trait NodeAdminService: Send + Sync {
    /// Change ONLY the display name. `node_id` never changes, so there is
    /// no retained migration and no daemon-stop precondition.
    ///
    /// Precondition: the node is online (retained status = "online").
    /// Errors: no identity yet, broker unreachable, node offline, or a
    /// name that fails validation.
    async fn rename(&self, config: NodeConfig, new_name: &str) -> Result<(), NodeError>;

    /// Decommission the node: drain local Runtimes (unless `force`), clear
    /// the retained status/info/installed topics, keep identity.json so the
    /// node can be started again later.
    async fn leave(&self, config: NodeConfig, force: bool) -> Result<(), NodeError>;
}