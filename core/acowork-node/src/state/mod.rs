//! NodeState — the node's fact aggregate (ADR-055 §6.20).
//!
//! Four independent facts live here: the Runtime unit table, the local
//! install table, the LSP relay process, and the runtime snapshot the CLI
//! and the heartbeat read. Each owns its own lock.
//!
//! The aggregate used to be one `RwLock<NodeState>` that every caller took
//! for the whole of its operation. Because business methods did synchronous
//! filesystem work while holding it, an install's disk round-trip blocked
//! every reader — which is why the reverse proxy's `/health` needed a
//! two-second lock-probe budget. The split removes the shared lock instead
//! of widening that budget.
//!
//! The invariant is carried by the API shape, not by discipline: **no method
//! hands out a lock guard**. Every accessor returns an owned value (or an
//! `Arc` to a table that locks per entry), so a caller cannot hold a node
//! lock across an `.await` or an fs call even if it wanted to.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};

use chrono::Utc;

use crate::middleware::common::port_allocator::PortAllocator;
use crate::model::error::Result;

// The process/install/snapshot data models live in `crate::model`; this
// module is the aggregate handle over them.
use crate::model::agent::{AgentSlot, AgentSnapshot, InstalledAgent};
use crate::model::install::InstallTable;
use crate::model::lsp_relay::LspRelayProcessState;
use crate::model::snapshot::NodeRuntimeSnapshot;
use crate::model::unit::{self};

#[cfg(test)]
mod characterization_tests;

/// Node Agent in-memory state — a bundle of independently locked handles.
///
/// Cheap to share (`Arc<NodeState>`); never wrapped in an outer lock.
#[derive(Debug)]
pub struct NodeState {
    /// Capacity limit (§6.18) — enforced by the lifecycle. Immutable.
    pub max_agents: u32,
    /// The Runtime unit table — the single writer of the
    /// "one live process per instance" invariant (ADR-055 §6.20,
    /// `model::unit`). ADR-073: key is the instance identity, never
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
    installed: RwLock<InstallTable>,
    /// Node-local LSP relay process state (ADR-055 §6.7, Phase 4).
    /// Managed by the relay supervisor — the Node hosts the relay instead
    /// of the Gateway. `None` while stopped.
    lsp_relay_process: RwLock<Option<LspRelayProcessState>>,
    /// Shared Runtime loopback port registry (ADR-055 §6.4). Every
    /// `start` command allocates from here (probe + reserve under one
    /// lock) so concurrent starts can never receive the same port; the
    /// reservation is released on stop / process exit / spawn failure.
    pub port_allocator: Arc<PortAllocator>,
    /// Live public host of this node's reverse proxy (§6.3.3). Set at
    /// connect time — either the configured `advertise_host` or (when
    /// `advertise_host_auto`) the freshly detected LAN IP. Start/Stop
    /// and heartbeat paths publish NodeInfo with this host so the
    /// Gateway always sees the current address after a network change.
    pub live_advertise_host: Arc<std::sync::Mutex<String>>,
    /// Serial install gate (ADR-073 install atomicity): the node's one
    /// install slot plus its queue. `None` until the control plane has
    /// connected — the gate's worker publishes retained inventory, so it
    /// cannot exist before there is an MQTT client. An install command
    /// arriving in that window is refused loudly, never silently queued.
    install_gate: RwLock<Option<Arc<crate::middleware::common::install_gate::InstallGate>>>,
    /// This daemon's boot epoch — see [`NodeRuntimeSnapshot::boot_epoch`].
    /// `0` until [`NodeState::begin_boot`] runs; the daemon calls it once,
    /// before the control plane publishes anything.
    boot_epoch: AtomicU64,
    snapshot: RwLock<NodeRuntimeSnapshot>,
}

