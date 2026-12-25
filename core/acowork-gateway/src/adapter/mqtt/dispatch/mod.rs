//! MQTT message dispatch (ADR-033).
//!
//! Handles incoming MQTT messages on the Gateway's broker connection.
//! Most topics are matched by topic pattern and either decoded as
//! `DataEnvelope` protobuf or treated as plain text where the payload is
//! genuinely a small textual signal (e.g. `http_endpoint`, agent `ready`).
//!
//! See `docs/zh/protocols/mqtt.md` §8 (Topic patterns).

mod cleanup;
mod enroll;
mod ledger;
mod reconcile;
mod topic;

pub use cleanup::{NodeCleanup, NodeRemoval, remove_node_records};
pub use ledger::{NODE_OFFLINE_REMOVAL_GRACE, NodeBootLedger, NodeReplayGuard};
pub use reconcile::{
    RECONCILE_INTERVAL_SECS, RECONCILE_STALE_GRACE_SECS, reconcile_running_agents,
    run_reconcile_loop,
};
pub use topic::topic_matches;

use std::sync::Arc;

use acowork_core::mqtt_proto::{DataEnvelope, data_envelope};
use acowork_core::operation::{OperationId, OperationState};
use acowork_core::{StructuredErrorBody, StructuredErrorCode};
use prost::Message as _;

use crate::http::proxy::SharedRuntimeHttpRegistry;
use crate::mqtt::agent_registry::SharedAgentRegistry;
use crate::mqtt::client::GatewayMqttClient;
use crate::mqtt::enrollment::{SharedEnrollmentTokenStore, SharedNodeTokenStore};
use crate::mqtt::node_control::NodeControlClient;
use crate::mqtt::node_registry::SharedNodeRegistry;
use crate::service::bootstrap::{SharedSubsystemReadinessRegistry, SubsystemId};
use crate::service::operation_store::SharedOperationStore;
use crate::startup::state::SharedState;

use enroll::process_enroll_message;
use ledger::node_ready_info_once;
use reconcile::track_running_agent_for_status;
use topic::{
    extract_agent_events_instance_id, extract_agent_id_from_inbox_topic,
    extract_agent_id_from_status_topic, extract_agent_id_from_workload_topic,
    extract_enroll_topic_node_id, extract_installed_topic_ids, extract_node_id_from_ready_topic,
    extract_node_id_from_status_topic,
};

/// Bundled dependencies for the MQTT dispatch layer.
///
/// Groups every optional dependency the dispatch handlers need so the
/// entry points stay narrow (`topic`, `payload`, `ctx`) and new
/// subsystems do not keep growing the argument list. All fields are
/// cheaply clonable (`Arc` / `Option<Arc>`), so a single context can
/// be shared across every message without ownership fights.
///
/// Constructed once by `Gateway::run` (see `gateway/mod.rs`) and cloned
/// per message into each dispatch task; tests build it via `Default`
/// and override only the fields they exercise.
#[derive(Clone)]
pub struct DispatchContext {
    /// Runtime HTTP port registry for the reverse proxy (ADR-033).
    pub runtime_http_registry: SharedRuntimeHttpRegistry,
    /// Agent online/offline registry (ADR-033).
    pub agent_registry: SharedAgentRegistry,
    /// Node registry — LWT-driven online state + retained info
    /// snapshots (ADR-055 §6.2).
    pub node_registry: SharedNodeRegistry,
    /// Gateway MQTT client for node-control plane replies (enrollment
    /// handshake, etc.). `None` in tests without a broker.
    pub mqtt_client: Option<Arc<GatewayMqttClient>>,
    /// Shared Gateway state.
    pub state: SharedState,
    /// Node control-plane client for correlating NodeEvent replies
    /// (ADR-055 §6.2).
    pub node_control: Option<NodeControlClient>,
    /// Enrollment token store (ADR-055 Phase 5a).
    pub enrollment_tokens: Option<SharedEnrollmentTokenStore>,
    /// Node token store (ADR-055 Phase 5a).
    pub node_tokens: Option<SharedNodeTokenStore>,
    /// ADR-087: node ownership table — the enroll accept path binds the
    /// enrollment token's creator as the node owner.
    pub node_owners: Option<crate::startup::ownership::SharedOwnershipStore>,
    /// ADR-087: agent ownership table — the retained-inventory clear
    /// path prunes rows for instances that no longer exist anywhere.
    pub agent_owners: Option<crate::startup::ownership::SharedOwnershipStore>,
    /// ADR-087 D7 / review M4: pending installs — committed to
    /// `agent_owners` when the instance's retained inventory lands,
    /// dropped when the Node reports the operation failed.
    pub pending_installs: Option<crate::startup::ownership::SharedPendingInstalls>,
    /// Whether enrollment-token validation is enforced (ADR-055 Phase 5a).
    pub auth_enabled: bool,
    /// ADR-087: default owner for resources with no interactive owner —
    /// the earliest-created admin (server scenario: whoever can start the
    /// Gateway on that machine is the admin). `None` only while no admin
    /// account exists yet — ADR-114 retired the mode in which the account
    /// system could be absent altogether. The two convergence points (enroll
    /// accept, first inventory landing) fall back to this so bypass
    /// paths (CLI-issued tokens, CLI installs) stop minting ownerless
    /// rows.
    pub default_owner: Option<String>,
    /// Subsystem readiness registry — receives `node.{id}` readiness
    /// transitions from `acowork/nodes/+/ready` (ADR-059 §7.2).
    pub bootstrap_registry: Option<SharedSubsystemReadinessRegistry>,
    /// Operation store — correlates NodeEvent replies to tracked
    /// mutation operations (ADR-059 §6).
    pub operation_store: Option<SharedOperationStore>,
    /// Replay guard — suppresses stale retained replays of offline
    /// signals from demoting freshly-reconnected nodes (ADR-059 §7.2).
    pub node_replay_guard: Arc<NodeReplayGuard>,
    /// Which node boots have already been served their autostart pass
    /// (ADR-059 §7.2.1). State, so it lives on the context rather than in
    /// process-global statics — see [`NodeBootLedger`].
    pub node_boot_ledger: Arc<NodeBootLedger>,
    /// Triggers an `acowork/desktop/inventory` publish whenever the
    /// aggregated `installed_agents` table mutates. `None` in tests
    /// that do not start the notifier; dispatcher code paths must
    /// `if let Some(t) = ctx.inventory_trigger { t.notify(); }` so the
    /// absence is harmless.
    pub inventory_trigger: Option<crate::mqtt::InventoryNotifierTrigger>,
    /// ADR-133 / G-001: per-node agent autostart. Boot constructs the
    /// service, attaches ownership + node-control, and clones this Arc
    /// into every dispatch context. `None` in tests that do not exercise
    /// the NodeReady autostart path.
    pub agent_autostart: Option<Arc<dyn crate::service::AgentAutostartService>>,
    /// ADR-134: TOFU pin table for reverse-tunnel device pubkeys. When
    /// `NodeEnroll.device_pubkey` is present, enroll cross-checks it here
    /// so a post-TOFU key swap cannot mint a node token.
    pub node_tunnel_pins: Option<std::sync::Arc<crate::adapter::node_tunnel::NodeTunnelPinStore>>,
}

impl Default for DispatchContext {
    fn default() -> Self {
        Self {
            runtime_http_registry: crate::http::proxy::new_shared_registry(),
            agent_registry: crate::mqtt::agent_registry::new_shared_registry(),
            node_registry: crate::mqtt::node_registry::new_shared_registry(),
            mqtt_client: None,
            state: Arc::new(tokio::sync::RwLock::new(
                crate::startup::state::GatewayState::new("/tmp/acowork-dispatch-default"),
            )),
            node_control: None,
            enrollment_tokens: None,
            node_tokens: None,
            node_owners: None,
            agent_owners: None,
            pending_installs: None,
            auth_enabled: false,
            default_owner: None,
            bootstrap_registry: None,
            inventory_trigger: None,
            operation_store: None,
            node_replay_guard: Arc::new(NodeReplayGuard::default()),
            node_boot_ledger: Arc::new(NodeBootLedger::default()),
            agent_autostart: None,
            node_tunnel_pins: None,
        }
    }
}

/// Unified MQTT message handler — called from the Gateway's MQTT callback.
///
/// `ctx` bundles every dependency the dispatch layer needs (see
/// [`DispatchContext`]); subsystems that a test does not wire are
/// simply `None` and their topics are logged and skipped.
pub fn handle_message(topic: &str, payload: &[u8], ctx: &DispatchContext) {
    handle_plaintext_message(topic, payload, ctx);
}

