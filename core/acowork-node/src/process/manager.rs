//! Runtime process lifecycle manager (ADR-055 §6.20 — migrated from
//! gateway `lifecycle/manager.rs`).
//!
//! Re-based from `GatewayError` / `SharedState` to
//! [`crate::error::NodeError`] / [`crate::state::SharedNodeState`].
//!
//! Note the scope change vs. the Gateway: the node is NOT the authority
//! for agent policy (e.g. "system agent cannot be stopped" or
//! "auto-start the system agent"). Those stay in the Gateway and arrive
//! here as plain `start` / `stop` control commands. The node simply
//! spawns/kills what it is told and keeps its local process table
//! truthful.

use std::collections::HashMap;

use crate::error::{NodeError, Result};
use crate::process::spawn::{
    check_health, kill_agent_process, spawn_agent_process, PortAllocator,
};
use crate::state::unit::{StartRefusal, StartedRuntime, StopRefusal};
use crate::state::{AgentSlot, InstalledAgent, SharedNodeState};

/// Runtime process manager — spawn/kill/reap/health for agent Runtime
/// processes hosted on this node.
pub struct ProcessManager {
    /// Log file max size in MB before auto-split.
    log_file_size_mb: u64,
    /// Maximum number of log files to keep (0 = unlimited).
    log_file_count: u64,
    /// ADR-033: MQTT broker port for Runtime to connect via MQTT.
    mqtt_port: Option<u16>,
    /// ADR-055 L3-5: Gateway MQTT broker host, forwarded to Runtimes.
    gateway_host: String,
    /// ADR-055 §6.7 (Phase 4): the node's own id, forwarded to spawned
    /// Runtimes (`--node-id`) so they subscribe to this node's LSP
    /// relay topic.
    node_id: String,
    /// ADR-055 §6.3: Node reverse-proxy base URL injected into spawned
    /// Runtimes (`--http-advertise-endpoint`).
    http_advertise_endpoint: Option<String>,
    /// ADR-055 Phase 5a: the node's Gateway-issued token, forwarded to
    /// spawned Runtimes (`--mqtt-username agent:{id}` /
    /// `--mqtt-password {token}`).
    node_token: Option<String>,
}

impl ProcessManager {
    pub fn new(
        log_file_size_mb: u64,
        log_file_count: u64,
        mqtt_port: Option<u16>,
        gateway_host: String,
        node_id: String,
        http_advertise_endpoint: Option<String>,
        node_token: Option<String>,
    ) -> Self {
        Self {
            log_file_size_mb,
            log_file_count,
            mqtt_port,
            gateway_host,
            node_id,
            http_advertise_endpoint,
            node_token,
        }
    }

