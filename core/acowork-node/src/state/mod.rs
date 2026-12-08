//! NodeState — the GatewayState replacement (ADR-055 §6.20).
//!
//! In Phase 2a this holds only the runtime snapshot used by
//! `acowork-node status` and the info heartbeat. In Phase 2b the
//! Runtime process table (migrated from gateway `lifecycle/`) and the
//! local install table (migrated from gateway `package_manager/`)
//! land here — `SharedState` / `GatewayError` references are
//! re-based onto this type + [`crate::error::NodeError`].

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;

use chrono::Utc;
use tokio::sync::{RwLock, mpsc};

use crate::error::Result;
use crate::identity::NodeIdentity;
use crate::middleware::common::port_allocator::PortAllocator;


// S1: the pure data types moved to `model/`; these re-exports keep the
// existing `crate::state::*` paths resolving while call sites migrate.
pub use crate::model::agent::{AgentSlot, AgentSnapshot, InstalledAgent};
pub use crate::model::snapshot::NodeRuntimeSnapshot;
pub use crate::model::unit;

pub use unit::{
    AgentPhase, AgentUnit, StartGrant, StartRefusal, StartedRuntime, StopGrant, StopRefusal,
    UnitTable,
};

/// Node Agent in-memory state.
#[derive(Debug)]
pub struct NodeState {
    /// Capacity limit (§6.18) — enforced by `process` in Phase 2b.
    pub max_agents: u32,
    /// The Runtime unit table — the single writer of the
    /// "one live process per instance" invariant (ADR-055 §6.20,
    /// `state::unit`). ADR-073: key is the instance identity, never
    /// the package id.
    ///
    /// There is deliberately no second process map: `Starting` and
    /// `Stopping` units have to be visible to a concurrent start, and a
    /// bare `HashMap<AgentSlot>` cannot express them. Callers that used
    /// to read `agents` use [`NodeState::running_slots`] /
    /// [`NodeState::slot`], which expose the committed `Running` phase
    /// only.
    units: Arc<unit::UnitTable>,
    /// Local install table (installed instances, `instance_id` → info).
    /// ADR-073: key is the instance identity, never the package id.
    pub installed_agents: HashMap<String, InstalledAgent>,
    /// Node-local LSP relay process state (ADR-055 §6.7, Phase 4).
    /// Managed by `sidecar::lsp_relay_supervisor` — the Node now hosts
    /// the relay instead of the Gateway. `None` while stopped.
    pub lsp_relay_process: Option<crate::model::lsp_relay::LspRelayProcessState>,
    /// Shared Runtime loopback port registry (ADR-055 §6.4). Every
    /// `start` command allocates from here (probe + reserve under one
    /// lock) so concurrent starts can never receive the same port; the
    /// reservation is released on stop / process exit / spawn failure.
    pub port_allocator: std::sync::Arc<PortAllocator>,
    /// Live public host of this node's reverse proxy (§6.3.3). Set at
    /// connect time — either the configured `advertise_host` or (when
    /// `advertise_host_auto`) the freshly detected LAN IP. Start/Stop
    /// and heartbeat paths publish NodeInfo with this host so the
    /// Gateway always sees the current address after a network change.
    pub live_advertise_host: std::sync::Arc<std::sync::Mutex<String>>,
    /// Serial install gate (ADR-073 install atomicity): the node's one
    /// install slot plus its queue. `None` until the control plane has
    /// connected — the gate's worker publishes retained inventory, so it
    /// cannot exist before there is an MQTT client. An install command
    /// arriving in that window is refused loudly, never silently queued.
    pub install_gate: Option<std::sync::Arc<crate::middleware::common::install_gate::InstallGate>>,
    /// This daemon's boot epoch — see [`NodeRuntimeSnapshot::boot_epoch`].
    /// `0` until [`NodeState::begin_boot`] runs; the daemon calls it once,
    /// before the control plane publishes anything.
    boot_epoch: u64,
    snapshot: NodeRuntimeSnapshot,
}

impl NodeState {
    pub fn new(max_agents: u32) -> Self {
        Self {
            max_agents,
            units: Arc::new(unit::UnitTable::new()),
            installed_agents: HashMap::new(),
            lsp_relay_process: None,
            port_allocator: std::sync::Arc::new(PortAllocator::new()),
            live_advertise_host: std::sync::Arc::new(std::sync::Mutex::new(String::new())),
            install_gate: None,
            boot_epoch: 0,
            snapshot: NodeRuntimeSnapshot::default(),
        }
    }