/// Handle a plain-text MQTT message (non-DataEnvelope payload).
///
/// Topics with simple text payloads rather than protobuf envelopes:
/// - `acowork/agents/+/http_endpoint` → registers Runtime HTTP port for reverse proxy
/// - `acowork/nodes/+/status` → updates NodeRegistry online/offline
///   (ADR-055 §6.2; plain text + LWT, same shape as agent status).
/// - `acowork/nodes/+/info` → protobuf `DataEnvelope<NodeInfo>`
///   metadata snapshot into the NodeRegistry (the payload IS an
///   envelope; routed here because the node topic family shares the
///   same dispatch surface).
/// - `acowork/nodes/+/enroll` → ADR-055 Phase 5a enrollment handshake
///   (protobuf `DataEnvelope<NodeEnroll>`); validated, then answered
///   with an `enroll_result` reply on the per-node result topic.
///
/// Agent status (`acowork/agents/+/status`) is decoded as a protobuf
/// `DataEnvelope<AgentStatus>` — see the dedicated arm below. The plain
/// text was retired when the auto-sleep subsystem was removed (Sept
/// 2026): the only on/off transition is now stop / start, and both
/// sides of that wire are protobuf.
///
/// This replaces the inline callback previously in `gateway/mod.rs`.
pub fn handle_plaintext_message(topic: &str, payload: &[u8], ctx: &DispatchContext) {
    if topic_matches("acowork/agents/+/http_endpoint", topic) {
        let agent_id = topic
            .strip_prefix("acowork/agents/")
            .and_then(|s| s.strip_suffix("/http_endpoint"))
            .unwrap_or("");
        if agent_id.is_empty() {
            tracing::warn!(
                topic,
                "http_endpoint topic matched but agent_id extraction failed"
            );
            return;
        }
        // ADR-055 D3: payload is now the full endpoint URL (e.g.
        // "http://127.0.0.1:54321") rather than a bare port. Surface
        // malformed payloads as warnings — without these, a bad payload
        // would cause the Gateway to 503 with no diagnostic trail.
        let endpoint = match std::str::from_utf8(payload) {
            Ok(s) => s.trim().to_string(),
            Err(e) => {
                tracing::warn!(
                    topic,
                    agent_id,
                    error = %e,
                    "http_endpoint payload is not valid UTF-8 — ignoring"
                );
                return;
            }
        };
        if endpoint.is_empty() {
            tracing::warn!(
                topic,
                agent_id,
                "http_endpoint payload is empty — Gateway will 503 every reverse-proxy request for this agent"
            );
            return;
        }
        let reg = ctx.runtime_http_registry.clone();
        let aid = agent_id.to_string();
        let aid_for_log = aid.clone();
        let endpoint_for_log = endpoint.clone();
        tokio::spawn(async move {
            reg.write().await.register(&aid, &endpoint);
        });
        tracing::info!(agent_id = %aid_for_log, endpoint = %endpoint_for_log, "Registered Runtime HTTP endpoint via MQTT");
    } else if topic_matches("acowork/agents/+/workload", topic) {
        // Per-agent usage snapshot (retained JSON, every 60 s). Cached on
        // `GatewayState::bot_workload`; `GET /api/dashboard/bot-workload`
        // ranks and pages it — the Dashboard never asks the Runtimes
        // one by one.
        let Some(instance_id) = extract_agent_id_from_workload_topic(topic) else {
            tracing::warn!(topic, "workload topic matched but instance_id extraction failed");
            return;
        };
        let Ok(snapshot) = serde_json::from_slice::<
            crate::model::bot_workload::BotWorkloadSnapshotWire,
        >(payload)
        else {
            tracing::debug!(topic, "workload payload is not the expected JSON — ignoring");
            return;
        };
        let state = ctx.state.clone();
        tokio::spawn(async move {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0);
            let snap =
                crate::model::bot_workload::BotWorkloadSnapshot::received(snapshot, now_ms);
            let mut gw = state.write().await;
            // 顺手清掉停报的：一只已经不在的 bot 的快照不该一直占着位置
            // （读的时候也会过滤，这里是内存卫生）。
            gw.bot_workload.retain(|_, s| !s.is_stale(now_ms));
            gw.bot_workload.insert(instance_id, snap);
        });
    } else if topic_matches("acowork/agents/+/inbox", topic) {
        // Per-agent 「most recent session」 snapshot (retained JSON, published
        // by the Runtime when it changes). Cached on `GatewayState::bot_inbox`
        // and folded into `GET /api/agents?with_inbox=1`, so a chat inbox is
        // one request instead of one per bot.
        let Some(instance_id) = extract_agent_id_from_inbox_topic(topic) else {
            tracing::warn!(topic, "inbox topic matched but instance_id extraction failed");
            return;
        };
        let Ok(snapshot) =
            serde_json::from_slice::<acowork_core::agent_inbox::BotInboxSnapshot>(payload)
        else {
            tracing::debug!(topic, "inbox payload is not the expected JSON — ignoring");
            return;
        };
        let state = ctx.state.clone();
        tokio::spawn(async move {
            let mut gw = state.write().await;
            gw.bot_inbox.insert(instance_id, snapshot);
        });
    } else if topic_matches("acowork/agents/+/status", topic) {
        // Decode the protobuf DataEnvelope<AgentStatus> on a detached
        // task — the handler does an async registry write, but
        // `handle_plaintext_message` is called from a sync MQTT callback
        // and must return promptly to avoid backing up the broker
        // dispatch loop.
        let instance_id = match extract_agent_id_from_status_topic(topic) {
            Some(id) => id,
            None => {
                tracing::warn!(
                    topic,
                    "agent status topic matched but instance_id extraction failed — ignoring"
                );
                return;
            }
        };
        let agent_registry = ctx.agent_registry.clone();
        let state = ctx.state.clone();
        let topic_owned = topic.to_string();
        let payload_owned = payload.to_vec();
        let id_for_task = instance_id.clone();
        tokio::spawn(async move {
            let envelope = match DataEnvelope::decode(payload_owned.as_slice()) {
                Ok(env) => env,
                Err(e) => {
                    tracing::warn!(
                        topic = %topic_owned,
                        instance_id = %id_for_task,
                        error = %e,
                        "agent status payload is not a DataEnvelope protobuf — ignoring"
                    );
                    return;
                }
            };
            let status = match envelope.payload {
                Some(data_envelope::Payload::AgentStatus(s)) => s,
                _ => {
                    tracing::warn!(
                        topic = %topic_owned,
                        instance_id = %id_for_task,
                        "DataEnvelope did not carry an AgentStatus payload — ignoring"
                    );
                    return;
                }
            };
            // Update the registry (authoritative online/offline source).
            agent_registry
                .write()
                .await
                .update_from_mqtt(&topic_owned, &payload_owned);
            // ADR-085: the envelope now carries the capability state
            // (`state`/`detail`) that the retired plaintext
            // `agents/{id}/ready` topic used to pin. Unknown enum values
            // (encoder from a newer version) decode to UNSPECIFIED, which
            // every consumer gates like OFFLINE.
            let lifecycle = acowork_core::mqtt_proto::AgentLifecycleState::try_from(status.state)
                .unwrap_or(acowork_core::mqtt_proto::AgentLifecycleState::Unspecified);
            // Drive running_agents to match the broker view.
            if status.online {
                track_running_agent_for_status(&state, &id_for_task).await;
                let mut gw = state.write().await;
                gw.set_agent_lifecycle(&id_for_task, lifecycle, &status.detail);
                if lifecycle == acowork_core::mqtt_proto::AgentLifecycleState::Failed {
                    // D3: startup failure is user-visible — log it at
                    // info (not just the UI) so server-side triage has
                    // the reason on record.
                    tracing::info!(
                        agent_id = %id_for_task,
                        detail = %status.detail,
                        "Runtime reported FAILED lifecycle state via MQTT"
                    );
                }
            } else {
                let mut gw = state.write().await;
                if gw.running_agents.contains_key(&id_for_task) {
                    tracing::info!(
                        agent_id = %id_for_task,
                        "agent status=offline — removing running_agents entry"
                    );
                    gw.running_agents.remove(&id_for_task);
                }
            }
        });
    } else if topic_matches("acowork/nodes/+/status", topic) {
        // ADR-055 §6.2: node online/offline (plain text + LWT,
        // same shape as the agent status topic). Feeds the
        // NodeRegistry — the local-node supervisor and (Phase 2b)
        // the lifecycle control plane read it.
        let reg = ctx.node_registry.clone();
        let topic_owned = topic.to_string();
        let payload_owned = payload.to_vec();
        tokio::spawn(async move {
            reg.write()
                .await
                .update_status_from_mqtt(&topic_owned, &payload_owned);
        });
        // ADR-059 §7.2: an offline status (LWT or graceful shutdown)
        // means the node's control channel is gone — demote its
        // readiness so dependent work stops hitting the dead channel.
        // The node re-announces `NodeReady` on its next (re)connect,
        // which re-marks it ready; `mark_booting` (not `mark_failed`)
        // keeps that path open. `node.{id}` is Optional — the demotion
        // must NOT drag the aggregated phase out of READY (a killed
        // remote node used to block every starting Desktop for the
        // whole offline-removal grace); the snapshot still re-publishes
        // with a fresh `version` so clients can refresh their node
        // topology in real time.
        if let Some(node_id) = extract_node_id_from_status_topic(topic) {
            let payload_text = String::from_utf8_lossy(payload);
            let trimmed = payload_text.trim();
            // Fleet-wide: a status tombstone is presence only. It does
            // not delete any node's agents. The same rule applies to
            // the PC node, the phone, and every other node. Agent data
            // changes when that node is online and publishes it.
            if trimmed.is_empty() {
                tracing::info!(
                    node_id,
                    "Node status retained cleared — presence only; agent data kept"
                );
                return;
            }
            let is_offline = trimmed == "offline";
            // Live online signals reset the replay guard so a stale
            // replayed `offline` (queued at subscribe time) cannot
            // demote a node that already reconnected and re-announced
            // (ADR-059 §7.2 replay race — see `NodeReplayGuard`).
            if !is_offline {
                ctx.node_replay_guard.mark_online(&node_id);
            }
            if is_offline && !ctx.node_replay_guard.is_replay(&node_id) {
                // ADR-059 §7.2: demote the node's readiness so
                // dependent work stops hitting the dead channel. The
                // node re-announces `NodeReady` on its next
                // (re)connect, which re-marks it ready;
                // `mark_booting` (not `mark_failed`) keeps that path
                // open. The registration below uses Optional — it
                // must match the first-registration kind in the
                // NodeReady handler (re-registering keeps the
                // recorded kind anyway; this is self-documentation).
                // The only true "this node went away" edge: the next
                // `NodeReady` is a new boot, so autostart owes one pass.
                ctx.node_boot_ledger.note_offline_edge(&node_id);
                if let Some(registry) = ctx.bootstrap_registry.as_ref() {
                    let subsystem = SubsystemId(format!("node.{}", node_id));
                    // Only demote when currently ready — a node that
                    // never announced NodeReady stays booting already.
                    if registry.state(&subsystem)
                        == Some(crate::service::bootstrap::SubsystemState::Ready)
                    {
                        let handle = registry.register(
                            subsystem.clone(),
                            crate::service::bootstrap::ReadinessKind::Optional,
                        );
                        handle.mark_booting(Some(format!("node '{node_id}' reported offline")));
                        // DEBUG: MQTT flaps demote/promote many times per
                        // minute; INFO here re-creates the log flood.
                        tracing::debug!(
                            node_id,
                            "Node offline — demoted node.{node_id} to booting (ADR-059 §7.2)"
                        );
                    }
                }
                // Offline is presence only. Do not arm a timer that
                // deletes this node's agents. A different node's
                // failure must not reach here and wipe the PC fleet,
                // and this node being unreachable is not an uninstall.
            }
        }
    } else if topic_matches("acowork/nodes/+/ready", topic) {
        // ADR-059 §7.2: Node control-plane readiness. The Node
        // publishes a retained DataEnvelope<NodeReady> after CONNECT +
        // control subscriptions; an empty retained payload means the
        // snapshot was cleared (Node shutdown / disconnect).
        let Some(node_id) = extract_node_id_from_ready_topic(topic) else {
            tracing::warn!(topic, "ready topic matched but node_id extraction failed");
            return;
        };
        let Some(registry) = ctx.bootstrap_registry.as_ref() else {
            tracing::debug!(
                topic,
                "NodeReady received but no bootstrap registry wired — dropping"
            );
            return;
        };
        let subsystem = SubsystemId(format!("node.{}", node_id));
        if payload.is_empty() {
            // Retained snapshot cleared (graceful shutdown or poll-task
            // disconnect clear). Demote to booting; NOT terminal — the
            // Node re-announces NodeReady on reconnect.
            //
            // Never register here: an empty retained payload must not
            // resurrect a node subsystem that the removal cleanup
            // (ADR-055 §6.13.3) just deregistered — the cleanup's own
            // empty-ready publish would otherwise re-create the ghost
            // it just removed and pin the aggregated phase in BOOTING.
            if registry.state(&subsystem).is_none() {
                tracing::debug!(
                    node_id,
                    "Empty NodeReady for unknown subsystem — ignored (no resurrection)"
                );
                return;
            }
            // Replay guard: the empty snapshot is retained, so the
            // broker replays it to a reconnecting Gateway. When it
            // arrives after the node's live re-announcement (status
            // online + NodeReady) the guard recognizes it as a stale
            // replay and skips the demotion — otherwise the node stays
            // demoted (its control gate keeps rejecting work) until
            // its next reconnect. Demote only a node that is currently
            // ready (a never-ready node is already BOOTING; a Failed
            // node must not be resurrected by a replay).
            if !ctx.node_replay_guard.is_replay(&node_id)
                && registry.state(&subsystem)
                    == Some(crate::service::bootstrap::SubsystemState::Ready)
            {
                let handle = registry.register(
                    subsystem.clone(),
                    crate::service::bootstrap::ReadinessKind::Optional,
                );
                handle.mark_booting(Some(format!(
                    "node '{node_id}' cleared NodeReady (offline)"
                )));
                tracing::debug!(
                    node_id,
                    "NodeReady retained cleared — demoted node.{node_id} to booting (ADR-059 §7.2)"
                );
            }
            return;
        }
        // A non-empty NodeReady is authoritative (live re-announcement
        // or a valid retained replay) — record it as an online signal
        // so subsequent stale replays are suppressed by the guard.
        ctx.node_replay_guard.mark_online(&node_id);
        // ADR-059 §7.2 (revised): node control planes register as
        // OPTIONAL subsystems. A node — local or remote — going
        // offline must NOT pin the aggregated phase in BOOTING: that
        // used to block every starting Desktop on "N/M required
        // ready" until the 120s offline-removal grace deregistered
        // the node. Node availability is surfaced through
        // `/api/nodes` and the per-node `is_ready` control gate, both
        // of which are kind-independent. Offline nodes still publish
        // a fresh bootstrap snapshot `version`, so clients refresh in
        // real time.
        let handle = registry.register(
            subsystem.clone(),
            crate::service::bootstrap::ReadinessKind::Optional,
        );
        let payload_owned = payload.to_vec();
        let node_id_owned = node_id.clone();
        // Autostart handles, cloned before the task below moves what it needs.
        let autostart_svc = ctx.agent_autostart.clone();
        let autostart_ledger = ctx.node_boot_ledger.clone();
        tokio::spawn(async move {
            let envelope = match DataEnvelope::decode(payload_owned.as_slice()) {
                Ok(e) => e,
                Err(e) => {
                    tracing::warn!(
                        node_id = %node_id_owned,
                        error = %e,
                        "Bad NodeReady envelope on node ready topic"
                    );
                    return;
                }
            };
            match envelope.payload {
                Some(data_envelope::Payload::NodeReady(ready)) => {
                    // Only the announcing node may mark ITS subsystem.
                    if ready.node_id != node_id_owned {
                        tracing::warn!(
                            announced = %ready.node_id,
                            topic_node = %node_id_owned,
                            "NodeReady node_id mismatch — ignoring"
                        );
                        return;
                    }
                    handle.mark_ready(Some(format!(
                        "node '{node_id_owned}' NodeReady (control plane up)"
                    )));
                    if node_ready_info_once(&node_id_owned) {
                        tracing::info!(
                            node_id = %node_id_owned,
                            protocol_version = ready.protocol_version,
                            "Node control plane ready (ADR-059 §7.2)"
                        );
                    } else {
                        tracing::debug!(
                            node_id = %node_id_owned,
                            protocol_version = ready.protocol_version,
                            "NodeReady re-assert (presence heartbeat)"
                        );
                    }
                    // "自启动": the bots whose preference is on come up
                    // with their node. Runs ONCE PER NODE BOOT — the 5 s
                    // presence re-assert must not re-trigger it (a pass is
                    // idempotent at the node, but an edge is the honest
                    // trigger, and a per-heartbeat round-trip is waste).
                    // Backgrounded: it waits for the retained inventory and
                    // then issues one control command.
                    if autostart_ledger.claim_autostart_pass(&node_id_owned, ready.boot_epoch)
                        && let Some(svc) = autostart_svc
                    {
                        let node_for_autostart = node_id_owned.clone();
                        tokio::spawn(async move {
                            svc.autostart_node_agents(&node_for_autostart).await;
                        });
                    }
                }
                _ => {
                    tracing::warn!(
                        node_id = %node_id_owned,
                        "Non-NodeReady envelope on node ready topic — ignoring"
                    );
                }
            }
        });
    } else if topic_matches("acowork/nodes/+/info", topic) {
        // ADR-055 §6.2: node metadata snapshot (protobuf
        // DataEnvelope<NodeInfo>, retained). Feeds the NodeRegistry.
        let reg = ctx.node_registry.clone();
        let topic_owned = topic.to_string();
        let payload_owned = payload.to_vec();
        tokio::spawn(async move {
            reg.write()
                .await
                .update_info_from_mqtt(&topic_owned, &payload_owned);
        });
    } else if topic_matches("acowork/nodes/+/lsps", topic) {
        // ADR-055 §6.7 (Phase 4): node-local LSP relay endpoint
        // (protobuf DataEnvelope<AvailableLsps>, retained — replaces
        // the deprecated `acowork/global/lsps`). Feeds the
        // NodeRegistry's `lsp_endpoint` slot, served via
        // `GET /api/agents/{id}/lsp-endpoint`.
        let reg = ctx.node_registry.clone();
        let topic_owned = topic.to_string();
        let payload_owned = payload.to_vec();
        tokio::spawn(async move {
            reg.write()
                .await
                .update_lsps_from_mqtt(&topic_owned, &payload_owned);
        });
    } else if topic_matches("acowork/nodes/+/enroll", topic) {
        // ADR-055 Phase 5a: node enrollment handshake. The Node
        // publishes a DataEnvelope<NodeEnroll> with its identity and
        // (when auth is enabled) a one-time enrollment token; the
        // Gateway validates, mints/reuses the long-lived node token,
        // records it, and replies on `enroll_result` (QoS 1).
        let Some(node_id) = extract_enroll_topic_node_id(topic) else {
            tracing::warn!(topic, "enroll topic matched but node_id extraction failed");
            return;
        };
        let reg = ctx.node_registry.clone();
        let mqtt_for_reply = ctx.mqtt_client.clone();
        let enroll_store = ctx.enrollment_tokens.clone();
        let node_store = ctx.node_tokens.clone();
        let node_owners_store = ctx.node_owners.clone();
        let default_owner = ctx.default_owner.clone();
        let node_tunnel_pins = ctx.node_tunnel_pins.clone();
        // `auth_enabled` is a Copy bool — hoist it out of the context
        // before the `'static` spawn so the task does not borrow `ctx`.
        let auth_enabled = ctx.auth_enabled;
        let payload_owned = payload.to_vec();
        tokio::spawn(async move {
            process_enroll_message(
                payload_owned,
                node_id,
                reg,
                mqtt_for_reply,
                enroll_store,
                node_store,
                node_owners_store,
                auth_enabled,
                default_owner,
                node_tunnel_pins,
            )
            .await;
        });
    } else if topic_matches("acowork/nodes/+/agents/+/events", topic) {
        // ADR-055 §6.2: per-agent NodeEvent result (protobuf envelope,
        // QoS 1). Correlate against in-flight node commands.
        let Some(control) = ctx.node_control.clone() else {
            tracing::debug!(
                topic,
                "Node agent event received but no NodeControlClient wired — dropping"
            );
            return;
        };
        let payload_owned = payload.to_vec();
        let topic_owned = topic.to_string();
        let op_store = ctx.operation_store.clone();
        // ADR-087 D7 / review M4: the pending-install ledger is keyed by
        // the instance id carried in this very topic — "ok" commits the
        // staged owner row, a terminal failure drops it (no orphan row).
        let pending_installs = ctx.pending_installs.clone();
        let agent_owners_for_events = ctx.agent_owners.clone();
        let instance_id = extract_agent_events_instance_id(topic);
        tokio::spawn(async move {
            match DataEnvelope::decode(payload_owned.as_slice()) {
                Ok(envelope) => {
                    if let Some(data_envelope::Payload::NodeEvent(event)) = envelope.payload {
                        // ADR-059 §6: correlate the reply back to the
                        // tracked mutation operation — install dispatch
                        // carries `operation_id` as the command's
                        // `request_id`. "ok" → Completed; "error" →
                        // Failed (uncertain: the client must re-check by
                        // operation id, never blindly retry);
                        // "in_progress" → Running.
                        if let Some(store) = op_store.as_ref() {
                            let op_id = OperationId::from(event.request_id.clone());
                            match event.status.as_str() {
                                "ok" => {
                                    store.transition(&op_id, OperationState::Completed, None, None);
                                    // ADR-087: install confirmed — commit
                                    // the staged owner row (no-op unless a
                                    // pending install exists for this id).
                                    if let (Some(pending), Some(owners), Some(iid)) = (
                                        pending_installs.as_ref(),
                                        agent_owners_for_events.as_ref(),
                                        instance_id.as_ref(),
                                    ) {
                                        crate::startup::ownership::commit_pending(
                                            pending, owners, iid,
                                        );
                                    }
                                }
                                "error" => {
                                    // ADR-087 D7 / review M4: a failed
                                    // install must not leave its owner row
                                    // behind — drop the staged pending.
                                    if let (Some(pending), Some(iid)) =
                                        (pending_installs.as_ref(), instance_id.as_ref())
                                    {
                                        crate::startup::ownership::drop_pending(pending, iid);
                                    }
                                    // Log the failure at WARN so a
                                    // failing install/upgrade is visible
                                    // in the Gateway log without needing
                                    // to correlate operation store state.
                                    tracing::warn!(
                                        node_id = %event.node_id,
                                        operation_id = %op_id,
                                        message = %event.message,
                                        "Node operation failed"
                                    );
                                    store.fail(
                                        &op_id,
                                        StructuredErrorBody {
                                            code: StructuredErrorCode::OperationUncertain,
                                            current_phase: None,
                                            phase_detail: if event.message.is_empty() {
                                                None
                                            } else {
                                                Some(event.message.clone())
                                            },
                                            retry_hint: None,
                                            operation_id: Some(op_id.clone()),
                                            last_known_phase: None,
                                            current_version: None,
                                            client_expected_version: None,
                                            lease_deadline_ms: None,
                                            endpoint: None,
                                            deadline_ms: None,
                                        },
                                    );
                                }
                                "in_progress" => {
                                    store.transition(&op_id, OperationState::Running, None, None);
                                }
                                _ => {}
                            }
                        }
                        control.handle_event(event).await;
                    }
                }
                Err(e) => {
                    tracing::warn!(topic = %topic_owned, error = %e, "Bad NodeEvent envelope on agent events topic");
                }
            }
        });
    } else if topic_matches("acowork/nodes/+/events", topic) {
        // ADR-055 §6.2: NODE-scoped NodeEvent result (protobuf envelope,
        // QoS 1). Same correlation table as the per-agent channel above —
        // the node addresses a reply there precisely when the command names
        // no single instance (`ensure_agents`, `ping`), so only the
        // request_id correlation applies: the operation/install bookkeeping
        // of the agent channel is keyed by instance id and has nothing to
        // attribute here. Without this branch (and the matching subscription
        // filter) those replies were dropped at the broker and every
        // node-scoped command timed out after `COMMAND_TIMEOUT`.
        let Some(control) = ctx.node_control.clone() else {
            tracing::debug!(
                topic,
                "Node event received but no NodeControlClient wired — dropping"
            );
            return;
        };
        let payload_owned = payload.to_vec();
        let topic_owned = topic.to_string();
        tokio::spawn(async move {
            match DataEnvelope::decode(payload_owned.as_slice()) {
                Ok(envelope) => {
                    if let Some(data_envelope::Payload::NodeEvent(event)) = envelope.payload {
                        control.handle_event(event).await;
                    }
                }
                Err(e) => {
                    tracing::warn!(topic = %topic_owned, error = %e, "Bad NodeEvent envelope on node events topic");
                }
            }
        });
    } else if topic_matches("acowork/nodes/+/agents/+/installed", topic) {
        // ADR-055 §6.5: per-agent installed-package inventory (retained).
        // Aggregates into GatewayState::installed_agents, replacing the
        // pre-hard-cut on-disk packages scan (L2-9). An empty retained
        // payload clears the entry (uninstall).
        let Some((node_id, agent_id)) = extract_installed_topic_ids(topic) else {
            tracing::warn!(topic, "installed topic matched but id extraction failed");
            return;
        };
        let state_for_installed = ctx.state.clone();
        let payload_owned = payload.to_vec();
        let node_id_owned = node_id.clone();
        // Empty retained payload drops the live inventory row only.
        // Do NOT prune `agent_owners` here. Offline cleanup (ADR-055
        // §6.13.3) publishes these empty retained messages for every
        // instance on a node that missed the grace window; treating
        // that echo as uninstall wiped `agent_owners.json` and Desktop
        // then hid the fleet (ADR-087 fail-closed). Explicit uninstall
        // still drops the row in the HTTP handler.
        // ADR-087 backstop: if the install's "ok" NodeEvent was lost
        // (QoS-1 drop, Gateway restart between dispatch and event), the
        // first inventory sighting still commits the staged owner row.
        let pending_installs_installed = ctx.pending_installs.clone();
        let agent_owners_installed = ctx.agent_owners.clone();
        // ADR-087 convergence point: instances that land with no staged
        // row (CLI install, direct MQTT dispatch — paths that bypass the
        // HTTP staging) are attributed to the default owner instead of
        // staying ownerless.
        let default_owner_installed = ctx.default_owner.clone();
        let node_owners_installed = ctx.node_owners.clone();
        // Inventory-change signal: every mutation to installed_agents
        // (install complete / retained replay / empty-payload clear)
        // must wake the publisher so subscribers (Desktop) refresh.
        let inventory_trigger = ctx.inventory_trigger.clone();
        let registry_for_installed = ctx.node_registry.clone();
        tokio::spawn(async move {
            // An empty retained payload is not a data sync. Apply it
            // only when this node is online and the instance is
            // actually hosted there (live uninstall). Offline, for
            // every node, leaves the inventory untouched; the next
            // online publish is what updates it.
            if payload_owned.is_empty() {
                let online = registry_for_installed
                    .read()
                    .await
                    .is_online(&node_id_owned);
                let mut gw = state_for_installed.write().await;
                let hosted_here = gw
                    .installed_agents
                    .get(&agent_id)
                    .is_some_and(|info| info.node_id == node_id_owned);
                if online && hosted_here {
                    gw.remove_installed(&agent_id);
                    if let Some(t) = inventory_trigger.as_ref() {
                        t.notify();
                    }
                    tracing::info!(node_id = %node_id_owned, agent_id, "Removed installed agent (online node cleared it)");
                } else {
                    tracing::debug!(
                        node_id = %node_id_owned,
                        agent_id,
                        online,
                        "Ignored empty installed clear — node offline or instance hosted elsewhere"
                    );
                }
                return;
            }
            let mut gw = state_for_installed.write().await;
            match DataEnvelope::decode(payload_owned.as_slice()) {
                Ok(envelope) => {
                    if let Some(data_envelope::Payload::InstalledAgentInfo(info)) = envelope.payload
                    {
                        // ADR-055 §3.2: an install completed (or a retained
                        // re-publish on node reconnect). Record whether this
                        // instance is NEW so cron triggers register exactly
                        // once (the async-install completion hook).
                        // ADR-073: the table is keyed by INSTANCE identity,
                        // and cron entries are instance-scoped too — a
                        // trigger registered under a package id would never
                        // resolve on the fire path.
                        let is_new = !gw.installed_agents.contains_key(&info.instance_id);
                        let Some(aid) = gw.upsert_installed_from_node(&node_id_owned, &info) else {
                            return;
                        };
                        if is_new
                            && let (Some(pending), Some(owners)) = (
                                pending_installs_installed.as_ref(),
                                agent_owners_installed.as_ref(),
                            )
                        {
                            crate::startup::ownership::commit_pending(
                                pending,
                                owners,
                                &info.instance_id,
                            );
                        }

                        // ADR-087: no staged row was committed (CLI /
                        // bypass install) and no owner row exists — mint
                        // one so the instance is never ownerless. Prefer
                        // the Gateway default owner; if that lookup is
                        // empty, take the hosting node's owner. Desktop
                        // fail-closes on a missing row (hides the agent)
                        // even when MQTT inventory is healthy — that is
                        // how a phone node's agents vanished after a
                        // Gateway restart while `user first-admin` was
                        // unset. Local mode still stays rowless when
                        // neither source exists.
                        //
                        // Not gated on `is_new`: a reconnect / retained
                        // re-publish after ownership was cleared must
                        // still heal.
                        let owner = owner_for_installed_instance(
                            default_owner_installed.as_ref(),
                            node_owners_installed.as_ref(),
                            &node_id_owned,
                        );
                        if let (Some(owner), Some(owners)) =
                            (owner, agent_owners_installed.as_ref())
                        {
                            let mut rec = crate::startup::ownership::OwnerRecord::new(Some(owner))
                                .with_node(Some(node_id_owned.clone()));
                            if info.agent_id
                                == crate::http::permission::DEFAULT_SHARED_AGENT_PACKAGE
                            {
                                rec.visibility = crate::startup::ownership::Visibility::Shared;
                            }
                            // `put_if_absent` is the whole check: an existing
                            // row (staged, healed on a previous pass, or
                            // transferred by an admin) is never overwritten.
                            crate::startup::ownership::lock(owners)
                                .put_if_absent(&info.instance_id, rec);
                        }

                        // ADR-055 §3.2 / S3.3: register the manifest-declared
                        // cron triggers on first install. The node no longer
                        // owns cron; the Gateway registers them once the
                        // install-completed inventory arrives. ADR-073: the
                        // trigger key is the INSTANCE identity — the same
                        // key the fire path resolves.
                        if is_new
                            && let Ok(manifest) =
                                acowork_core::AgentManifest::from_toml(&info.manifest_toml)
                        {
                            crate::service::cron::register_agent_cron_triggers(
                                &mut gw,
                                &info.instance_id,
                                &manifest,
                            );
                        }

                        if is_new {
                            tracing::info!(
                                node_id = %node_id_owned,
                                agent_id = %aid,
                                "Aggregated installed agent from node"
                            );
                            // Wake Desktop only on a real inventory edge.
                            // Re-publishes during MQTT flap must not
                            // refetch `/api/agents` thousands of times/min.
                            if let Some(t) = inventory_trigger.as_ref() {
                                t.notify();
                            }
                        }
                        // Unchanged retained re-publish: no log. A flapping
                        // node would otherwise DEBUG-spam under RUST_LOG=debug.
                    }
                }
                Err(e) => {
                    tracing::warn!(node_id = %node_id_owned, agent_id, error = %e, "Bad InstalledAgentInfo envelope on installed topic");
                }
            }
        });
    } else if topic == acowork_core::mqtt_proto::USER_PROFILES_CHANGED_TOPIC {
        // ADR-084 §决策 4b: the user service owns `user_profiles.json`; this
        // tells us our cached copy (and the `last_user_profile` the Runtimes
        // hold, ADR-042) is behind. Pull + republish in the background: this
        // handler runs on the MQTT poll loop and must not await HTTP.
        let state = ctx.state.clone();
        let version = String::from_utf8_lossy(payload).trim().to_string();
        tokio::spawn(async move {
            tracing::debug!(version, "user profile change signal received");
            crate::service::lifecycle::user_profile_sync::refresh(&state).await;
        });
    }
}

