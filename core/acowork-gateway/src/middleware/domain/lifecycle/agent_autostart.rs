//! Autostart — a bot whose preference is on comes up with its node.
//!
//! The preference is [`OwnerRecord::auto_start`](crate::gateway::ownership::OwnerRecord)
//! (default `true`, edited from the bot's permission dialog / Setup card).
//! It is Gateway policy applied over the control plane: the node spawns what
//! it is told and holds no auto-start rule of its own (ADR-055 §6.20 scope
//! note).
//!
//! # Declarative, not imperative
//!
//! This pass does NOT decide per instance whether to start it and then send
//! `start` for the ones it thinks are down. It sends the SET — "these bots
//! come up with your node" — as one `ensure_agents` command, and the node
//! applies it against its own process table, which is the only authoritative
//! view of what is running.
//!
//! That difference is the whole point. The old form read
//! `GatewayState::running_agents` — a projection of MQTT status that lags a
//! full spawn-and-connect — and used "not running there" as the precondition
//! for a non-idempotent `start`. Two passes inside one spawn window both saw
//! "not running" and both started the instance: two Runtime processes with
//! one instance identity, one MQTT client id, and a broker that kicked them
//! alternately (2026-12-02 storm). A declarative set has no such window:
//! re-applying it is a no-op, and the party that knows the truth is the party
//! that acts.
//!
//! # When it runs
//!
//! Once per node boot — the `NodeReady` edge, not every `NodeReady` message
//! (the node re-publishes that retained topic every 5 s as a presence
//! heartbeat). See `mqtt::dispatch::claim_autostart_pass`.
//!
//! Nothing here fails a node boot: a start the node rejects is reported in
//! the reply's `result_json` and logged; the user can start the bot by hand
//! and the preference stays exactly as they set it.
//!
//! A command that times out (`COMMAND_TIMEOUT`, 10 s — the node spawns the
//! set serially) needs no recovery either: the command is idempotent and
//! the node keeps converging the set after the reply window closes, so the
//! cost of a lost reply is a log line, not a missed start.

use std::sync::Mutex;

use crate::gateway::ownership::{self, SharedOwnershipStore};
use crate::gateway::state::GatewayState;
use crate::mqtt::node_control::NodeControlClient;
use crate::startup::state::SharedState;

/// Late-bound handles for [`GatewayAgentAutostart`].
struct AutostartDeps {
    owners: Option<SharedOwnershipStore>,
    control: Option<NodeControlClient>,
}

/// Production [`crate::service::AgentAutostartService`] — shared gateway
/// state plus late-bound ownership / node-control slots.
pub struct GatewayAgentAutostart {
    state: SharedState,
    deps: Mutex<AutostartDeps>,
}

impl GatewayAgentAutostart {
    pub fn new(state: SharedState) -> Self {
        Self {
            state,
            deps: Mutex::new(AutostartDeps {
                owners: None,
                control: None,
            }),
        }
    }
}

#[async_trait::async_trait]
impl crate::service::AgentAutostartService for GatewayAgentAutostart {
    fn attach(
        &self,
        owners: Option<SharedOwnershipStore>,
        control: Option<NodeControlClient>,
    ) {
        *self.deps.lock().unwrap_or_else(|e| e.into_inner()) = AutostartDeps { owners, control };
    }

    async fn autostart_node_agents(&self, node_id: &str) {
        let (owners, control) = {
            let guard = self.deps.lock().unwrap_or_else(|e| e.into_inner());
            (guard.owners.clone(), guard.control.clone())
        };
        // Free function — not the trait method (same name, different arity).
        self::autostart_node_agents(&self.state, owners, control.as_ref(), node_id).await;
    }
}

/// How long to wait for the node's retained inventory to land after
/// `NodeReady` (20 × 250 ms).
///
/// The inventory arrives as retained per-instance topics and `NodeReady` does
/// not queue behind them — a cold Gateway start has an empty
/// `installed_agents` table at the moment the ready message arrives. Without
/// the wait the pass computes an empty set on exactly the boot it exists for.
/// The wait ends as soon as the node has reported any inventory, so a node
/// with nothing installed does not stall it in the common case.
const INVENTORY_WAIT_TICKS: usize = 20;
const INVENTORY_WAIT_TICK: std::time::Duration = std::time::Duration::from_millis(250);

/// Ask `node_id` to bring up every installed instance whose preference is on.
pub async fn autostart_node_agents(
    state: &SharedState,
    owners: Option<SharedOwnershipStore>,
    control: Option<&NodeControlClient>,
    node_id: &str,
) {
    let Some(control) = control else {
        // No control plane (MQTT disabled / test context): there is no way
        // to ask the node to start anything.
        return;
    };

    let mut set = Vec::new();
    for tick in 0..=INVENTORY_WAIT_TICKS {
        if tick > 0 {
            tokio::time::sleep(INVENTORY_WAIT_TICK).await;
        }
        let (candidates, inventory_seen) = autostart_set(state, &owners, node_id).await;
        set = candidates;
        // "Inventory has arrived" — not "there is something to start". A
        // node whose bots are all switched off, or already up, is a
        // finished pass too; waiting out the full window for it would just
        // delay the (no-op) command.
        if inventory_seen {
            break;
        }
    }

    if set.is_empty() {
        tracing::debug!(
            node_id,
            "autostart: no instance on this node asks to come up with it"
        );
        return;
    }

    match control.ensure_agents(node_id, set.clone(), false).await {
        Ok(event) => tracing::info!(
            node_id,
            requested = set.len(),
            status = %event.status,
            result = event.result_json.as_deref().unwrap_or(""),
            "autostart pass finished"
        ),
        Err(e) => tracing::warn!(
            node_id,
            requested = set.len(),
            error = %e,
            "autostart: ensure_agents command failed"
        ),
    }
}