    /// Advance and persist the boot epoch. Call exactly once per daemon
    /// start, before the control plane publishes `NodeReady`.
    ///
    /// Reads the counter back from disk rather than from memory: the
    /// previous boot's value lives in `state.json`, and a crash loop
    /// (start, die, start) must still advance it, so the write happens
    /// here instead of on the first periodic snapshot.
    ///
    /// Returns the new epoch. A node that cannot read or write
    /// `state.json` still gets a usable value (`prev + 1` from a
    /// best-effort read) — a stale counter costs one redundant autostart
    /// pass, while refusing to boot costs everything.
    pub fn begin_boot(&mut self, home: &Path) -> u64 {
        let previous = Self::load_snapshot(home)
            .map(|s| s.boot_epoch)
            .unwrap_or(0);
        self.boot_epoch = previous.saturating_add(1);
        self.snapshot.boot_epoch = self.boot_epoch;
        self.save_snapshot(home);
        self.boot_epoch
    }

    /// This daemon's boot epoch (`0` before [`Self::begin_boot`]).
    pub fn boot_epoch(&self) -> u64 {
        self.boot_epoch
    }

    /// Install the gate once the control plane can service it.
    pub fn set_install_gate(
        &mut self,
        gate: std::sync::Arc<crate::middleware::common::install_gate::InstallGate>,
    ) {
        self.install_gate = Some(gate);
    }

    /// The node's install gate, if the control plane has started it.
    pub fn install_gate(&self) -> Option<std::sync::Arc<crate::middleware::common::install_gate::InstallGate>> {
        self.install_gate.clone()
    }

    /// Whether an agent instance is installed on this node.
    /// `instance_id` is the install-table key (ADR-073).
    pub fn is_installed(&self, instance_id: &str) -> bool {
        self.installed_agents.contains_key(instance_id)
    }

    /// Whether an agent instance process is tracked as running on this
    /// node. `instance_id` is the process-table key (ADR-073).
    pub fn is_running(&self, instance_id: &str) -> bool {
        self.units.is_running(instance_id)
    }

    /// The unit table, cloned out so a caller can hold its per-instance
    /// single-flight gate across an `.await` without holding the
    /// `NodeState` lock.
    pub fn units(&self) -> Arc<unit::UnitTable> {
        self.units.clone()
    }

    /// Committed `Running` slots — the projection the reverse proxy,
    /// health checks and the CLI snapshot read.
    pub fn running_slots(&self) -> Vec<AgentSlot> {
        self.units.running_all()
    }

    /// The committed `Running` slot for one instance, if any.
    pub fn slot(&self, instance_id: &str) -> Option<AgentSlot> {
        self.units.running(instance_id)
    }

    /// Number of instances with a unit (starting / running / stopping).
    pub fn agent_count(&self) -> usize {
        self.units.len()
    }

    /// Add an installed agent instance to the local install table.
    /// Keyed by the instance identity (ADR-073).
    pub fn add_installed(&mut self, info: InstalledAgent) {
        self.installed_agents.insert(info.instance_id.clone(), info);
    }

    /// Remove an installed agent instance from the local install table.
    pub fn remove_installed(&mut self, instance_id: &str) -> Option<InstalledAgent> {
        self.installed_agents.remove(instance_id)
    }

    /// Track a process this node did not spawn (post-restart orphan
    /// adoption, test fixtures). Goes through the unit table's
    /// reservation-first `adopt`, so an instance that is already tracked
    /// is never double-booked.
    pub fn track_running(&self, slot: AgentSlot) -> bool {
        self.units
            .adopt(
                &slot.instance_id,
                &slot.agent_id,
                unit::StartedRuntime {
                    pid: slot.pid,
                    http_port: slot.http_port,
                    debug_port: slot.debug_port,
                    workspace: slot.workspace.clone(),
                    dev_mode: slot.dev_mode,
                },
            )
            .is_ok()
    }

    pub fn set_connected(&mut self, connected: bool, gateway_addr: Option<String>) {
        self.snapshot.connected = connected;
        if connected {
            self.snapshot.last_connected_at = Some(Utc::now());
            self.snapshot.gateway_addr = gateway_addr;
        }
        self.snapshot.updated_at = Some(Utc::now());
    }

    pub fn snapshot(&self) -> &NodeRuntimeSnapshot {
        &self.snapshot
    }