/// Who should own an instance that just landed in inventory with no
/// staged install row.
///
/// Default owner first (CLI / first-admin). If that is unset, the
/// hosting node's owner — a phone that enrolled under a user still
/// gets a row so Desktop does not hide the agent.
fn owner_for_installed_instance(
    default_owner: Option<&String>,
    node_owners: Option<&crate::startup::ownership::SharedOwnershipStore>,
    node_id: &str,
) -> Option<String> {
    if let Some(id) = default_owner.filter(|s| !s.is_empty()) {
        return Some(id.clone());
    }
    // One lock, taken and dropped here: the caller locks `agent_owners`
    // afterwards, so no two stores are ever held at once.
    let store = node_owners?;
    let guard = crate::startup::ownership::lock(store);
    guard.get(node_id).and_then(|r| r.owner_user_id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mqtt::enrollment::TokenValidation;
    use crate::startup::state::GatewayState;
    use std::sync::Arc;
    use tokio::sync::RwLock;

    fn test_state() -> SharedState {
        Arc::new(RwLock::new(GatewayState::new(
            "/tmp/acowork-dispatch-test-vault",
        )))
    }
    fn ctx_with_registry(
        registry: crate::service::bootstrap::SharedSubsystemReadinessRegistry,
    ) -> DispatchContext {
        DispatchContext {
            runtime_http_registry: crate::http::proxy::new_shared_registry(),
            agent_registry: crate::mqtt::agent_registry::new_shared_registry(),
            node_registry: crate::mqtt::node_registry::new_shared_registry(),
            state: test_state(),
            bootstrap_registry: Some(registry),
            ..Default::default()
        }
    }
    fn node_ready_payload(node_id: &str) -> Vec<u8> {
        let ready = acowork_core::mqtt_proto::NodeReady {
            node_id: node_id.to_string(),
            protocol_version: 1,
            boot_epoch: 1,
        };
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::NodeReady(ready)),
        };
        prost::Message::encode_to_vec(&envelope)
    }
    fn agent_status_payload(
        agent_id: &str,
        online: bool,
        state: acowork_core::mqtt_proto::AgentLifecycleState,
    ) -> Vec<u8> {
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::AgentStatus(
                acowork_core::mqtt_proto::AgentStatus {
                    agent_id: agent_id.to_string(),
                    online,
                    instance_id: agent_id.to_string(),
                    node_id: acowork_core::node::LOCAL_NODE_ID.to_string(),
                    state: state as i32,
                    detail: String::new(),
                },
            )),
        };
        prost::Message::encode_to_vec(&envelope)
    }
    #[tokio::test]
    async fn node_ready_replay_does_not_demote_reconnected_node() {
        // Regression for the ADR-059 §7.2 replay race: when the
        // Gateway MQTT client reconnects, the broker replays the
        // retained snapshot asynchronously. A stale EMPTY NodeReady
        // (the node cleared it on disconnect BEFORE the Gateway
        // subscribed) or a stale LWT offline can be delivered AFTER
        // the node's live re-announcement marked it ready. They must
        // not demote the node back to BOOTING — that would stick
        // bootstrap in BOOTING and the Runtime's LLM availability in
        // LOADING until the node's next reconnect.
        //
        // The fixture node id is `nytb` to mirror the unified topology
        // where every node is identified by its machine slug.
        let registry = crate::service::bootstrap::SubsystemReadinessRegistry::new_shared();
        let ctx = ctx_with_registry(registry.clone());
        // The Gateway MQTT client (re)connected — this is what makes
        // later offline signals candidates for stale retained replays.
        ctx.node_replay_guard.mark_gateway_reconnect();

        // Live re-announcement: retained non-empty NodeReady.
        handle_plaintext_message(
            "acowork/nodes/nytb/ready",
            &node_ready_payload("nytb"),
            &ctx,
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            registry.state(&SubsystemId("node.nytb".to_string())),
            Some(crate::service::bootstrap::SubsystemState::Ready)
        );

        // Stale replay: empty retained snapshot delivered late.
        handle_plaintext_message("acowork/nodes/nytb/ready", &[], &ctx);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            registry.state(&SubsystemId("node.nytb".to_string())),
            Some(crate::service::bootstrap::SubsystemState::Ready),
            "stale empty NodeReady replay must not demote a reconnected node"
        );

        // Stale replay: LWT offline delivered late.
        handle_plaintext_message("acowork/nodes/nytb/status", b"offline", &ctx);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            registry.state(&SubsystemId("node.nytb".to_string())),
            Some(crate::service::bootstrap::SubsystemState::Ready),
            "stale offline replay must not demote a reconnected node"
        );
    }
    #[tokio::test]
    async fn node_offline_demotes_when_not_a_replay() {
        // A genuine offline signal (no recent live online signal) must
        // still demote a ready node — the replay guard only suppresses
        // the reconnect window, not real LWT offlines (ADR-059 §7.2).
        let registry = crate::service::bootstrap::SubsystemReadinessRegistry::new_shared();
        let ctx = ctx_with_registry(registry.clone());
        let handle = registry.register(
            "node.nytb",
            crate::service::bootstrap::ReadinessKind::Optional,
        );
        handle.mark_ready(None);

        handle_plaintext_message("acowork/nodes/nytb/status", b"offline", &ctx);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            registry.state(&SubsystemId("node.nytb".to_string())),
            Some(crate::service::bootstrap::SubsystemState::Booting),
            "genuine offline must demote a ready node"
        );
    }
    #[tokio::test]
    async fn node_offline_demotes_even_after_gateway_reconnect_when_node_stayed_offline() {
        // The Gateway reconnected (replays exist) but the node never
        // re-announced — its offline signal is genuine and must still
        // demote (the guard requires a node online signal AFTER the
        // gateway reconnect).
        let registry = crate::service::bootstrap::SubsystemReadinessRegistry::new_shared();
        let ctx = ctx_with_registry(registry.clone());
        ctx.node_replay_guard.mark_gateway_reconnect();
        let handle = registry.register(
            "node.nytb",
            crate::service::bootstrap::ReadinessKind::Optional,
        );
        handle.mark_ready(None);

        handle_plaintext_message("acowork/nodes/nytb/status", b"offline", &ctx);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            registry.state(&SubsystemId("node.nytb".to_string())),
            Some(crate::service::bootstrap::SubsystemState::Booting),
            "offline must demote when the node never re-announced after the gateway reconnect"
        );
    }
    #[tokio::test]
    async fn node_offline_keeps_aggregate_phase_ready() {
        // Regression: a killed remote node used to demote its
        // `node.{id}` subsystem from Required+Ready to Booting, which
        // pinned the aggregated phase in BOOTING — every starting
        // Desktop waited on "N/M required ready" until the 120s
        // offline-removal grace deregistered the node. Node subsystems
        // are Optional now: the demotion must NOT move the aggregate
        // out of READY, while the snapshot keeps re-publishing (fresh
        // version) so clients refresh their node topology.
        let registry = crate::service::bootstrap::SubsystemReadinessRegistry::new_shared();
        let orchestrator = crate::service::bootstrap::BootstrapOrchestrator::new(
            "instance-A".into(),
            registry.clone(),
        );
        registry
            .register("vault", crate::service::bootstrap::ReadinessKind::Required)
            .mark_ready(None);
        registry
            .register(
                "publisher",
                crate::service::bootstrap::ReadinessKind::Required,
            )
            .mark_ready(None);
        let ctx = ctx_with_registry(registry.clone());

        // Node comes online through the real topic path — registered
        // as Optional and marked ready.
        handle_plaintext_message(
            "acowork/nodes/nytb/ready",
            &node_ready_payload("nytb"),
            &ctx,
        );
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_millis(500);
        while orchestrator.snapshot().phase
            != crate::service::bootstrap::orchestrator::BootstrapPhase::Ready
            && tokio::time::Instant::now() < deadline
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        assert_eq!(
            orchestrator.snapshot().phase,
            crate::service::bootstrap::orchestrator::BootstrapPhase::Ready
        );

        // Node is killed: the genuine offline demotes the node
        // subsystem itself…
        handle_plaintext_message("acowork/nodes/nytb/status", b"offline", &ctx);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            registry.state(&SubsystemId("node.nytb".to_string())),
            Some(crate::service::bootstrap::SubsystemState::Booting),
            "offline must still demote the node subsystem itself"
        );
        // …but the aggregated phase must stay READY.
        assert_eq!(
            orchestrator.snapshot().phase,
            crate::service::bootstrap::orchestrator::BootstrapPhase::Ready,
            "an offline node must not drag the aggregate out of READY"
        );
    }
    #[tokio::test]
    async fn empty_status_payload_is_presence_only_and_keeps_node_records() {
        // A cleared retained status says "this node is not talking right
        // now", NOT "uninstall it" (`a158c410`: a phone that could not reach
        // the broker used to wipe the PC fleet's inventory). Nothing is
        // deregistered and no record is dropped; the node re-announces
        // NodeReady on its next connect.
        let registry = crate::service::bootstrap::SubsystemReadinessRegistry::new_shared();
        let mut ctx = ctx_with_registry(registry.clone());
        let node_reg = crate::mqtt::node_registry::new_shared_registry();
        node_reg
            .write()
            .await
            .update_status_from_mqtt("acowork/nodes/nytb/status", b"online");
        ctx.node_registry = node_reg.clone();

        let handle = registry.register(
            "node.nytb",
            crate::service::bootstrap::ReadinessKind::Optional,
        );
        handle.mark_ready(None);

        handle_plaintext_message("acowork/nodes/nytb/status", &[], &ctx);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;

        assert_eq!(
            registry.state(&SubsystemId("node.nytb".to_string())),
            Some(crate::service::bootstrap::SubsystemState::Ready),
            "a cleared status is presence only — the node subsystem stays registered"
        );
        assert!(
            node_reg.read().await.get("nytb").is_some(),
            "a cleared status must not drop the node record"
        );
    }
    #[tokio::test]
    async fn empty_ready_does_not_resurrect_removed_subsystem() {
        // The cleanup's own empty-ready publish must not re-create the
        // subsystem it just removed (no resurrection): an empty ready
        // for an unknown subsystem is a no-op.
        let registry = crate::service::bootstrap::SubsystemReadinessRegistry::new_shared();
        let ctx = ctx_with_registry(registry.clone());

        handle_plaintext_message("acowork/nodes/ghost/ready", &[], &ctx);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        assert_eq!(
            registry.state(&SubsystemId("node.ghost".to_string())),
            None,
            "empty ready must not register a subsystem"
        );
    }
    #[tokio::test]
    async fn node_re_announcement_after_a_cleared_status_keeps_the_subsystem_ready() {
        // The clear → re-announce cycle a reconnecting node actually produces
        // must leave it registered and ready. Since the clear is
        // presence-only (see above) the recovery path has nothing to undo
        // first — this pins that the reconnect still works end to end.
        let registry = crate::service::bootstrap::SubsystemReadinessRegistry::new_shared();
        let ctx = ctx_with_registry(registry.clone());

        handle_plaintext_message("acowork/nodes/nytb/status", &[], &ctx);
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(
            registry.state(&SubsystemId("node.nytb".to_string())),
            None,
            "a cleared status must not register a node that never announced itself"
        );

        handle_plaintext_message(
            "acowork/nodes/nytb/ready",
            &node_ready_payload("nytb"),
            &ctx,
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            registry.state(&SubsystemId("node.nytb".to_string())),
            Some(crate::service::bootstrap::SubsystemState::Ready)
        );
    }
    #[tokio::test]
    async fn test_node_status_topic_updates_node_registry() {
        let http_reg = crate::http::proxy::new_shared_registry();
        let agent_reg = crate::mqtt::agent_registry::new_shared_registry();
        let node_reg = crate::mqtt::node_registry::new_shared_registry();
        let state = test_state();

        handle_plaintext_message(
            "acowork/nodes/local/status",
            b"online",
            &DispatchContext {
                runtime_http_registry: http_reg.clone(),
                agent_registry: agent_reg.clone(),
                node_registry: node_reg.clone(),
                state,
                ..Default::default()
            },
        );
        // handle_plaintext_message spawns a tokio task; wait for it.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert!(node_reg.read().await.is_online("local"));
    }
    #[tokio::test]
    async fn test_status_topic_auto_tracks_node_hosted_runtime() {
        let http_reg = crate::http::proxy::new_shared_registry();
        let agent_reg = crate::mqtt::agent_registry::new_shared_registry();
        let node_reg = crate::mqtt::node_registry::new_shared_registry();
        let state = test_state();

        let payload = agent_status_payload(
            "com.acowork.senior-engineer",
            true,
            acowork_core::mqtt_proto::AgentLifecycleState::SessionsReady,
        );
        handle_plaintext_message(
            "acowork/agents/com.acowork.senior-engineer/status",
            &payload,
            &DispatchContext {
                runtime_http_registry: http_reg.clone(),
                agent_registry: agent_reg.clone(),
                node_registry: node_reg.clone(),
                state: state.clone(),
                ..Default::default()
            },
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let gw = state.read().await;
        let entry = gw
            .running_agents
            .get("com.acowork.senior-engineer")
            .expect("node-hosted Runtime must be auto-tracked from its online status envelope");
        assert_eq!(entry.pid, 0, "node-hosted Runtime is tracked with pid=0");
        assert_eq!(
            entry.lifecycle,
            acowork_core::mqtt_proto::AgentLifecycleState::SessionsReady,
            "status.state must mirror into RunningAgentInfo.lifecycle"
        );
    }
    #[tokio::test]
    async fn test_status_unknown_state_degrades_to_unspecified() {
        let http_reg = crate::http::proxy::new_shared_registry();
        let agent_reg = crate::mqtt::agent_registry::new_shared_registry();
        let node_reg = crate::mqtt::node_registry::new_shared_registry();
        let state = test_state();

        // `state = 99` — a discriminant outside AgentLifecycleState
        // (simulates an encoder from a newer protocol version).
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::AgentStatus(
                acowork_core::mqtt_proto::AgentStatus {
                    agent_id: "com.acowork.senior-engineer".to_string(),
                    online: true,
                    instance_id: "com.acowork.senior-engineer".to_string(),
                    node_id: acowork_core::node::LOCAL_NODE_ID.to_string(),
                    state: 99,
                    detail: "from a newer runtime".to_string(),
                },
            )),
        };
        handle_plaintext_message(
            "acowork/agents/com.acowork.senior-engineer/status",
            &prost::Message::encode_to_vec(&envelope),
            &DispatchContext {
                runtime_http_registry: http_reg.clone(),
                agent_registry: agent_reg.clone(),
                node_registry: node_reg.clone(),
                state: state.clone(),
                ..Default::default()
            },
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let gw = state.read().await;
        let entry = gw
            .running_agents
            .get("com.acowork.senior-engineer")
            .expect("unknown state must not reject the envelope — the Runtime stays tracked");
        assert_eq!(
            entry.lifecycle,
            acowork_core::mqtt_proto::AgentLifecycleState::Unspecified,
            "unknown discriminant must decode to UNSPECIFIED, never a capability state"
        );
    }
    #[tokio::test]
    async fn test_status_offline_envelope_removes_tracked_runtime() {
        let http_reg = crate::http::proxy::new_shared_registry();
        let agent_reg = crate::mqtt::agent_registry::new_shared_registry();
        let node_reg = crate::mqtt::node_registry::new_shared_registry();
        let state = test_state();

        let ctx = DispatchContext {
            runtime_http_registry: http_reg.clone(),
            agent_registry: agent_reg.clone(),
            node_registry: node_reg.clone(),
            state: state.clone(),
            ..Default::default()
        };
        handle_plaintext_message(
            "acowork/agents/com.acowork.senior-engineer/status",
            &agent_status_payload(
                "com.acowork.senior-engineer",
                true,
                acowork_core::mqtt_proto::AgentLifecycleState::HttpReady,
            ),
            &ctx,
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        handle_plaintext_message(
            "acowork/agents/com.acowork.senior-engineer/status",
            &agent_status_payload(
                "com.acowork.senior-engineer",
                false,
                acowork_core::mqtt_proto::AgentLifecycleState::Offline,
            ),
            &ctx,
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;

        let gw = state.read().await;
        assert!(
            !gw.running_agents
                .contains_key("com.acowork.senior-engineer"),
            "online=false must remove the tracked Runtime (invariant 6)"
        );
    }
    #[tokio::test]
    async fn test_node_info_topic_updates_node_registry() {
        let http_reg = crate::http::proxy::new_shared_registry();
        let agent_reg = crate::mqtt::agent_registry::new_shared_registry();
        let node_reg = crate::mqtt::node_registry::new_shared_registry();
        let state = test_state();

        let info = acowork_core::mqtt_proto::NodeInfo {
            node_id: "gpu-1".to_string(),
            hostname: "h".to_string(),
            os: "macos".to_string(),
            arch: "aarch64".to_string(),
            node_version: "0.1.0".to_string(),
            protocol_version: 1,
            capabilities: vec![],
            max_agents: 16,
            agent_count: 0,
            http_endpoint: "http://127.0.0.1:19900".to_string(),
            node_name: "gpu-1".to_string(),
            ..Default::default()
        };
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::NodeInfo(info)),
        };
        let payload = prost::Message::encode_to_vec(&envelope);

        handle_plaintext_message(
            "acowork/nodes/gpu-1/info",
            &payload,
            &DispatchContext {
                runtime_http_registry: http_reg.clone(),
                agent_registry: agent_reg.clone(),
                node_registry: node_reg.clone(),
                state,
                ..Default::default()
            },
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let reg = node_reg.read().await;
        assert_eq!(
            reg.get("gpu-1").and_then(|n| n.node_name.clone()),
            Some("gpu-1".to_string())
        );
    }
    #[tokio::test]
    async fn test_node_lsps_topic_updates_node_registry() {
        let http_reg = crate::http::proxy::new_shared_registry();
        let agent_reg = crate::mqtt::agent_registry::new_shared_registry();
        let node_reg = crate::mqtt::node_registry::new_shared_registry();
        let state = test_state();

        let lsps = acowork_core::mqtt_proto::AvailableLsps {
            version: 1,
            endpoint: "http://192.168.1.10:19878".to_string(),
            ready: true,
        };
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::AvailableLsps(lsps)),
        };
        let payload = prost::Message::encode_to_vec(&envelope);

        handle_plaintext_message(
            "acowork/nodes/gpu-1/lsps",
            &payload,
            &DispatchContext {
                runtime_http_registry: http_reg.clone(),
                agent_registry: agent_reg.clone(),
                node_registry: node_reg.clone(),
                state,
                ..Default::default()
            },
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let reg = node_reg.read().await;
        assert_eq!(
            reg.get("gpu-1").and_then(|n| n.lsp_endpoint.clone()),
            Some("http://192.168.1.10:19878".to_string())
        );
    }
    fn temp_test_dir(name: &str) -> std::path::PathBuf {
        let dir = crate::test_support::unique_temp_dir(format!("dispatch-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }
    fn enroll_payload(node_id: &str, token: Option<&str>) -> Vec<u8> {
        let enroll = acowork_core::mqtt_proto::NodeEnroll {
            node_id: node_id.to_string(),
            os: "macos".to_string(),
            arch: "aarch64".to_string(),
            node_version: "0.1.0".to_string(),
            protocol_version: 1,
            capabilities: vec![],
            enrollment_token: token.unwrap_or("").to_string(),
            device_pubkey: String::new(),
        };
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::NodeEnroll(enroll)),
        };
        prost::Message::encode_to_vec(&envelope)
    }
    #[tokio::test]
    async fn enroll_handshake_end_to_end() {
        // Real broker + auth: enroll → node token minted → registry
        // record → enroll_result reply observed by the node client.
        let dir = temp_test_dir("e2e");
        let enrollment_store = crate::mqtt::new_shared_enrollment_store(&dir);
        let node_store = crate::mqtt::new_shared_node_token_store(&dir);
        let token = enrollment_store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .create_token(std::time::Duration::from_secs(3600), None);

        // Ephemeral, not a hand-picked constant kept disjoint from other test
        // files by a comment: see `crate::test_support`.
        let port = crate::test_support::free_port();
        let host = "127.0.0.1";
        let auth = crate::mqtt::broker::BrokerAuth {
            auth_enabled: true,
            enrollment_tokens: enrollment_store.clone(),
            node_tokens: node_store.clone(),
            publisher_token: "publisher-tok".to_string(),
            http_token: None,
        };
        let _handle = crate::mqtt::start_broker_with_auth(host, port, Some(auth), None)
            .expect("broker should start");

        // Gateway-side client: subscribes the persistent topics and
        // routes messages through handle_plaintext_message. The client
        // is created AFTER the callback (same set-after-connect pattern
        // as gateway/mod.rs), so the callback borrows it via a slot.
        let node_reg = crate::mqtt::node_registry::new_shared_registry();
        let state = test_state();
        let reg_for_cb = node_reg.clone();
        let state_for_cb = state.clone();
        let enroll_store_for_cb = enrollment_store.clone();
        let node_store_for_cb = node_store.clone();
        let dispatch_slot: std::sync::Arc<
            tokio::sync::Mutex<Option<Arc<crate::mqtt::GatewayMqttClient>>>,
        > = std::sync::Arc::new(tokio::sync::Mutex::new(None));
        let slot_for_cb = dispatch_slot.clone();
        let callback: crate::mqtt::MqttMessageCallback = Arc::new(move |topic, payload| {
            let slot = slot_for_cb.clone();
            let reg = reg_for_cb.clone();
            let state = state_for_cb.clone();
            let es = enroll_store_for_cb.clone();
            let ns = node_store_for_cb.clone();
            tokio::spawn(async move {
                let client = slot.lock().await.clone();
                crate::mqtt::dispatch::handle_plaintext_message(
                    &topic,
                    &payload,
                    &DispatchContext {
                        runtime_http_registry: crate::http::proxy::new_shared_registry(),
                        agent_registry: crate::mqtt::agent_registry::new_shared_registry(),
                        node_registry: reg.clone(),
                        mqtt_client: client,
                        state,
                        enrollment_tokens: Some(es),
                        node_tokens: Some(ns),
                        auth_enabled: true,
                        ..Default::default()
                    },
                );
            });
        });
        let gw_client =
            crate::mqtt::GatewayMqttClient::new_publisher_with_callback_and_credentials(
                host,
                port,
                callback,
                "gateway:publisher",
                "publisher-tok",
            )
            .await
            .expect("gateway client should connect");
        *dispatch_slot.lock().await = Some(Arc::new(gw_client.clone()));
        let _gw_client = gw_client;
        // Give the ConnAck subscription round a moment to settle.
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;

        // Node-side client: node:{id} username + enrollment token as
        // the CONNECT password; subscribes the result topic.
        use rumqttc::{AsyncClient, Incoming, MqttOptions, QoS};
        let mut mqttoptions = MqttOptions::new("node:gpu-1", host, port);
        mqttoptions.set_keep_alive(std::time::Duration::from_secs(5));
        mqttoptions.set_credentials("node:gpu-1".to_string(), token.clone());
        let (node_client, mut node_eventloop) = AsyncClient::new(mqttoptions, 10);
        let result_topic = acowork_core::node::node_enroll_result_topic("gpu-1");
        node_client
            .subscribe(&result_topic, QoS::AtLeastOnce)
            .await
            .expect("subscribe result topic");

        // Poll the node event loop in the background (this also flushes
        // the subscribe + pending publishes).
        let enroll_topic = acowork_core::node::node_enroll_topic("gpu-1");
        let enroll_msg = enroll_payload("gpu-1", Some(&token));
        let node_poll = tokio::spawn(async move {
            let mut saw_result = false;
            for _ in 0..100 {
                match node_eventloop.poll().await {
                    Ok(rumqttc::Event::Incoming(Incoming::Publish(p))) => {
                        if p.topic == result_topic {
                            saw_result = DataEnvelope::decode(p.payload.as_ref())
                                .ok()
                                .and_then(|e| e.payload)
                                .is_some_and(|p| {
                                    matches!(p, data_envelope::Payload::NodeEnrollResult(_))
                                });
                            if saw_result {
                                break;
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            saw_result
        });
        // The connection completes asynchronously, and the poll task above is
        // what drives it. A fixed sleep is a bet on the scheduler: under a full
        // parallel run the CONNECT is still in flight and the first publish
        // fails. Retry until the broker accepts it, bounded so a real breakage
        // still fails the test instead of hanging it.
        let publish_deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match node_client
                .publish(
                    &enroll_topic,
                    QoS::AtLeastOnce,
                    false,
                    enroll_msg.as_slice(),
                )
                .await
            {
                Ok(()) => break,
                Err(_) if tokio::time::Instant::now() < publish_deadline => {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
                Err(e) => panic!("publish enroll never accepted by the broker: {e:?}"),
            }
        }

        let saw_result = tokio::time::timeout(std::time::Duration::from_secs(10), node_poll)
            .await
            .expect("enroll reply must arrive")
            .expect("node poll task must not fail");
        assert!(
            saw_result,
            "node client should observe the enroll_result reply"
        );

        // Side effects: node token minted + persisted, registry record,
        // one-time enrollment token consumed.
        let node_token = node_store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get_token("gpu-1")
            .expect("node token minted")
            .to_string();
        assert_eq!(node_token.len(), 64);
        assert_eq!(
            node_reg
                .read()
                .await
                .get("gpu-1")
                .and_then(|n| n.node_token.clone())
                .as_deref(),
            Some(node_token.as_str())
        );
        assert_eq!(
            enrollment_store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .validate_token(&token),
            TokenValidation::Consumed
        );

        // Re-enrollment reuses the token and still completes
        // (idempotent), even without a fresh token. A fresh short-lived
        // client carries the re-enroll publish (the first node client's
        // eventloop task has already finished).
        let reused = enrollment_store
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .create_token(std::time::Duration::from_secs(3600), None);
        let mut re_mqttoptions = MqttOptions::new("node:gpu-1", host, port);
        re_mqttoptions.set_keep_alive(std::time::Duration::from_secs(5));
        // Reconnect with the minted node token — the realistic
        // re-enroll path after a Gateway restart.
        re_mqttoptions.set_credentials("node:gpu-1".to_string(), node_token.clone());
        let (re_client, mut re_eventloop) = AsyncClient::new(re_mqttoptions, 10);
        let second_payload = enroll_payload("gpu-1", Some(&reused));
        re_client
            .publish(
                &enroll_topic,
                QoS::AtLeastOnce,
                false,
                second_payload.as_slice(),
            )
            .await
            .expect("publish re-enroll");
        tokio::spawn(async move {
            for _ in 0..20 {
                if re_eventloop.poll().await.is_err() {
                    break;
                }
            }
        });
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        assert_eq!(
            node_store
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get_token("gpu-1")
                .expect("token preserved on re-enroll"),
            node_token.as_str(),
            "re-enroll must reuse the node token"
        );
    }
    #[tokio::test]
    async fn installed_inventory_aggregation_wakes_inventory_trigger() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::sync::Notify;

        let counter = Arc::new(AtomicUsize::new(0));
        let counter_for_cb = counter.clone();
        let inventory_trigger = crate::mqtt::InventoryNotifierTrigger::for_test(Notify::new());
        // Poll the test-side counter via a one-shot task: subscribe
        // via `notified()` and bump a sibling atomic on wake. This is
        // racey if the publish has already happened, so we register
        // the listener BEFORE feeding the dispatcher.
        let counter_for_task = counter_for_cb.clone();
        let inventory_trigger_for_task = inventory_trigger.clone();
        let listener = tokio::spawn(async move {
            // Wait in a loop so a single burst still registers.
            loop {
                inventory_trigger_for_task.notify.notified().await;
                counter_for_task.fetch_add(1, Ordering::SeqCst);
            }
        });

        let registry = crate::service::bootstrap::SubsystemReadinessRegistry::new_shared();
        let mut ctx = ctx_with_registry(registry);
        // Inject the trigger AFTER ctx_with_registry (which sets `..Default::default()`,
        // so inventory_trigger is None).
        ctx.inventory_trigger = Some(inventory_trigger.clone());

        // Build a valid InstalledAgentInfo envelope.
        let manifest_toml = "agent_id = \"com.acowork.test\"\n\
            version = \"1.0.0\"\n\
            name = \"Test\"\n\
            description = \"\"\n\
            author = \"\"\n\
            runtime_version = \"0.1.0\"";
        let info = acowork_core::mqtt_proto::InstalledAgentInfo {
            agent_id: "com.acowork.test".to_string(),
            version: "1.0.0".to_string(),
            name: "Test".to_string(),
            install_path: "/tmp/pkg/abc".to_string(),
            manifest_toml: manifest_toml.to_string(),
            instance_id: "1a1a1a1a-0000-4000-8000-000000000099".to_string(),
            identity: None,
        };
        let envelope = acowork_core::mqtt_proto::DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(
                acowork_core::mqtt_proto::data_envelope::Payload::InstalledAgentInfo(info),
            ),
        };
        let payload = prost::Message::encode_to_vec(&envelope);

        // Feed the dispatcher. The installed-topic matcher spawns an
        // async task; wait for the installed_agents table to populate
        // (then the notify() has already fired).
        let topic = acowork_core::node::node_agent_installed_topic(
            "node-test",
            "1a1a1a1a-0000-4000-8000-000000000099",
        );
        handle_message(&topic, &payload, &ctx);

        // Poll for either: (a) the trigger woke (counter > 0) or
        // (b) the installed_agents table populated. Either proves
        // the dispatcher path fired.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if counter_for_cb.load(Ordering::SeqCst) >= 1 {
                break;
            }
            let gw = ctx.state.read().await;
            if gw
                .installed_agents
                .contains_key("1a1a1a1a-0000-4000-8000-000000000099")
            {
                // Aggregation completed; the notify() that runs AFTER
                // upsert_installed_from_node must have been called.
                // Give the listener a brief moment to wake.
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                if counter_for_cb.load(Ordering::SeqCst) >= 1 {
                    break;
                }
                panic!(
                    "installed_agents was populated but inventory_trigger.notify() \
                     was never called — the dispatcher forgot to wake the notifier"
                );
            }
            drop(gw);
            if std::time::Instant::now() >= deadline {
                panic!(
                    "neither the inventory trigger nor the installed_agents table \
                     updated within 2s — dispatcher did not process the message"
                );
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        listener.abort();
    }
    #[tokio::test]
    async fn installed_inventory_empty_payload_wakes_inventory_trigger() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        let counter = Arc::new(AtomicUsize::new(0));
        let counter_for_cb = counter.clone();
        let inventory_trigger =
            crate::mqtt::InventoryNotifierTrigger::for_test(tokio::sync::Notify::new());
        let inventory_trigger_for_task = inventory_trigger.clone();
        let counter_for_task = counter.clone();
        let listener = tokio::spawn(async move {
            loop {
                inventory_trigger_for_task.notify.notified().await;
                counter_for_task.fetch_add(1, Ordering::SeqCst);
            }
        });

        // Seed an installed entry so `remove_installed` has something to drop.
        let registry = crate::service::bootstrap::SubsystemReadinessRegistry::new_shared();
        let mut ctx = ctx_with_registry(registry);
        ctx.inventory_trigger = Some(inventory_trigger.clone());
        {
            let mut gw = ctx.state.write().await;
            gw.add_installed(crate::startup::state::AgentInfo {
                instance_id: "1a1a1a1a-0000-4000-8000-000000000077".to_string(),
                agent_id: "com.acowork.to-remove".to_string(),
                version: "1.0.0".to_string(),
                name: "To Remove".to_string(),
                install_path: "/tmp/pkg/rm".to_string(),
                manifest: acowork_core::AgentManifest {
                    config: Default::default(),
                    labels: Vec::new(),
                    mcp_servers: Vec::new(),
                    agent_id: "com.acowork.to-remove".to_string(),
                    version: "1.0.0".to_string(),
                    name: "To Remove".to_string(),
                    role: None,
                    avatar: None,
                    builtin_avatar: None,
                    description: String::new(),
                    author: String::new(),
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
                node_id: "node-test".to_string(),
            });
        }

        // Live uninstall: the node is online and clears one instance.
        // An offline node sending the same empty payload must not get here.
        ctx.node_registry
            .write()
            .await
            .update_status_from_mqtt("acowork/nodes/node-test/status", b"online");
        let topic = acowork_core::node::node_agent_installed_topic(
            "node-test",
            "1a1a1a1a-0000-4000-8000-000000000077",
        );
        handle_message(&topic, &[], &ctx);

        // Wait until either the table loses the entry or the trigger fires.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            if counter_for_cb.load(Ordering::SeqCst) >= 1 {
                break;
            }
            let gw = ctx.state.read().await;
            if !gw
                .installed_agents
                .contains_key("1a1a1a1a-0000-4000-8000-000000000077")
            {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                if counter_for_cb.load(Ordering::SeqCst) >= 1 {
                    break;
                }
                panic!(
                    "installed_agents lost the entry but inventory_trigger.notify() \
                     was never called — dispatcher forgot to wake the notifier"
                );
            }
            drop(gw);
            if std::time::Instant::now() >= deadline {
                panic!("dispatcher did not process the empty-payload clear within 2s");
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }

        listener.abort();
    }
    #[tokio::test]
    async fn enroll_with_ownerless_token_falls_back_to_default_owner() {
        // A CLI-issued (or pre-admin) enrollment token carries no owner.
        // The enroll accept path must attribute the node to the default
        // owner instead of leaving it ownerless.
        let dir = temp_test_dir("enroll-default-owner");
        let tokens = crate::mqtt::new_shared_enrollment_store(&dir);
        let node_tokens = crate::mqtt::new_shared_node_token_store(&dir);
        let owners = crate::startup::ownership::new_shared_node_owners(&dir);
        let token = tokens
            .lock()
            .unwrap()
            .create_token(std::time::Duration::from_secs(60), None);
        process_enroll_message(
            enroll_payload("gpu-9", Some(&token)),
            "gpu-9".to_string(),
            crate::mqtt::node_registry::new_shared_registry(),
            None,
            Some(tokens),
            Some(node_tokens),
            Some(owners.clone()),
            true,
            Some("admin-1".to_string()),
            None,
        )
        .await;
        let rec = owners.lock().unwrap().get("gpu-9").cloned();
        assert_eq!(
            rec.and_then(|r| r.owner_user_id).as_deref(),
            Some("admin-1"),
            "ownerless token + default owner ⇒ bound node row"
        );
    }
    #[tokio::test]
    async fn enroll_attributes_owner_with_broker_auth_disabled() {
        // Regression: attribution must not depend on consuming the
        // enrollment token. With `[mqtt] auth_enabled = false` — the
        // single-machine default — `decide_enroll` never consumes a
        // token, so the previous `if consume_enrollment_token` guard
        // skipped attribution entirely and left the node ownerless.
        // `can_view` is fail-closed on a missing row (ADR-087 D7), so
        // the symptom was a device that is online, registered, and
        // absent from `GET /api/nodes` for the very account that
        // enrolled it — with nothing logged anywhere.
        let dir = temp_test_dir("enroll-attr-no-auth");
        let tokens = crate::mqtt::new_shared_enrollment_store(&dir);
        let node_tokens = crate::mqtt::new_shared_node_token_store(&dir);
        let owners = crate::startup::ownership::new_shared_node_owners(&dir);
        // What `POST /api/nodes/enrollment-tokens` mints for a signed-in
        // non-admin caller: the record carries its creator.
        let token = tokens.lock().unwrap().create_token(
            std::time::Duration::from_secs(60),
            Some("user-7".to_string()),
        );
        process_enroll_message(
            enroll_payload("phone-3", Some(&token)),
            "phone-3".to_string(),
            crate::mqtt::node_registry::new_shared_registry(),
            None,
            Some(tokens),
            Some(node_tokens),
            Some(owners.clone()),
            false,
            Some("admin-1".to_string()),
            None,
        )
        .await;
        let rec = owners.lock().unwrap().get("phone-3").cloned();
        assert_eq!(
            rec.and_then(|r| r.owner_user_id).as_deref(),
            Some("user-7"),
            "auth disabled ⇒ the token is not consumed, but its creator still owns the node \
             (and must win over `default_owner`)"
        );
    }
    #[tokio::test]
    async fn installed_landing_without_staged_row_gets_default_owner() {
        // A CLI install bypasses the HTTP staging (no pending row). The
        // first inventory sighting must still mint an owner row for the
        // default owner, with the hosting node denormalized.
        let registry = crate::service::bootstrap::SubsystemReadinessRegistry::new_shared();
        let mut ctx = ctx_with_registry(registry);
        let dir = temp_test_dir("landing-default-owner");
        ctx.agent_owners = Some(crate::startup::ownership::new_shared_agent_owners(&dir));
        ctx.default_owner = Some("admin-1".to_string());
        let info = acowork_core::mqtt_proto::InstalledAgentInfo {
            agent_id: "com.acowork.test".to_string(),
            version: "1.0.0".to_string(),
            name: "Test".to_string(),
            install_path: "/tmp/pkg/abc".to_string(),
            manifest_toml: "agent_id = \"com.acowork.test\"\nversion = \"1.0.0\"\n\
                name = \"Test\"\ndescription = \"\"\nauthor = \"\"\nruntime_version = \"0.1.0\""
                .to_string(),
            instance_id: "1a1a1a1a-0000-4000-8000-0000000000ab".to_string(),
            identity: None,
        };
        let envelope = acowork_core::mqtt_proto::DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(
                acowork_core::mqtt_proto::data_envelope::Payload::InstalledAgentInfo(info),
            ),
        };
        let payload = prost::Message::encode_to_vec(&envelope);
        let topic = acowork_core::node::node_agent_installed_topic(
            "node-landing",
            "1a1a1a1a-0000-4000-8000-0000000000ab",
        );
        handle_message(&topic, &payload, &ctx);
        let store = ctx.agent_owners.clone().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            {
                let guard = store.lock().unwrap();
                if let Some(rec) = guard.get("1a1a1a1a-0000-4000-8000-0000000000ab") {
                    assert_eq!(rec.owner_user_id.as_deref(), Some("admin-1"));
                    assert_eq!(rec.node_id.as_deref(), Some("node-landing"));
                    return;
                }
            }
            if std::time::Instant::now() > deadline {
                panic!("landing backstop did not mint an owner row within 2s");
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }
    #[tokio::test]
    async fn installed_landing_without_default_owner_stays_rowless() {
        // Local mode (default_owner None): no row is minted — ownerless
        // remains the correct "machine is the owner" semantics.
        let registry = crate::service::bootstrap::SubsystemReadinessRegistry::new_shared();
        let ctx = ctx_with_registry(registry);
        let dir = temp_test_dir("landing-no-default-owner");
        let owners = crate::startup::ownership::new_shared_agent_owners(&dir);
        // ctx is not mutated after construction in this harness; wire
        // the store by rebuilding the context fields directly.
        let mut ctx = ctx;
        ctx.agent_owners = Some(owners.clone());
        let info = acowork_core::mqtt_proto::InstalledAgentInfo {
            agent_id: "com.acowork.test".to_string(),
            version: "1.0.0".to_string(),
            name: "Test".to_string(),
            install_path: "/tmp/pkg/abc".to_string(),
            manifest_toml: "agent_id = \"com.acowork.test\"\nversion = \"1.0.0\"\n\
                name = \"Test\"\ndescription = \"\"\nauthor = \"\"\nruntime_version = \"0.1.0\""
                .to_string(),
            instance_id: "1a1a1a1a-0000-4000-8000-0000000000cd".to_string(),
            identity: None,
        };
        let envelope = acowork_core::mqtt_proto::DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(
                acowork_core::mqtt_proto::data_envelope::Payload::InstalledAgentInfo(info),
            ),
        };
        let payload = prost::Message::encode_to_vec(&envelope);
        let topic = acowork_core::node::node_agent_installed_topic(
            "node-rowless",
            "1a1a1a1a-0000-4000-8000-0000000000cd",
        );
        handle_message(&topic, &payload, &ctx);
        // Give the spawned task time to run, then assert no row appeared.
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        assert!(
            owners
                .lock()
                .unwrap()
                .get("1a1a1a1a-0000-4000-8000-0000000000cd")
                .is_none(),
            "no default owner ⇒ no minted row"
        );
    }
    #[tokio::test]
    async fn installed_landing_uses_node_owner_when_default_owner_missing() {
        const NODE_ID: &str = "1a1a1a1a-0000-4000-8000-00000000ab01";
        // Gateway restart with `user first-admin` unset used to leave
        // remote-node inventory ownerless; Desktop then hid the agents.
        let registry = crate::service::bootstrap::SubsystemReadinessRegistry::new_shared();
        let mut ctx = ctx_with_registry(registry);
        let dir = temp_test_dir("landing-node-owner");
        ctx.agent_owners = Some(crate::startup::ownership::new_shared_agent_owners(&dir));
        let nodes_dir = dir.join("nodes");
        std::fs::create_dir_all(&nodes_dir).unwrap();
        ctx.node_owners = Some(crate::startup::ownership::new_shared_node_owners(
            &nodes_dir,
        ));
        {
            // Same key and same shape the enroll handler writes
            // (`put_if_absent(&node_id, ...)` off the enroll topic), so this
            // fake store row stands in for a real enrollment: first
            // enrollment binds the token's creator as the node owner.
            let mut nodes = ctx.node_owners.as_ref().unwrap().lock().unwrap();
            nodes.put(
                NODE_ID,
                crate::startup::ownership::OwnerRecord::new(Some("node-owner-1".into())),
            );
        }
        let info = acowork_core::mqtt_proto::InstalledAgentInfo {
            agent_id: "com.acowork.test".to_string(),
            version: "1.0.0".to_string(),
            name: "Test".to_string(),
            install_path: "/tmp/pkg/abc".to_string(),
            manifest_toml: "agent_id = \"com.acowork.test\"\nversion = \"1.0.0\"\n\
                name = \"Test\"\ndescription = \"\"\nauthor = \"\"\nruntime_version = \"0.1.0\""
                .to_string(),
            instance_id: "1a1a1a1a-0000-4000-8000-0000000000ef".to_string(),
            identity: None,
        };
        let envelope = acowork_core::mqtt_proto::DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(
                acowork_core::mqtt_proto::data_envelope::Payload::InstalledAgentInfo(info),
            ),
        };
        let payload = prost::Message::encode_to_vec(&envelope);
        let topic = acowork_core::node::node_agent_installed_topic(
            NODE_ID,
            "1a1a1a1a-0000-4000-8000-0000000000ef",
        );
        handle_message(&topic, &payload, &ctx);
        let store = ctx.agent_owners.clone().unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        loop {
            {
                let guard = store.lock().unwrap();
                if let Some(rec) = guard.get("1a1a1a1a-0000-4000-8000-0000000000ef") {
                    assert_eq!(rec.owner_user_id.as_deref(), Some("node-owner-1"));
                    assert_eq!(rec.node_id.as_deref(), Some(NODE_ID));
                    return;
                }
            }
            if std::time::Instant::now() > deadline {
                panic!("node-owner backstop did not mint an owner row within 2s");
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// `acowork/agents/{id}/inbox`: the Runtime's retained snapshot lands in
    /// the Gateway cache, which is what `GET /api/agents?with_inbox=1` reads —
    /// so a chat inbox needs no downstream request at all. A payload that is
    /// not a snapshot must leave a good row alone instead of evicting it.
    #[tokio::test]
    async fn inbox_publish_lands_in_the_gateway_cache() {
        let ctx = ctx_with_registry(
            crate::service::bootstrap::SubsystemReadinessRegistry::new_shared(),
        );
        let snap = acowork_core::agent_inbox::BotInboxSnapshot::new(
            "s-1",
            Some("Quarterly review".to_string()),
            Some("2026-01-01T00:00:00Z".to_string()),
        );
        handle_plaintext_message(
            "acowork/agents/i-1/inbox",
            &serde_json::to_vec(&snap).unwrap(),
            &ctx,
        );
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            ctx.state.read().await.bot_inbox.get("i-1").cloned(),
            Some(snap.clone())
        );

        handle_plaintext_message("acowork/agents/i-1/inbox", b"not json", &ctx);
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        assert_eq!(
            ctx.state.read().await.bot_inbox.get("i-1").cloned(),
            Some(snap),
            "an unreadable publish must not erase the row it could not replace"
        );
    }
}