impl NodeState {
    pub fn new(max_agents: u32) -> Self {
        Self {
            max_agents,
            units: Arc::new(unit::UnitTable::new()),
            installed: RwLock::new(InstallTable::new()),
            lsp_relay_process: RwLock::new(None),
            port_allocator: Arc::new(PortAllocator::new()),
            live_advertise_host: Arc::new(std::sync::Mutex::new(String::new())),
            install_gate: RwLock::new(None),
            boot_epoch: AtomicU64::new(0),
            snapshot: RwLock::new(NodeRuntimeSnapshot::default()),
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
    pub fn begin_boot(&self, home: &Path) -> u64 {
        let previous = Self::load_snapshot(home)
            .map(|s| s.boot_epoch)
            .unwrap_or(0);
        let epoch = previous.saturating_add(1);
        self.boot_epoch.store(epoch, Ordering::SeqCst);
        self.snapshot.write().unwrap().boot_epoch = epoch;
        // The fs write happens with NO node lock held: only the snapshot
        // clone above was locked, and it is already released.
        self.save_snapshot(home);
        epoch
    }

    /// This daemon's boot epoch (`0` before [`Self::begin_boot`]).
    pub fn boot_epoch(&self) -> u64 {
        self.boot_epoch.load(Ordering::SeqCst)
    }

    /// Install the gate once the control plane can service it.
    pub fn set_install_gate(
        &self,
        gate: Arc<crate::middleware::common::install_gate::InstallGate>,
    ) {
        *self.install_gate.write().unwrap() = Some(gate);
    }

    /// The node's install gate, if the control plane has started it.
    pub fn install_gate(
        &self,
    ) -> Option<Arc<crate::middleware::common::install_gate::InstallGate>> {
        self.install_gate.read().unwrap().clone()
    }

    /// Whether an agent instance is installed on this node.
    /// `instance_id` is the install-table key (ADR-073).
    pub fn is_installed(&self, instance_id: &str) -> bool {
        self.installed.read().unwrap().contains(instance_id)
    }

    /// One installed instance, cloned out.
    pub fn installed_get(&self, instance_id: &str) -> Option<InstalledAgent> {
        self.installed.read().unwrap().get(instance_id).cloned()
    }

    /// Every installed instance — the projection inventory publishes and
    /// the CLI lists.
    pub fn installed_all(&self) -> Vec<InstalledAgent> {
        self.installed.read().unwrap().to_vec()
    }

    pub fn installed_len(&self) -> usize {
        self.installed.read().unwrap().len()
    }

    pub fn installed_is_empty(&self) -> bool {
        self.installed.read().unwrap().is_empty()
    }

    /// Mutate one installed entry in place under the install lock. The
    /// closure runs synchronously and must not do IO — it is the only
    /// place a caller touches the table's interior.
    pub fn installed_update<F>(&self, instance_id: &str, f: F) -> bool
    where
        F: FnOnce(&mut InstalledAgent),
    {
        let mut table = self.installed.write().unwrap();
        match table.get_mut(instance_id) {
            Some(info) => {
                f(info);
                true
            }
            None => false,
        }
    }

    /// Whether an agent instance process is tracked as running on this
    /// node. `instance_id` is the process-table key (ADR-073).
    pub fn is_running(&self, instance_id: &str) -> bool {
        self.units.is_running(instance_id)
    }

    /// The unit table, cloned out so a caller can hold its per-instance
    /// single-flight gate across an `.await` without holding any node
    /// lock (the table locks per entry, and its gate is designed for it).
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
    pub fn add_installed(&self, info: InstalledAgent) {
        self.installed.write().unwrap().insert(info);
    }

    /// Remove an installed instance from the local install table.
    pub fn remove_installed(&self, instance_id: &str) -> Option<InstalledAgent> {
        self.installed.write().unwrap().remove(instance_id)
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

    /// The node-local LSP relay process, if the supervisor has one.
    pub fn lsp_relay_process(&self) -> Option<LspRelayProcessState> {
        self.lsp_relay_process.read().unwrap().clone()
    }

    /// Record (or clear, with `None`) the node-local LSP relay process.
    pub fn set_lsp_relay_process(&self, state: Option<LspRelayProcessState>) {
        *self.lsp_relay_process.write().unwrap() = state;
    }

    pub fn set_connected(&self, connected: bool, gateway_addr: Option<String>) {
        let mut snap = self.snapshot.write().unwrap();
        snap.connected = connected;
        if connected {
            snap.last_connected_at = Some(Utc::now());
            snap.gateway_addr = gateway_addr;
        }
        snap.updated_at = Some(Utc::now());
    }

    /// The runtime snapshot, cloned out. Owned rather than borrowed so the
    /// snapshot lock is never held by a caller.
    pub fn snapshot(&self) -> NodeRuntimeSnapshot {
        self.snapshot.read().unwrap().clone()
    }

    /// Persist the snapshot to `{home}/state.json` (best-effort:
    /// failures are logged, never fatal — the status command simply
    /// sees stale data).
    ///
    /// The filesystem write lives in
    /// [`crate::middleware::common::store::snapshot`]; this method only
    /// materializes the running-agent projection the CLI reads, and does
    /// the write with no lock held.
    pub fn save_snapshot(&self, home: &Path) {
        let mut snap = self.snapshot();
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
        crate::middleware::common::store::snapshot::save(&snap, home);
    }

    /// Load the persisted snapshot written by a daemon run.
    pub fn load_snapshot(home: &Path) -> Option<NodeRuntimeSnapshot> {
        crate::middleware::common::store::snapshot::load(home)
    }
}

/// Thread-safe shared NodeState. The aggregate locks per fact, so this is a
/// plain `Arc` — wrapping it in another `RwLock` would reintroduce the
/// global lock the split removed.
pub type SharedNodeState = Arc<NodeState>;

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
        let state = NodeState::new(16);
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

        let first = NodeState::new(16);
        assert_eq!(first.begin_boot(tmp.path()), 1);
        assert_eq!(first.boot_epoch(), 1);
        first.save_snapshot(tmp.path());

        // A crash-restart path: the new process reads the counter back
        // from disk and advances it.
        let second = NodeState::new(16);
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
        let state = NodeState::new(16);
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
