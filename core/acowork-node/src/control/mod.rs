//! MQTT node control plane (ADR-055 §6.2).
//!
//! Topic family (see `acowork_core::node` for the builders):
//!
//! ```text
//! acowork/nodes/{id}/status                          plain "online"/"offline"
//!                                                    Retained + LWT (QoS 1)
//! acowork/nodes/{id}/info                            NodeInfo envelope Retained
//! acowork/nodes/{id}/events                          node-level NodeEvent
//! acowork/nodes/{id}/control/{cmd}                   node-level commands (ping)
//! acowork/nodes/{id}/agents/{aid}/control/{cmd}      agent lifecycle commands
//! acowork/nodes/{id}/agents/{aid}/events             per-agent NodeEvent
//! ```
//!
//! Ownership model (ADR-033 §5): the Gateway OWNS and publishes
//! commands; the Node OWNS and publishes execution results. Every
//! command carries a `request_id` echoed in the reply; QoS 1
//! duplicates are filtered by [`dedup::RequestDedup`].

pub mod commands;
pub mod daemon;
pub mod plane;
pub mod enroll;
pub mod incoming;
pub mod oneshot;
pub mod presence;
pub mod shutdown;
pub mod watchdog;
pub mod dedup;
pub mod install_exec;
pub mod mqtt;





use crate::config::NodeConfig;
use crate::identity::NodeIdentity;
use crate::state::{NodeState, SharedNodeState};

use mqtt::NodeMqttClient;

/// How often the daemon re-publishes the retained `info` heartbeat
/// (§6.15 — keeps `agent_count` / liveness fresh and lets the
/// Gateway detect "online but stuck" via timestamp).
pub(super) const INFO_HEARTBEAT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

/// ADR-113 follow-up: how often the node re-asserts the two retained
/// protocol-state signals `status=online` and `NodeReady`.
///
/// These are STATE, not one-shot events. Historically the ConnAck handler
/// published them exactly once (retained) and the 60 s heartbeat only
/// re-published `NodeInfo`. On a cold start the Gateway's SUBSCRIBE can
/// still be in flight when the node's first PUBLISH lands; if that
/// retained snapshot is missed, no later message ever repairs it — the
/// node process is running and healthy but is invisible in `GET /api/nodes`
/// and has `control_ready: false` forever. Only a *second* node process
/// (or a node reconnect) re-ran ConnAck and accidentally healed it.
///
/// Re-asserting periodically makes convergence depend on neither the
/// launcher nor the start order: any Gateway that subscribes at any time
/// sees the true topology within one interval. Both re-asserts are
/// idempotent downstream — `NodeRegistry::update_status_from_mqtt` only
/// stamps `online_since` on a false→true edge, and
/// `SubsystemReadinessRegistry::transition` is a no-op when already Ready,
/// so this does not bump the bootstrap snapshot version.
pub(super) const PRESENCE_REASSERT_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);

/// First re-assert lands quickly, so a cold start does not have to wait a
/// full interval before the node becomes an installable target.
pub(super) const PRESENCE_FIRST_DELAY: std::time::Duration = std::time::Duration::from_secs(1);

/// The node control plane daemon.
pub struct NodeControlPlane {
    config: NodeConfig,
    identity: NodeIdentity,
    state: SharedNodeState,
    client: NodeMqttClient,
    /// ADR-130: the same table the HTTP routes use, so shutdown can end every
    /// live PTY before the process exits.
    shell: crate::shell::SharedShellRegistry,
}

pub use crate::model::node_info::build_node_info;

/// §6.3.3 self-healing: compute and store the node's *current* public
/// host. With `advertise_host_auto` the LAN IP is re-detected on every
/// (re)connect and every heartbeat (a cheap interface enumeration), so
/// a laptop that switches Wi-Fi hotspots converges on the new address
/// within one heartbeat — no node restart, no Runtime restart. Detection
/// failure falls back to the configured `advertise_host` (127.0.0.1),
/// which keeps the control plane loopback-functional. With a fixed
/// `advertise_host` (remote deployments) the configured value is used
/// verbatim and this is a pure no-op.
pub(super) fn refresh_live_advertise_host<S: std::ops::Deref<Target = NodeState>>(
    state: S,
    config: &NodeConfig,
) -> String {
    let host = if config.advertise_host_auto {
        acowork_core::addr::detect_non_loopback_ipv4()
            .filter(|h| h != "127.0.0.1")
            .unwrap_or_else(|| config.advertise_host.clone())
    } else {
        config.advertise_host.clone()
    };
    let host = if host.is_empty() {
        config.advertise_host.clone()
    } else {
        host
    };
    *state
        .live_advertise_host
        .lock()
        .unwrap_or_else(|p| p.into_inner()) = host.clone();
    host
}