    /// Start an agent Runtime process.
    ///
    /// `wire_reaper` controls whether the spawned child's exit-handler
    /// removes the agent from the node unit table. Pass `true` for
    /// the long-lived daemon path.
    ///
    /// # Atomicity
    ///
    /// "At most one live process per instance" is enforced by
    /// [`UnitTable`], not by a check a caller can lose a race on:
    ///
    /// 1. [`UnitTable::exclusive`] serialises start/stop for THIS
    ///    instance (different instances still start in parallel).
    /// 2. [`UnitTable::begin_start`] writes `Starting` before any process
    ///    exists, so a concurrent start is refused by construction.
    /// 3. The spawn result is committed with the granted generation; if
    ///    the grant was superseded (a stop landed meanwhile) the freshly
    ///    created process is killed instead of being adopted silently.
    ///
    /// Takes `&self`: the manager is immutable configuration plus an
    /// executor, and cross-command exclusion lives in the unit table
    /// ([`crate::state::unit`]), not in a mutable borrow. `&mut self` used
    /// to *look* like the thing serialising starts, which is exactly the
    /// misreading that let two of them race.
    ///
    /// Returns the generation the unit was committed under.
    pub async fn start_agent(
        &self,
        instance_id: &str,
        agent_id: &str,
        state: &SharedNodeState,
        dev_mode: bool,
        wire_reaper: bool,
    ) -> Result<u64> {
        // ADR-073: the process table is keyed by instance identity.
        let key = instance_id.to_string();
        let units = state.read().await.units();

        // Single-flight: nothing else may start or stop this instance
        // until the process exists and is committed. Held across the
        // spawn (an async wait well past the old check-then-act window),
        // which is why the gate is per instance rather than global.
        let _gate = units.exclusive(&key).await;

        // Reservation: from here on, "not running" is no longer a fact a
        // second caller can observe.
        let grant = match units.begin_start(&key, agent_id) {
            Ok(grant) => grant,
            Err(StartRefusal::Running) => return Err(NodeError::AgentAlreadyRunning(key)),
            Err(StartRefusal::Starting) => return Err(NodeError::AgentStartInFlight(key)),
            Err(StartRefusal::Stopping) => return Err(NodeError::AgentStopInFlight(key)),
        };

        // Check if installed
        let info = {
            let node = state.read().await;
            match node.installed_agents.get(&key) {
                Some(info) => info.clone(),
                None => {
                    units.abort_start(&grant);
                    return Err(NodeError::AgentNotFound(key));
                }
            }
        };

        // Determine workspace directory (the Runtime's work dir)
        let workspace = acowork_core::workspace::workspace_dir(&info.install_path);

        // ADR-055 §6.4: the Node allocates a concrete loopback HTTP
        // port so its reverse proxy has a stable `{id} → port` mapping.
        // Allocation goes through the shared PortAllocator (probe +
        // reserve under one lock), so a concurrent start of a DIFFERENT
        // instance can never receive the same port.
        let port_allocator: std::sync::Arc<PortAllocator> =
            state.read().await.port_allocator.clone();

        // Assign a per-agent debug port when running in dev mode
        let debug_port = if dev_mode {
            Some(port_allocator.allocate(19878))
        } else {
            None
        };
        let http_port = port_allocator.allocate(acowork_core::node::NODE_HTTP_PORT_BASE);

        let reaper_state = if wire_reaper {
            Some(state.clone())
        } else {
            None
        };
        let child = match spawn_agent_process(
            &key,
            agent_id,
            &info.install_path,
            &workspace,
            dev_mode,
            debug_port,
            self.log_file_size_mb,
            self.log_file_count,
            self.mqtt_port,
            &self.gateway_host,
            &self.node_id,
            http_port,
            self.http_advertise_endpoint.as_deref(),
            self.node_token.as_deref(),
            reaper_state,
            Some(grant.generation),
        )
        .await
        {
            Ok(child) => child,
            Err(e) => {
                // Free the reservations on spawn failure so a retry can
                // reuse the ports immediately (otherwise they leak
                // until the node exits), and drop the `Starting` unit so
                // the instance is not blocked forever.
                port_allocator.release(http_port);
                if let Some(dp) = debug_port {
                    port_allocator.release(dp);
                }
                units.abort_start(&grant);
                return Err(e);
            }
        };

        let pid = child.id();
        let committed = units.commit_running(
            &grant,
            StartedRuntime {
                pid,
                http_port,
                debug_port,
                workspace: workspace.to_string_lossy().to_string(),
                dev_mode,
            },
        );
        if !committed {
            // A stop (or another transition) superseded this start. The
            // table does not claim the process, so it must not survive —
            // an untracked Runtime shares the instance's MQTT client id
            // and flaps the whole control plane.
            tracing::warn!(
                instance_id = %key,
                pid,
                "start superseded before commit — terminating the untracked Runtime"
            );
            let _ = kill_agent_process(pid).await;
            port_allocator.release(http_port);
            if let Some(dp) = debug_port {
                port_allocator.release(dp);
            }
            return Err(NodeError::AgentStartSuperseded(key));
        }

        tracing::info!(
            "Started agent instance: {} ({}, PID: {}, http_port: {}, generation: {})",
            key,
            agent_id,
            pid,
            http_port,
            grant.generation
        );
        Ok(grant.generation)
    }

    /// Stop a running agent Runtime process.
    ///
    /// Same single-flight discipline as [`Self::start_agent`]: the stop
    /// takes the instance gate and moves the unit to `Stopping` first, so
    /// a start cannot slip in between the kill and the table update.
    pub async fn stop_agent(
        &self,
        instance_id: &str,
        agent_id: &str,
        state: &SharedNodeState,
    ) -> Result<()> {
        let key = instance_id.to_string();
        let units = state.read().await.units();
        let _gate = units.exclusive(&key).await;

        let grant = match units.begin_stop(&key) {
            Ok(grant) => grant,
            Err(StopRefusal::NotRunning) => return Err(NodeError::AgentNotRunning(key)),
            Err(StopRefusal::Stopping) => return Err(NodeError::AgentStopInFlight(key)),
        };
        let pid = grant.pid;

        // Commit the removal BEFORE the kill: a kill failure (e.g. PID
        // already gone via idle auto-sleep) must not leave a stale
        // record. The generation fence means a later reaper for this pid
        // finds nothing and quietly exits.
        let stopped = units.commit_stopped(&grant);

        // Release the reserved ports so later starts can reuse them.
        // If the process survives a failed kill, the bind probe in
        // `PortAllocator::allocate` still skips the occupied port.
        let port_allocator = state.read().await.port_allocator.clone();
        if let Some(slot) = &stopped {
            port_allocator.release(slot.http_port);
            if let Some(dp) = slot.debug_port {
                port_allocator.release(dp);
            }
        }

        if let Err(e) = kill_agent_process(pid).await {
            tracing::warn!(
                agent_id,
                pid,
                error = %e,
                "kill_agent_process failed during stop_agent; process likely \
                 already exited (state already cleaned)"
            );
        }

        tracing::info!("Stopped agent: {} (was PID: {})", key, pid);
        Ok(())
    }

