//! Agent Runtime lifecycle on this node (ADR-055 §6.20).
//!
//! The node is not the policy authority: it spawns and kills what it is
//! told, and keeps its local process table truthful. What this trait
//! fixes is the *vocabulary* of an answer — "already running" and "in
//! flight" are not errors, and a caller that cannot tell them from a
//! fresh start reports work it never did.
//!
//! Side effects kept out of this trait: MQTT replies (the adapter owns
//! the reply envelope) and the retained inventory publishes.

use async_trait::async_trait;

use crate::model::error::NodeError;

/// Tunnel-mode endpoint overrides for a spawned Runtime (ADR-134).
///
/// `None` fields fall back to the node's own configuration, so a direct
/// (non-tunnel) node launches Runtimes with exactly the flags it always
/// did. Under the reverse tunnel the node overrides all three: the
/// Runtime's MQTT and HTTP callbacks must dial the node-local bridges
/// rather than the (publicly unreachable) Gateway address.
#[derive(Debug, Clone, Default)]
pub struct RuntimeBridgeEndpoints {
    pub mqtt_host: Option<String>,
    pub mqtt_port: Option<u16>,
    pub gateway_http_base: Option<String>,
}

/// The per-call facts a launch needs, which change between commands:
/// the node identity, the endpoint the Runtime is told to advertise, and
/// the credential it authenticates with. Everything else (log rotation,
/// broker host/port) is node configuration the implementation holds —
/// except the tunnel bridge endpoints, which are only overridden when
/// the reverse tunnel is active.
#[derive(Debug, Clone)]
pub struct LaunchContext {
    pub node_id: String,
    pub http_advertise_endpoint: Option<String>,
    pub node_token: Option<String>,
    pub runtime_endpoints: RuntimeBridgeEndpoints,
}

/// A start is idempotent: the three "somebody already has this instance"
/// answers all satisfy the intent, but stay distinguishable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartOutcome {
    Started { generation: u64 },
    AlreadyRunning { instance_id: String },
    StartInFlight { instance_id: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StopOutcome {
    Stopped,
    AlreadyStopped { instance_id: String },
    StopInFlight { instance_id: String },
}

/// Declarative bring-up report (ADR-055 §6.20): level-triggered, so a
/// replay counts as `already_running`, never as a second spawn.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EnsureReport {
    pub started: usize,
    pub already_running: usize,
    /// `(instance_id, reason)` for every instance that could not come up.
    pub failed: Vec<(String, String)>,
}

#[async_trait]
pub trait AgentLifecycleService: Send + Sync {
    /// Start one instance. At most one live process per instance is
    /// enforced by the unit table, not by a check the caller can race.
    async fn start(
        &self,
        ctx: &LaunchContext,
        instance_id: &str,
        agent_id: &str,
        dev_mode: bool,
    ) -> Result<StartOutcome, NodeError>;

    async fn stop(
        &self,
        ctx: &LaunchContext,
        instance_id: &str,
        agent_id: &str,
    ) -> Result<StopOutcome, NodeError>;

    /// Apply "these instances should be up" against the node's own table.
    /// Deliberately additive: an instance missing from the set is left alone.
    async fn ensure(
        &self,
        ctx: &LaunchContext,
        instance_ids: &[String],
        dev_mode: bool,
    ) -> EnsureReport;

    /// Re-adopt orphan Runtimes after a node restart (ADR-055 §6.19).
    async fn readopt_orphans(&self, ctx: &LaunchContext) -> Vec<String>;

    /// `(instance_id, healthy)` for every running slot.
    async fn health_check_all(&self) -> Vec<(String, bool)>;
}