impl NodeControlPlane {
}

impl NodeControlPlane {
}

/// Process-wide event dispatcher — facade over
/// [`crate::middleware::common::mqtt_dispatcher`] (S2).
///
/// The publish seam itself is reusable middleware; only the LSP-relay
/// state publish stays here, because it delegates to the sidecar module.
pub(crate) mod dispatcher {
    pub use crate::middleware::common::mqtt_dispatcher::{
        clear_installed_info, clear_lsps_state, install, publish, publish_installed_info,
    };

    /// Publish the retained node-local LSP relay state (ADR-055 §6.7):
    /// the per-node `lsps` envelope + sidecar status topic. Delegates
    /// to [`crate::sidecar::publish_lsps_state`] with the process-wide
    /// shared handle (used by the sidecar supervisor's transitions).
    pub async fn publish_lsps_state(
        node_id: String,
        advertise_host: String,
        port: u16,
        ready: bool,
    ) -> Result<(), crate::error::NodeError> {
        let Some(shared) = crate::middleware::common::mqtt_dispatcher::shared_client() else {
            tracing::warn!("Node event dispatcher not installed — dropping lsps publish");
            return Ok(());
        };
        let client = shared.lock().await.clone();
        crate::sidecar::publish_lsps_state(&client, &node_id, &advertise_host, port, ready).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use prost::Message as _;
    use acowork_core::mqtt_proto::{data_envelope, DataEnvelope};
    use super::enroll::handle_enroll_result;
    use super::presence::node_ready_envelope;
    use crate::model::identity::EnrollmentState;
    use super::commands::handle_command;
    use acowork_core::mqtt_proto::NodeControlCommand;
    use super::incoming::parse_control_topic;
    use crate::model::identity::validate_rename_target;
    use super::watchdog::probe_health;
    use super::enroll::build_enroll_payload;
    use super::commands::agent_lifecycle_instance_id;
    use acowork_core::mqtt_proto::node_control_command;
    use acowork_core::node::NODE_PROTOCOL_VERSION;
    use acowork_core::node::{node_agent_control_topic, node_enroll_result_topic};
    use std::sync::Arc;
    use tokio::sync::RwLock;

    /// ADR-113: `NodeReady` is replayable state. The ConnAck bootstrap and
    /// the periodic presence re-assert share this builder — a wrong node id
    /// here would make every re-assert a no-op (the Gateway drops mismatched
    /// announcements), silently restoring the cold-start bug.
    #[test]
    fn node_ready_envelope_carries_the_announcing_node_id() {
        let bytes = prost::Message::encode_to_vec(&node_ready_envelope("node-113", 7));
        let decoded = DataEnvelope::decode(bytes.as_slice()).expect("NodeReady envelope decodes");
        match decoded.payload {
            Some(data_envelope::Payload::NodeReady(ready)) => {
                assert_eq!(ready.node_id, "node-113");
                assert_eq!(ready.protocol_version, 1);
                // The boot epoch is what separates a boot announcement
                // from the 5 s presence re-assert of the same boot — a
                // re-assert that lost it would read as a new boot.
                assert_eq!(ready.boot_epoch, 7);
            }
            other => panic!("unexpected payload: {other:?}"),
        }
    }

    fn ping_command() -> NodeControlCommand {
        NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-1".to_string(),
            command: Some(node_control_command::Command::Ping(Default::default())),
        }
    }

    /// ADR-073: any valid UUID works for lifecycle tests.
    const TEST_INSTANCE_ID: &str = "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d";