    /// Check health of all running agents.
    pub async fn health_check_all(&self, state: &crate::state::NodeState) -> Vec<(String, bool)> {
        let mut results = Vec::new();
        // ADR-073: the process table is keyed by instance id, NOT
        // agent id. The loop variable name reflects that — previously
        // called `agent_id` it shadowed the slot field and made
        // multi-instance of the same package indistinguishable.
        for slot in state.running_slots() {
            let healthy = check_health(slot.pid).await;
            results.push((slot.instance_id, healthy));
        }
        results
    }

    /// Re-adopt orphan Runtime processes left running after a Node
    /// restart (ADR-055 §6.19).
    ///
    /// Scans the local process list for `acowork-runtime --agent-id {id}`
    /// command lines, and for every candidate whose agent is still in the
    /// install table rebuilds its [`AgentSlot`] so the reverse proxy can
    /// route `/agents/{id}/*` again. The `--work-dir` is re-derived from
    /// the install table (`{install_path}/workspace`) rather than parsed
    /// from the command line.
    ///
    /// Returns the agent_ids adopted (for the `node_readopted` diagnostic
    /// event). Residual processes for uninstalled agents are skipped, not
    /// killed — a best-effort scan never SIGKILLs on its own.
    pub async fn readopt_orphans(&self, state: &SharedNodeState) -> Vec<String> {
        let candidates = crate::process::reap::scan_runtime_processes().await;
        if candidates.is_empty() {
            tracing::debug!("Re-adopt: orphan scan found no Runtime candidates");
            return Vec::new();
        }

        let installed: HashMap<String, InstalledAgent> = {
            state.read().await.installed_agents.clone()
        };
        let (adopt, skip) = crate::process::reap::classify_candidates(candidates, &installed);

        for c in &skip {
            tracing::warn!(
                agent_id = %c.agent_id,
                pid = c.pid,
                "Re-adopt: skipping Runtime whose agent is not installed (residual process)"
            );
        }

        let mut adopted = Vec::new();
        for c in adopt {
            // ADR-055 §6.19 multi-instance guard: only adopt Runtimes
            // that talk to THIS node's broker. The scan sees every
            // acowork-runtime on the machine; when another Gateway
            // instance runs alongside (e.g. an isolated test home next
            // to the real install), its Runtimes carry a different
            // `--mqtt-port` and must not be stolen — a stolen Runtime
            // never goes online on our broker, so the agent looks dead
            // forever (and the other instance silently lost it).
            if c.mqtt_port != Some(self.mqtt_port.unwrap_or_default()) {
                tracing::warn!(
                    agent_id = %c.agent_id,
                    pid = c.pid,
                    runtime_mqtt_port = ?c.mqtt_port,
                    node_mqtt_port = ?self.mqtt_port,
                    "Re-adopt: skipping Runtime bound to a different broker (not this node's process)"
                );
                continue;
            }
            let key = c.instance_id.clone();
            let workspace = installed
                .get(&key)
                .map(|info| acowork_core::workspace::workspace_dir(&info.install_path))
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            // Reservation-first: a process the table already tracks (a
            // legitimately started one, or a second orphan for the same
            // instance) is never double-booked. Adopting over a live slot
            // is exactly how a duplicate process used to become
            // invisible to the table.
            let adopted_ok = state.read().await.track_running(AgentSlot {
                instance_id: key.clone(),
                agent_id: c.agent_id.clone(),
                pid: c.pid,
                started_at: chrono::Utc::now(),
                workspace,
                dev_mode: c.dev_mode,
                debug_port: None,
                http_port: c.http_port,
            });
            if !adopted_ok {
                tracing::warn!(
                    instance_id = %key,
                    agent_id = %c.agent_id,
                    pid = c.pid,
                    "Re-adopt: instance already tracked — leaving the residual process alone"
                );
                continue;
            }
            tracing::info!(
                instance_id = %key,
                agent_id = %c.agent_id,
                pid = c.pid,
                http_port = c.http_port,
                "Re-adopted orphan Runtime into node process table"
            );
            adopted.push(key);
        }
        adopted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    #[test]
    fn test_process_manager_new() {
        let mgr = ProcessManager::new(
            10,
            20,
            None,
            "127.0.0.1".to_string(),
            "test-node".to_string(),
            None,
            None,
        );
        assert_eq!(mgr.log_file_size_mb, 10);
        assert_eq!(mgr.log_file_count, 20);
    }

    #[tokio::test]
    async fn test_start_agent_not_installed() {
        let mgr = ProcessManager::new(
            10,
            20,
            None,
            "127.0.0.1".to_string(),
            "test-node".to_string(),
            None,
            None,
        );
        let state: SharedNodeState = Arc::new(RwLock::new(crate::state::NodeState::new(16)));
        let result = mgr
            .start_agent("", "com.test.unknown", &state, false, false)
            .await;
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn test_stop_agent_not_running() {
        let mgr = ProcessManager::new(
            10,
            20,
            None,
            "127.0.0.1".to_string(),
            "test-node".to_string(),
            None,
            None,
        );
        let state: SharedNodeState = Arc::new(RwLock::new(crate::state::NodeState::new(16)));
        let result = mgr.stop_agent("", "com.test.unknown", &state).await;
        assert!(result.is_err());
    }
}
