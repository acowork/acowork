//! The node runtime snapshot data model (ADR-055 §6.13.2).
//!
//! Pure data: what `acowork-node status` reads. Persistence lives in
//! `middleware/common/store` (S1), not here.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::model::agent::AgentSnapshot;

/// Point-in-time snapshot persisted to `{home}/state.json` so
/// `acowork-node status` works without talking to the daemon.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct NodeRuntimeSnapshot {
    /// Whether the daemon currently has an MQTT connection to the
    /// Gateway broker.
    pub connected: bool,
    pub last_connected_at: Option<DateTime<Utc>>,
    /// Gateway address the daemon last connected to.
    pub gateway_addr: Option<String>,
    /// Running agent count (always 0 until Phase 2b).
    pub agent_count: usize,
    /// Running-agent summaries (PID + loopback HTTP port) for the
    /// node-local CLI (`agents list` / `agents kill`).
    #[serde(default)]
    pub agents: Vec<AgentSnapshot>,
    /// Which boot of this daemon produced the snapshot (ADR-059 §7.2,
    /// `NodeReady.boot_epoch`). Monotonic across restarts, persisted
    /// here for exactly that reason: the counter must survive the
    /// process it counts, or every boot looks like boot 1.
    #[serde(default)]
    pub boot_epoch: u64,
    pub updated_at: Option<DateTime<Utc>>,
}