/// The policy set for `node_id`: instances installed there whose preference
/// is on, plus whether the node has reported inventory at all.
///
/// The set is a *policy* answer only — it says nothing about what is running,
/// which is exactly what makes it safe to re-send. A missing ownership row
/// means the caller never turned autostart off, so it counts as on (fail-open
/// here is the product default; the row is created on the first toggle).
async fn autostart_set(
    state: &SharedState,
    owners: &Option<SharedOwnershipStore>,
    node_id: &str,
) -> (Vec<String>, bool) {
    let gw = state.read().await;
    select_wanted(&gw, owners, node_id)
}

/// The selection rule, split out so it can be checked without a broker.
fn select_wanted(
    gw: &GatewayState,
    owners: &Option<SharedOwnershipStore>,
    node_id: &str,
) -> (Vec<String>, bool) {
    let mut store = ownership::lock_shared(owners);
    let mut seen = false;
    let wanted: Vec<String> = gw
        .installed_agents
        .values()
        .filter(|i| {
            if i.node_id != node_id {
                return false;
            }
            seen = true;
            store
                .as_mut()
                .and_then(|s| s.get(&i.instance_id).map(|r| r.auto_start))
                .unwrap_or(true)
        })
        .map(|i| i.instance_id.clone())
        .collect();
    (wanted, seen)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::ownership::{new_shared_agent_owners, OwnerRecord};
    use crate::gateway::state::AgentInfo;
    use tokio::sync::RwLock;

    fn manifest(agent_id: &str) -> acowork_core::AgentManifest {
        acowork_core::AgentManifest {
            config: Default::default(),
            labels: Vec::new(),
            mcp_servers: Vec::new(),
            agent_id: agent_id.to_string(),
            version: "1.0.0".to_string(),
            name: "Test Agent".to_string(),
            role: None,
            avatar: None,
            builtin_avatar: None,
            description: "test".to_string(),
            author: "test".to_string(),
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
        }
    }

    fn installed(instance_id: &str, node_id: &str) -> AgentInfo {
        AgentInfo {
            instance_id: instance_id.to_string(),
            agent_id: format!("pkg.{instance_id}"),
            version: "1.0.0".to_string(),
            name: "Test Agent".to_string(),
            install_path: format!("/tmp/pkg/{instance_id}"),
            manifest: manifest(&format!("pkg.{instance_id}")),
            node_id: node_id.to_string(),
        }
    }

    /// Default on + explicit off honored + node scoping — the whole
    /// selection rule, no broker needed.
    #[tokio::test]
    async fn selects_only_enabled_instances_on_this_node() {
        let dir = tempfile::tempdir().unwrap();
        let owners = new_shared_agent_owners(dir.path());
        let gw = RwLock::new(GatewayState::new(&dir.path().to_string_lossy()));
        {
            let mut g = gw.write().await;
            g.installed_agents.insert("a".into(), installed("a", "n-1"));
            g.installed_agents.insert("b".into(), installed("b", "n-1"));
            g.installed_agents.insert("d".into(), installed("d", "n-2"));
        }
        let mut off = OwnerRecord::new(Some("u-1".into()));
        off.auto_start = false;
        ownership::lock(&owners).put("b", off);

        let (picked, seen) = select_wanted(&*gw.read().await, &Some(owners), "n-1");
        // a: never touched ⇒ default on. b: switched off ⇒ skipped.
        // d: another node's instance ⇒ not this pass's business.
        assert_eq!(picked, vec!["a".to_string()]);
        assert!(seen, "the node has reported inventory");
    }

    /// No ownership store at all (feature disabled / bare Gateway) must mean
    /// "everything installed is enabled", never "start nothing".
    #[tokio::test]
    async fn absent_store_keeps_the_default_on() {
        let dir = tempfile::tempdir().unwrap();
        let gw = RwLock::new(GatewayState::new(&dir.path().to_string_lossy()));
        gw.write()
            .await
            .installed_agents
            .insert("a".into(), installed("a", "n-1"));
        let (picked, _) = select_wanted(&*gw.read().await, &None, "n-1");
        assert_eq!(picked.len(), 1);
    }

    /// The pass is a *policy* set: what the Gateway believes is running must
    /// not change it. This is what makes a duplicate or replayed command
    /// harmless — the set is identical whether the bots are up or down.
    #[tokio::test]
    async fn the_set_does_not_depend_on_what_is_running() {
        let dir = tempfile::tempdir().unwrap();
        let owners = new_shared_agent_owners(dir.path());
        let gw = RwLock::new(GatewayState::new(&dir.path().to_string_lossy()));
        gw.write()
            .await
            .installed_agents
            .insert("a".into(), installed("a", "n-1"));
        let before = select_wanted(&*gw.read().await, &Some(owners.clone()), "n-1").0;
        gw.write().await.running_agents.insert(
            "a".into(),
            crate::gateway::state::RunningAgentInfo {
                instance_id: "a".into(),
                agent_id: "pkg.a".into(),
                pid: 4242,
                started_at: chrono::Utc::now(),
                workspace: "/tmp".into(),
                node_id: "n-1".into(),
                lifecycle: acowork_core::mqtt_proto::AgentLifecycleState::SessionsReady,
                lifecycle_detail: String::new(),
                dev_mode: false,
                debug_state: crate::gateway::state::DebugState::Disabled,
                debug_port: None,
                workspace_config_json: None,
                current_embed_dim: None,
                migration: None,
            },
        );
        let after = select_wanted(&*gw.read().await, &Some(owners), "n-1").0;
        assert_eq!(before, after);
    }
}