    /// Persist the snapshot to `{home}/state.json` (best-effort:
    /// failures are logged, never fatal — the status command simply
    /// sees stale data).
    pub fn save_snapshot(&self, home: &Path) {
        let path = home.join("state.json");
        // Materialize a snapshot that includes the running-agent table
        // so the node-local CLI can list/kill without the daemon.
        let mut snap = self.snapshot.clone();
        snap.agents = self
            .units
            .running_all()
            .into_iter()
            .map(|s| AgentSnapshot {
                instance_id: s.instance_id.clone(),
                agent_id: s.agent_id.clone(),
                pid: s.pid,
                http_port: s.http_port,
                started_at: s.started_at,
                dev_mode: s.dev_mode,
            })
            .collect();
        snap.agent_count = snap.agents.len();
        match serde_json::to_string_pretty(&snap) {
            Ok(content) => {
                if let Err(e) = std::fs::write(&path, content) {
                    tracing::warn!(
                        path = %path.display(),
                        error = %e,
                        "Failed to persist node runtime snapshot"
                    );
                }
            }
            Err(e) => tracing::warn!(error = %e, "Failed to serialize node runtime snapshot"),
        }
    }

    /// Load the persisted snapshot written by a daemon run.
    pub fn load_snapshot(home: &Path) -> Option<NodeRuntimeSnapshot> {
        let path = home.join("state.json");
        let content = std::fs::read_to_string(path).ok()?;
        serde_json::from_str(&content).ok()
    }
}

/// Thread-safe shared NodeState.
pub type SharedNodeState = std::sync::Arc<RwLock<NodeState>>;

/// A request to restart the node-local LSP relay because the registry it
/// reads changed (ADR-091 §5.6, D12).
///
/// The relay has no hot reload (`OnceLock`, one config read per process), so
/// propagating a server-list change costs a restart — which drops the
/// editors' LSP Websockets. That is why this is a message to the supervisor
/// rather than something the write handler does inline: the supervisor
/// coalesces a burst into one restart and owns the kill/respawn pairing.
#[derive(Debug, Clone)]
pub struct LspRelayRestartRequest {
    /// What asked for it, for the log line only.
    pub reason: &'static str,
}

/// The node HTTP layer's handle on the LSP relay sidecar (ADR-091 §5.5/§5.6).
///
/// Carries the bind host + port so the admin routes probe the SAME address
/// the supervisor spawned and health-checks (the ADR-089 §2.2 class of bug is
/// exactly this pair diverging), and the restart sender so a registry write
/// can reach the supervisor without the handler knowing anything about
/// process lifecycle.
#[derive(Clone)]
pub struct LspRelayControl {
    /// Address the relay binds and is reached at — [`crate::sidecar::lsp_relay::relay_bind_host`].
    pub bind_host: String,
    /// Port the relay listens on (`--lsp-relay-port`).
    pub port: u16,
    /// Config-restart requests for the supervisor.
    pub restart: mpsc::UnboundedSender<LspRelayRestartRequest>,
}

impl LspRelayControl {
    /// A handle whose restart requests are accepted and dropped. Tests only —
    /// in the daemon the receiver is owned by the relay supervisor.
    ///
    /// The sender is handed a task that keeps the channel open (so a write
    /// route still reports `willRestart: true`) instead of a dropped receiver
    /// that would turn every restart request into a spurious failure.
    #[cfg(test)]
    pub(crate) fn detached(bind_host: &str, port: u16) -> Self {
        let (tx, mut rx) = mpsc::unbounded_channel();
        tokio::spawn(async move { while rx.recv().await.is_some() {} });
        Self {
            bind_host: bind_host.to_string(),
            port,
            restart: tx,
        }
    }
}

/// HTTP router state shared by the node's reverse-proxy and fs_browse
/// routers (merged onto one listener, ADR-055 §6.4).
///
/// Phase 5a: carries the live [`NodeIdentity`] so the proxy can
/// validate inbound `X-ACowork-Node-Token` headers against the
/// Gateway-issued `node_token` (§6.8).
#[derive(Clone)]
pub struct NodeHttpState {
    /// Runtime process table + local install table.
    pub node: SharedNodeState,
    /// Live identity — `node_token` is read on every proxied request,
    /// `node_name` is written by the rename route (ADR-075 D4).
    pub identity: Arc<RwLock<NodeIdentity>>,
    /// Node config — the rename route persists `identity.json` under
    /// `config.home` and rebuilds the `NodeInfo` snapshot with it.
    pub config: crate::config::NodeConfig,
    /// LSP server registry — the single writer of
    /// `{home}/lsp_servers.json` (ADR-091 D11).
    pub lsp: crate::lsp_registry::SharedLspRegistry,
    /// The relay this node hosts: address for probe/relay calls + the restart
    /// channel (ADR-091 §5.5/§5.6).
    pub lsp_relay: LspRelayControl,
    /// ADR-130: the interactive shell session table. Shared with the control
    /// plane (node shutdown calls `shutdown_all()` on it) and with the HTTP
    /// routes; `ShellRegistry::disabled()` in tests so a helper never depends
    /// on the build machine having a shell.
    pub shell: crate::shell::SharedShellRegistry,
}