    fn start_command(instance_id: &str) -> NodeControlCommand {
        use acowork_core::mqtt_proto::NodeStart;
        NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-start".to_string(),
            command: Some(node_control_command::Command::Start(NodeStart {
                agent_id: "com.test.agent".to_string(),
                dev_mode: false,
                instance_id: instance_id.to_string(),
            })),
        }
    }

    fn test_state() -> SharedNodeState {
        Arc::new(RwLock::new(crate::state::NodeState::new(16)))
    }

    fn test_config() -> NodeConfig {
        let tmp = tempfile::tempdir().unwrap();
        NodeConfig {
            home: tmp.path().to_path_buf(),
            ..NodeConfig::default()
        }
    }

    // ── refresh_live_advertise_host (§6.3.3) ─────────────────────────

    #[tokio::test]
    async fn live_host_fixed_config_is_verbatim() {
        let state = test_state();
        let config = NodeConfig {
            advertise_host: "10.0.0.5".to_string(),
            advertise_host_auto: false,
            ..test_config()
        };
        let host = refresh_live_advertise_host(state.read().await, &config);
        assert_eq!(host, "10.0.0.5");
        // The live slot mirrors the configured host.
        assert_eq!(
            *state
                .read()
                .await
                .live_advertise_host
                .lock()
                .unwrap(),
            "10.0.0.5"
        );
    }

    #[tokio::test]
    async fn live_host_auto_is_consistent_and_nonempty() {
        let state = test_state();
        let config = NodeConfig {
            advertise_host: "127.0.0.1".to_string(),
            advertise_host_auto: true,
            ..test_config()
        };
        let host = refresh_live_advertise_host(state.read().await, &config);
        // Either a real LAN IP was detected, or detection failed and we
        // fell back to the placeholder — but never empty, and the shared
        // slot always matches what the caller uses for NodeInfo.
        assert!(!host.is_empty());
        assert_eq!(
            *state
                .read()
                .await
                .live_advertise_host
                .lock()
                .unwrap(),
            host
        );
    }

    #[tokio::test]
    async fn ping_answers_ok() {
        let state = test_state();
        let config = test_config();
        let reply = handle_command(&state, &config, &ping_command(), None).await;
        assert_eq!(reply.status, "ok");
        assert_eq!(reply.message, "pong");
        assert_eq!(reply.request_id, "req-1");
    }

    #[tokio::test]
    async fn control_gate_rejects_malformed_instance_id() {
        let state = test_state();
        let config = test_config();
        let reply = handle_command(&state, &config, &start_command("not-a-uuid"), None).await;
        // ADR-073: rejected at the gate — before any ProcessManager or
        // filesystem side effect — so the reply carries the validation
        // error, not a spawn attempt.
        assert_eq!(reply.status, "error");
        assert!(
            reply.message.contains("invalid instance_id"),
            "unexpected reply: {}",
            reply.message
        );
        assert!(reply.message.contains("not-a-uuid"));
    }

    #[tokio::test]
    async fn control_gate_rejects_empty_instance_id() {
        let state = test_state();
        let config = test_config();
        let reply = handle_command(&state, &config, &start_command(""), None).await;
        assert_eq!(reply.status, "error");
        assert!(reply.message.contains("invalid instance_id"));
    }

    #[tokio::test]
    async fn lifecycle_instance_id_extraction_maps_all_agent_commands() {
        use acowork_core::mqtt_proto::NodeStop;
        assert_eq!(
            agent_lifecycle_instance_id(Some(&node_control_command::Command::Start(
                acowork_core::mqtt_proto::NodeStart {
                    agent_id: "com.test.agent".to_string(),
                    dev_mode: false,
                    instance_id: TEST_INSTANCE_ID.to_string(),
                },
            ))),
            Some(TEST_INSTANCE_ID)
        );
        assert_eq!(
            agent_lifecycle_instance_id(Some(&node_control_command::Command::Stop(NodeStop {
                agent_id: "com.test.agent".to_string(),
                reason: String::new(),
                instance_id: TEST_INSTANCE_ID.to_string(),
            }))),
            Some(TEST_INSTANCE_ID)
        );
        // Node-scoped ping has no instance id → None.
        assert_eq!(
            agent_lifecycle_instance_id(Some(&node_control_command::Command::Ping(
                Default::default()
            ))),
            None
        );
    }

    #[tokio::test]
    async fn start_not_installed_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-2".to_string(),
            command: Some(node_control_command::Command::Start(
                acowork_core::mqtt_proto::NodeStart {
                    agent_id: "com.example".to_string(),
                    dev_mode: false,
                    // ADR-073: valid instance id so the test exercises the
                    // real not-installed path, not the validation gate.
                    instance_id: TEST_INSTANCE_ID.to_string(),
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        // The agent is not installed on this empty node → error (not
        // `not_implemented`, which was the Phase 2a placeholder).
        assert_eq!(reply.status, "error");
    }

    #[tokio::test]
    async fn install_without_source_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-3".to_string(),
            command: Some(node_control_command::Command::Install(
                acowork_core::mqtt_proto::NodeInstall {
                    agent_id: "com.example".to_string(),
                    package_url: String::new(),
                    local_path: String::new(),
                    dev_mode: false,
                    // ADR-073: valid instance id — the test targets the
                    // missing-source validation, not the UUID gate.
                    instance_id: TEST_INSTANCE_ID.to_string(),
                    ensure: false,
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
        assert!(reply.message.contains("package_url"));
    }

    // ── Install → gate admission (ADR-073 install atomicity) ─────────

    /// A gate with no worker running — the shape a handler test needs to
    /// observe *admission* without performing a real install.
    async fn gated_state() -> SharedNodeState {
        let state = test_state();
        state
            .write()
            .await
            .set_install_gate(crate::package::install_gate::InstallGate::new());
        state
    }

    fn install_command(
        instance_id: &str,
        agent_id: &str,
        local_path: &str,
        ensure: bool,
    ) -> NodeControlCommand {
        NodeControlCommand {
            node_id: "local".to_string(),
            request_id: uuid::Uuid::new_v4().to_string(),
            command: Some(node_control_command::Command::Install(
                acowork_core::mqtt_proto::NodeInstall {
                    agent_id: agent_id.to_string(),
                    package_url: String::new(),
                    local_path: local_path.to_string(),
                    dev_mode: false,
                    instance_id: instance_id.to_string(),
                    ensure,
                },
            )),
        }
    }

    /// The install regression from the triple-install incident: the
    /// front-end may ask twice, but a declarative request for a package
    /// this node already holds must not queue a second copy.
    #[tokio::test]
    async fn ensure_for_an_installed_package_is_not_queued() {
        let state = gated_state().await;
        let config = test_config();
        let existing = uuid::Uuid::new_v4().to_string();
        state.write().await.add_installed(crate::state::InstalledAgent {
            instance_id: existing.clone(),
            agent_id: "com.test.agent".to_string(),
            version: "1.0.0".to_string(),
            name: "Test".to_string(),
            install_path: "D:/tmp/sys".to_string(),
            manifest: acowork_core::AgentManifest::from_toml(
                r#"
                agent_id = "com.test.agent"
                version = "1.0.0"
                name = "Test"
                description = "t"
                author = "t"
                runtime_version = "0.1.0"
                [llm]
                provider = "openai"
                model = "gpt-4"
                "#,
            )
            .unwrap(),
        });

        let cmd = install_command(
            &uuid::Uuid::new_v4().to_string(),
            "com.test.agent",
            "D:/tmp/pkg.bot",
            true,
        );
        let reply = handle_command(&state, &config, &cmd, None).await;

        assert_eq!(reply.status, "ok");
        assert!(reply.message.contains("already satisfied"), "{}", reply.message);
        let gate = state.read().await.install_gate().unwrap();
        assert_eq!(gate.pending_len().await, 0);
        assert!(gate.is_idle().await);
    }

    fn ensure_command(instance_ids: &[String]) -> NodeControlCommand {
        NodeControlCommand {
            node_id: "local".to_string(),
            request_id: uuid::Uuid::new_v4().to_string(),
            command: Some(node_control_command::Command::EnsureAgents(
                acowork_core::mqtt_proto::NodeEnsureAgents {
                    instance_ids: instance_ids.to_vec(),
                    dev_mode: false,
                },
            )),
        }
    }

    /// A slot for an instance this node is not spawning (adopted / fixture).
    fn running_slot(instance_id: &str) -> crate::state::AgentSlot {
        crate::state::AgentSlot {
            instance_id: instance_id.to_string(),
            agent_id: "com.test.agent".to_string(),
            pid: 4242,
            started_at: chrono::Utc::now(),
            workspace: "D:/tmp/ws".to_string(),
            dev_mode: false,
            debug_port: None,
            http_port: 19_900,
        }
    }

    /// The declarative command answers from the node's OWN table, and the
    /// answer is a report, not a verdict: an instance already tracked is
    /// `already_running` (not a second spawn), an untracked one that is not
    /// installed is a per-instance `failed` entry rather than a command
    /// failure, and replaying the same set changes nothing. That report is
    /// what the Gateway logs on a boot pass, so its shape is a contract.
    #[tokio::test]
    async fn ensure_agents_converges_against_the_nodes_own_table() {
        let state = test_state();
        let config = test_config();
        let up = uuid::Uuid::new_v4().to_string();
        let absent = uuid::Uuid::new_v4().to_string();
        assert!(
            state.read().await.track_running(running_slot(&up)),
            "fixture: the instance must be tracked before the command"
        );

        let reply = handle_command(
            &state,
            &config,
            &ensure_command(&[up.clone(), absent.clone()]),
            None,
        )
        .await;

        assert_eq!(reply.status, "partial");
        let result: serde_json::Value =
            serde_json::from_str(reply.result_json.as_deref().expect("result_json"))
                .expect("result_json is JSON");
        assert_eq!(result["already_running"], 1, "{result}");
        assert_eq!(result["started"], 0, "{result}");
        assert_eq!(result["failed"].as_array().expect("failed[]").len(), 1, "{result}");
        assert_eq!(result["failed"][0]["instance_id"], absent.as_str());
        assert!(
            result["failed"][0]["error"]
                .as_str()
                .unwrap_or_default()
                .contains("not installed"),
            "{result}"
        );

        // Level-triggered: the same command again is the same answer, and
        // the tracked instance is still the one tracked instance.
        let again =
            handle_command(&state, &config, &ensure_command(std::slice::from_ref(&up)), None).await;
        assert_eq!(again.status, "ok");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(again.result_json.as_deref().unwrap())
                .unwrap()["already_running"],
            1
        );
        assert_eq!(state.read().await.agent_count(), 1);
        assert_eq!(state.read().await.slot(&up).map(|s| s.pid), Some(4242));
    }

    /// One instance id is one install: a replayed command coalesces into
    /// the queued job instead of queueing a second one.
    #[tokio::test]
    async fn replayed_install_command_coalesces_into_the_queued_job() {
        let state = gated_state().await;
        let config = test_config();
        let instance = uuid::Uuid::new_v4().to_string();
        let cmd = install_command(&instance, "com.test.agent", "D:/tmp/pkg.bot", false);

        let first = handle_command(&state, &config, &cmd, None).await;
        let second = handle_command(&state, &config, &cmd, None).await;

        // `in_progress` (not `ok`) — the job is only queued; the
        // terminal event arrives from the outcome sink once the gate has
        // processed it.
        assert_eq!(first.status, "in_progress");
        assert!(first.message.contains("queued"), "{}", first.message);
        assert_eq!(second.status, "in_progress");
        assert!(second.message.contains("already in progress"), "{}", second.message);
        assert_eq!(state.read().await.install_gate().unwrap().pending_len().await, 1);
    }

    /// ADR-073: two instance ids are two installs of one package — both
    /// are queued (serially), neither is refused.
    #[tokio::test]
    async fn two_instances_of_one_package_are_both_admitted() {
        let state = gated_state().await;
        let config = test_config();

        for _ in 0..2 {
            let cmd = install_command(
                &uuid::Uuid::new_v4().to_string(),
                "com.test.agent",
                "D:/tmp/pkg.bot",
                false,
            );
            let reply = handle_command(&state, &config, &cmd, None).await;
            assert_eq!(reply.status, "in_progress");
            assert!(reply.message.contains("queued"), "{}", reply.message);
        }

        assert_eq!(state.read().await.install_gate().unwrap().pending_len().await, 2);
    }

    /// Without a gate there is no install slot, so the command must fail
    /// loudly rather than vanish into an unserviced queue.
    #[tokio::test]
    async fn install_before_the_gate_exists_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = install_command(
            &uuid::Uuid::new_v4().to_string(),
            "com.test.agent",
            "D:/tmp/pkg.bot",
            false,
        );

        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
        assert!(reply.message.contains("install gate"), "{}", reply.message);
    }

    /// A malformed instance id is refused at admission — it must never
    /// reach the queue, where the landing directory is derived from it.
    #[tokio::test]
    async fn install_with_a_non_uuid_instance_is_refused() {
        let state = gated_state().await;
        let config = test_config();
        let cmd = install_command("com.test.agent", "com.test.agent", "D:/tmp/pkg.bot", false);

        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
        assert!(reply.message.contains("invalid instance_id"), "{}", reply.message);
        assert_eq!(state.read().await.install_gate().unwrap().pending_len().await, 0);
    }

    #[tokio::test]
    async fn empty_command_answers_error() {        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-4".to_string(),
            command: None,
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
    }

    #[tokio::test]
    async fn clone_source_not_installed_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-clone".to_string(),
            command: Some(node_control_command::Command::Clone(
                acowork_core::mqtt_proto::NodeClone {
                    agent_id: "com.example".to_string(),
                    new_agent_id: "com.example.clone".to_string(),
                    mode: "skeleton".to_string(),
                    instance_id: TEST_INSTANCE_ID.to_string(),
                    new_name: String::new(),
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
    }

    #[tokio::test]
    async fn upgrade_without_source_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-upgrade".to_string(),
            command: Some(node_control_command::Command::Upgrade(
                acowork_core::mqtt_proto::NodeUpgrade {
                    agent_id: "com.example".to_string(),
                    package_url: String::new(),
                    local_path: String::new(),
                    dev_mode: false,
                    instance_id: TEST_INSTANCE_ID.to_string(),
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
        assert!(reply.message.contains("package_url"));
    }

    #[tokio::test]
    async fn publish_prepare_not_installed_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-prepare".to_string(),
            command: Some(node_control_command::Command::PublishPrepare(
                acowork_core::mqtt_proto::NodePublishPrepare {
                    agent_id: "com.example".to_string(),
                    clean: false,
                    instance_id: TEST_INSTANCE_ID.to_string(),
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
    }

    #[tokio::test]
    async fn publish_build_not_installed_answers_error() {
        let state = test_state();
        let config = test_config();
        let cmd = NodeControlCommand {
            node_id: "local".to_string(),
            request_id: "req-build".to_string(),
            command: Some(node_control_command::Command::PublishBuild(
                acowork_core::mqtt_proto::NodePublishBuild {
                    agent_id: "com.example".to_string(),
                    output_dir: String::new(),
                    sign: false,
                    key_dir: String::new(),
                    instance_id: TEST_INSTANCE_ID.to_string(),
                },
            )),
        };
        let reply = handle_command(&state, &config, &cmd, None).await;
        assert_eq!(reply.status, "error");
    }

    #[test]
    fn control_topic_parsing() {
        assert_eq!(
            parse_control_topic("acowork/nodes/local/control/ping", "local"),
            Some(("local".to_string(), None))
        );
        assert_eq!(
            parse_control_topic(
                &format!("acowork/nodes/local/agents/{TEST_INSTANCE_ID}/control/start"),
                "local"
            ),
            Some(("local".to_string(), Some(TEST_INSTANCE_ID.to_string())))
        );
        // ADR-073: parse_control_topic is a routing decision only.
        // It accepts ANY non-empty `agents/{x}/control/{cmd}` segment;
        // UUID-shape validation is the handler's job (it can then
        // publish an error reply). A package-id topic that lacks the
        // `control` keyword still does not parse.
        assert_eq!(
            parse_control_topic(
                "acowork/nodes/local/agents/com.example/control/start",
                "local"
            ),
            Some(("local".to_string(), Some("com.example".to_string())))
        );
        // Other nodes' topics must not parse for us.
        assert_eq!(parse_control_topic("acowork/nodes/other/control/ping", "local"), None);
        // Non-control topics are ignored.
        assert_eq!(parse_control_topic("acowork/nodes/local/status", "local"), None);
        assert_eq!(parse_control_topic("acowork/nodes/local/info", "local"), None);
    }

    #[test]
    fn control_topic_construction_matches_parsing() {
        let topic = node_agent_control_topic("local", TEST_INSTANCE_ID, "start");
        assert_eq!(
            parse_control_topic(&topic, "local"),
            Some(("local".to_string(), Some(TEST_INSTANCE_ID.to_string())))
        );
    }

    #[test]
    fn rename_target_valid_slugs_are_accepted() {
        assert!(validate_rename_target("gpu-server", "gpu-2").is_ok());
        assert!(validate_rename_target("gpu-server", "gpu-server-2").is_ok());
    }

    #[test]
    fn rename_target_invalid_slug_is_rejected() {
        assert!(validate_rename_target("gpu-server", "Bad_Name").is_err());
        assert!(validate_rename_target("gpu-server", "-lead").is_err());
        assert!(validate_rename_target("gpu-server", "a").is_err());
        // "local" is the Gateway-direct agent placeholder — reserved
        // (ADR-075 D2).
        assert!(validate_rename_target("gpu-server", "local").is_err());
        // Consecutive hyphens are not a valid slug.
        assert!(validate_rename_target("gpu-server", "a--b").is_err());
    }

    #[test]
    fn rename_target_same_name_is_rejected() {
        let err = validate_rename_target("gpu-server", "gpu-server").unwrap_err();
        assert!(err.to_string().contains("already named"));
    }

    // ── ADR-055 Phase 5a enrollment ───────────────────────────────

    fn test_identity() -> NodeIdentity {
        NodeIdentity {
            node_id: "0f0e0d0c-0b0a-4009-8007-060504030201".to_string(),
            node_name: "gpu-1".to_string(),
            node_token: None,
            gateway_addr: None,
            enrollment: EnrollmentState::Created,
            created_at: chrono::Utc::now(),
            enrolled_at: None,
        }
    }

    fn enroll_result_envelope(node_token: &str, status: &str) -> Vec<u8> {
        let result = acowork_core::mqtt_proto::NodeEnrollResult {
            node_id: "0f0e0d0c-0b0a-4009-8007-060504030201".to_string(),
            node_token: node_token.to_string(),
            status: status.to_string(),
            message: "test reply".to_string(),
        };
        let envelope = DataEnvelope {
            version: 1,
            payload: Some(data_envelope::Payload::NodeEnrollResult(result)),
        };
        prost::Message::encode_to_vec(&envelope)
    }

    #[test]
    fn build_enroll_payload_with_token() {
        let config = NodeConfig {
            token: Some("tok-1234".to_string()),
            ..test_config()
        };
        let envelope = build_enroll_payload(&test_identity(), &config);
        let data_envelope::Payload::NodeEnroll(enroll) = envelope.payload.unwrap() else {
            panic!("expected NodeEnroll payload");
        };
        assert_eq!(enroll.node_id, "0f0e0d0c-0b0a-4009-8007-060504030201");
        assert_eq!(enroll.enrollment_token, "tok-1234");
        assert_eq!(enroll.protocol_version, NODE_PROTOCOL_VERSION);
        assert!(!enroll.capabilities.is_empty());
        assert!(!enroll.os.is_empty() && !enroll.arch.is_empty());
    }

    #[test]
    fn build_enroll_payload_without_credential_keeps_empty_token() {
        // No CLI token, no persisted node_token → the payload is still
        // built, with an empty credential: the Gateway decides (auth
        // off → mint the first token; auth on → reject). Staying
        // silent here would strand the node with no token, and the
        // fail-closed reverse proxy would 403 every request.
        let envelope = build_enroll_payload(&test_identity(), &test_config());
        let data_envelope::Payload::NodeEnroll(enroll) = envelope.payload.unwrap() else {
            panic!("expected NodeEnroll payload");
        };
        assert!(enroll.enrollment_token.is_empty());

        // Holds a node_token → the token doubles as the credential
        // (idempotent re-enrollment; the Gateway can re-sync its store
        // after a loss).
        let mut identity = test_identity();
        identity.node_token = Some("existing-token".to_string());
        let config = NodeConfig {
            token: None,
            ..test_config()
        };
        let envelope = build_enroll_payload(&identity, &config);
        let data_envelope::Payload::NodeEnroll(enroll) = envelope.payload.unwrap() else {
            panic!("expected NodeEnroll payload");
        };
        assert_eq!(enroll.enrollment_token, "existing-token");
        // The CLI-provided one-time token still wins over the persisted one.
        identity.node_token = Some("persisted-token".to_string());
        let config = NodeConfig {
            token: Some("tok-1234".to_string()),
            ..test_config()
        };
        let envelope = build_enroll_payload(&identity, &config);
        let data_envelope::Payload::NodeEnroll(enroll) = envelope.payload.unwrap() else {
            panic!("expected NodeEnroll payload");
        };
        assert_eq!(enroll.enrollment_token, "tok-1234");
    }

    #[tokio::test]
    async fn enroll_result_persists_node_token_once() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let identity = Arc::new(RwLock::new(test_identity()));
        let topic = node_enroll_result_topic(&identity.read().await.node_id);
        let payload = enroll_result_envelope("tok-node-0001", "ok");

        assert!(handle_enroll_result(&topic, &payload, &identity, home).await);
        assert_eq!(
            identity.read().await.node_token.as_deref(),
            Some("tok-node-0001")
        );
        // Persisted to disk.
        let loaded = NodeIdentity::load(home).unwrap().unwrap();
        assert_eq!(loaded.node_token.as_deref(), Some("tok-node-0001"));

        // Idempotent: a same-token reply is a no-op (no overwrite churn).
        let same = enroll_result_envelope("tok-node-0001", "ok");
        assert!(handle_enroll_result(&topic, &same, &identity, home).await);
        assert_eq!(
            identity.read().await.node_token.as_deref(),
            Some("tok-node-0001")
        );

        // The Gateway is authoritative: a re-enrollment that mints a
        // NEW token (its own store was lost) updates the local token.
        let renewed = enroll_result_envelope("tok-node-0002", "ok");
        assert!(handle_enroll_result(&topic, &renewed, &identity, home).await);
        assert_eq!(
            identity.read().await.node_token.as_deref(),
            Some("tok-node-0002"),
            "status=ok reply with a new token must re-sync the identity"
        );
        let loaded = NodeIdentity::load(home).unwrap().unwrap();
        assert_eq!(loaded.node_token.as_deref(), Some("tok-node-0002"));
    }

    #[tokio::test]
    async fn enroll_result_error_reply_does_not_write_token() {
        let tmp = tempfile::tempdir().unwrap();
        let identity = Arc::new(RwLock::new(test_identity()));
        let payload = enroll_result_envelope("", "error");
        assert!(handle_enroll_result(
            &node_enroll_result_topic("gpu-1"),
            &payload,
            &identity,
            tmp.path(),
        )
        .await);
        assert_eq!(identity.read().await.node_token, None);
    }

    #[tokio::test]
    async fn enroll_result_other_topic_is_ignored() {
        let identity = Arc::new(RwLock::new(test_identity()));
        assert!(!handle_enroll_result(
            "acowork/nodes/gpu-1/info",
            &[],
            &identity,
            std::path::Path::new("/tmp"),
        )
        .await);
    }

    #[test]
    fn probe_health_accepts_200_and_rejects_silent_peer() {
        use std::io::{Read, Write};

        // A responder that returns a real HTTP 200 line.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().unwrap();
            let mut buf = [0u8; 256];
            let _ = sock.read(&mut buf);
            sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
        });
        assert!(probe_health(port).is_ok());
        server.join().unwrap();

        // A peer that accepts the connection but never answers must
        // fail the probe (read timeout) — mirrors the hung-server
        // symptom where TCP handshakes succeed but no response comes.
        let silent = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let silent_port = silent.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let (_sock, _) = silent.accept().unwrap();
            // Outlives the probe by design; the handle is detached.
            std::thread::sleep(std::time::Duration::from_secs(2));
        });
        let t0 = std::time::Instant::now();
        assert!(probe_health(silent_port).is_err());
        assert!(
            t0.elapsed() < std::time::Duration::from_secs(5),
            "silent peer must fail via read timeout, not hang"
        );
    }
}