/// Load a persisted snapshot, mapped to the crate Result for CLI use.
pub fn read_snapshot(home: &Path) -> Result<Option<NodeRuntimeSnapshot>> {
    Ok(NodeState::load_snapshot(home))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snapshot_round_trip() {
        let tmp = tempfile::tempdir().unwrap();
        let mut state = NodeState::new(16);
        state.set_connected(true, Some("127.0.0.1:19875".to_string()));

        state.save_snapshot(tmp.path());
        let loaded = NodeState::load_snapshot(tmp.path()).unwrap();
        assert!(loaded.connected);
        assert_eq!(loaded.gateway_addr.as_deref(), Some("127.0.0.1:19875"));
        assert!(loaded.last_connected_at.is_some());
    }

    /// The boot epoch is what tells a consumer "this is a boot I have not
    /// applied yet" — it must advance once per daemon start and survive a
    /// process death, or every boot looks like the first (or, worse, like
    /// the previous boot's presence re-assert).
    #[test]
    fn boot_epoch_advances_once_per_boot_and_is_persisted() {
        let tmp = tempfile::tempdir().unwrap();

        let mut first = NodeState::new(16);
        assert_eq!(first.begin_boot(tmp.path()), 1);
        assert_eq!(first.boot_epoch(), 1);
        first.save_snapshot(tmp.path());

        // A crash-restart path: the new process reads the counter back
        // from disk and advances it.
        let mut second = NodeState::new(16);
        assert_eq!(second.begin_boot(tmp.path()), 2);
        assert_eq!(
            NodeState::load_snapshot(tmp.path()).unwrap().boot_epoch,
            2,
            "the counter is durable before the control plane exists"
        );

        // `begin_boot` is per-boot, not per-call: the presence re-assert
        // reads the stored value, it never advances it.
        assert_eq!(second.boot_epoch(), 2);
    }

    #[test]
    fn missing_snapshot_is_none() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(NodeState::load_snapshot(tmp.path()).is_none());
    }

    #[test]
    fn set_connected_false_keeps_last_connected_at() {
        let mut state = NodeState::new(16);
        state.set_connected(true, Some("a:1".into()));
        let first = state.snapshot().last_connected_at.unwrap();
        state.set_connected(false, None);
        assert!(!state.snapshot().connected);
        assert_eq!(state.snapshot().last_connected_at, Some(first));
    }

    /// Regression guard (ADR-073): two instances of the same package
    /// share `agent_id` but MUST differ in `instance_id`. The
    /// persisted snapshot must keep both fields so the node-local
    /// CLI can disambiguate them; collapsing to `agent_id` only would
    /// make one of the two unreachable to `agents list` and `agents
    /// kill {instance_id}`.
    #[test]
    fn snapshot_preserves_instance_id_for_same_package() {
        let tmp = tempfile::tempdir().unwrap();
        let state = NodeState::new(16);

        let inst_a = "550e8400-e29b-41d4-a716-446655440000";
        let inst_b = "660e8400-e29b-41d4-a716-446655440001";
        for (pid, instance_id) in [(101u32, inst_a), (102u32, inst_b)] {
            assert!(state.track_running(AgentSlot {
                instance_id: instance_id.to_string(),
                agent_id: "com.example.shared".to_string(),
                pid,
                started_at: chrono::Utc::now(),
                workspace: "/tmp".to_string(),
                dev_mode: false,
                debug_port: None,
                http_port: 19900u16 + pid as u16,
            }));
        }
        state.save_snapshot(tmp.path());
        let loaded = NodeState::load_snapshot(tmp.path()).unwrap();
        assert_eq!(loaded.agents.len(), 2);

        // Both records share agent_id but differ in instance_id.
        for snap in &loaded.agents {
            assert_eq!(snap.agent_id, "com.example.shared");
        }
        let mut ids: Vec<&str> = loaded.agents.iter().map(|s| s.instance_id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, vec![inst_a, inst_b]);

        // The CLI keying invariant: lookup by instance_id finds the
        // right slot — pre-fix, the snapshot key was `agent_id` and
        // `find(|a| a.agent_id == "com.example.shared")` returned the
        // first hit arbitrarily.
        let found = loaded.agents.iter().find(|s| s.instance_id == inst_b);
        assert_eq!(found.unwrap().pid, 102);
        assert_eq!(found.unwrap().http_port, 20002);
    }
}
