//! Control-plane assembly (`acowork-node start`): identity, state, MQTT
//! client, subscriptions and the ConnAck bootstrap, then hand over to
//! `daemon::run_loop`.
//!
//! S3: moved out of `control/mod.rs` unchanged.

use std::sync::Arc;

use acowork_core::mqtt_proto::{DataEnvelope, NodeEvent, data_envelope};
use acowork_core::node::{
    node_agent_installed_topic, node_events_topic, node_info_topic, node_ready_topic,
    node_status_topic,
};
use rumqttc::{AsyncClient, QoS};
use tokio::sync::{Mutex, RwLock};

use super::NodeControlPlane;
use super::watchdog::spawn_http_watchdog;
use crate::adapter::mqtt::incoming::handle_incoming;
use crate::adapter::mqtt::presence::node_ready_envelope;
use crate::adapter::node_tunnel::GatewayUpstream;
use crate::middleware::common::mqtt_client::{
    NodeMqttClient, NodeMqttMessageCallback, SharedNodeMqttCredentials,
};
use crate::middleware::common::mqtt_dispatcher as dispatcher;
use crate::middleware::common::request_dedup::RequestDedup;
use crate::middleware::domain::agent_lifecycle::DaemonAgentLifecycle;
use crate::middleware::domain::install_exec;
use crate::middleware::domain::node_control::advertise::refresh_live_advertise_host;
use crate::middleware::domain::node_enrollment::enroll::{
    handle_enroll_result, publish_enroll, should_wait_for_enroll_reply, wait_for_enroll_reply,
};
use crate::model::config::NodeConfig;
use crate::model::error::NodeError;
use crate::model::identity::NodeIdentity;
use crate::model::node_info::build_node_info;
use crate::service::agent_lifecycle::{
    AgentLifecycleService, LaunchContext, RuntimeBridgeEndpoints,
};
use crate::state::SharedNodeState;

impl NodeControlPlane {
    /// Run the daemon: connect, bootstrap on every (re)connect,
    /// answer control commands, republish the info heartbeat, and
    /// shut down cleanly on Ctrl-C.
    pub async fn run(mut config: NodeConfig) -> Result<(), NodeError> {
        config.ensure_dirs()?;

        let gateway_addr = config.gateway_addr();
        let mut identity = NodeIdentity::load_or_create(
            &config.home,
            config.name.as_deref(),
            &gateway_addr,
            config.gw_id.as_deref(),
        )?;
        // ADR-134: mint/persist the tunnel device key before dialling.
        if identity.ensure_device_seed() {
            identity.save(&config.home)?;
        }
        let node_id = identity.node_id.clone();
        tracing::info!(
            node_id = %node_id,
            gateway = %gateway_addr,
            "Node Agent starting"
        );

        // ADR-055 Phase 5a: live CONNECT credential — starts as the
        // node_token (reconnect) or the enrollment token (first boot)
        // and is swapped to the node_token when the enroll_result
        // reply arrives (a consumed enrollment token would be rejected
        // on reconnect). Created before the tunnel so the tunnel's Hello
        // carries the same live credential (ADR-134 credential gate).
        let mqtt_credentials: SharedNodeMqttCredentials = Arc::new(Mutex::new(
            identity.node_token.clone().or_else(|| config.token.clone()),
        ));

        // ADR-134 + ADR-136: the Node's data path is a pair of **stable
        // local bridge ports** in front of a swappable upstream — the reverse
        // tunnel when the Gateway is reached over the relay, plain TCP when it
        // is directly reachable. Everything local dials the bridge for its
        // whole life (this Node's MQTT client, every spawned Runtime, the
        // Gateway HTTP callbacks), so a Gateway address change — a Wi-Fi
        // change, a LAN address that died and a relay that works — is an
        // upstream swap (`PATCH /node/gateway`), never a process restart that
        // would take every hosted Runtime and its in-flight turn with it.
        let signing_key = identity.device_signing_key()?;
        let ports_file = config.home.join("tunnel_bridge_ports.json");
        let initial_upstream = match config.gateway_tunnel.clone() {
            Some(url) => GatewayUpstream::Tunnel { url },
            None => GatewayUpstream::Direct {
                host: config.gateway_host.clone(),
                mqtt_port: config.gateway_mqtt_port,
                // Read before `config.gateway_http` is overwritten with the
                // bridge address below: the direct path needs the Gateway's
                // own HTTP port, explicit `--gateway-http` included.
                http_port: config.gateway_http_port(),
            },
        };
        let gateway_link = crate::adapter::node_tunnel::spawn_gateway_link(
            node_id.clone(),
            signing_key,
            config.proxy_port,
            mqtt_credentials.clone(),
            ports_file,
            initial_upstream,
        );
        // Wait for the link supervisor to bind its two loopback bridges and
        // publish their ports: the MQTT client below dials one, the Runtimes
        // and Gateway HTTP calls the other.
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(30);
        let (bridge_port, http_bridge_port) = loop {
            // Read each cell in its own statement: a tuple written as
            // one expression would keep both parking_lot guards alive
            // through the loop body (and its await).
            let mqtt = *gateway_link.mqtt_bridge_port.lock();
            let http = *gateway_link.gateway_http_bridge_port.lock();
            if let (Some(mqtt), Some(http)) = (mqtt, http) {
                break (mqtt, http);
            }
            if tokio::time::Instant::now() >= deadline {
                gateway_link.abort();
                return Err(NodeError::Config(
                    "gateway link: local bridges did not come up within 30s (is the Node's loopback port range usable?)"
                        .into(),
                ));
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        };
        let mqtt_host = "127.0.0.1".to_string();
        let mqtt_port = bridge_port;
        let http_base = format!("http://127.0.0.1:{http_bridge_port}");
        // The node's own Gateway HTTP calls (ADR-101 memory migration, etc.)
        // also go through the local bridge: the Gateway's own address is not
        // reachable from under the tunnel, and must not be baked in anyway.
        config.gateway_http = Some(http_base.clone());
        let runtime_endpoints = RuntimeBridgeEndpoints {
            mqtt_host: Some("127.0.0.1".into()),
            mqtt_port: Some(bridge_port),
            gateway_http_base: Some(http_base),
        };
        tracing::info!(
            bridge_port,
            http_bridge_port,
            "gateway link up; MQTT and Gateway HTTP callbacks will dial the local bridges"
        );

        let node_state = {
            let s = crate::state::NodeState::new(config.max_agents);
            // ADR-059 §7.2: stamp this boot. Before the install table is
            // rebuilt so `state.json` always carries the counter even if
            // the rebuild fails, and before the control plane exists so
            // the first `NodeReady` already reports the new value.
            s.begin_boot(&config.home);
            // Rebuild the local install table from the packages dir so a
            // restart re-discovers installed agents (ADR-055 §6.5).
            crate::middleware::domain::package::restore_installed_agents(
                &s,
                &config.packages_dir(),
            );
            s
        };
        let state: SharedNodeState = Arc::new(node_state);
        let dedup: Arc<Mutex<RequestDedup>> = Arc::new(Mutex::new(RequestDedup::default()));

        // ADR-055 §6.19: re-adopt orphan Runtimes left running after a
        // Node restart (a Node crash does NOT kill Runtimes, §6.10).
        // Runs AFTER the install table is restored (the adoption gate)
        // and BEFORE the reverse proxy starts, so `/agents/{id}/*`
        // routes immediately; it is also before the control-topic
        // subscription (which happens on ConnAck), so no start/stop
        // command races the reconciliation window (§6.19 point 5).
        let readopted = {
            let service = DaemonAgentLifecycle::new(config.clone(), state.clone());
            let ctx = LaunchContext {
                node_id: node_id.clone(),
                http_advertise_endpoint: Some(config.proxy_advertise_endpoint()),
                node_token: identity.node_token.clone(),
                // ADR-134: tunnel-mode readoption compares the candidate's
                // `--mqtt-port` against the bridge port the manager uses,
                // so the persisted bridge ports must be resolved before the
                // scan (they were, above).
                runtime_endpoints: runtime_endpoints.clone(),
            };
            service.readopt_orphans(&ctx).await
        };
        let readopted: Arc<Mutex<Option<Vec<String>>>> = Arc::new(Mutex::new(Some(readopted)));

        // Bootstrap (re-run on every ConnAck — clean_session means the
        // broker dropped our subscriptions on disconnect): publish
        // retained status=online + info, re-subscribe control filters,
        // mark identity enrolled, refresh the snapshot file.
        let bs_node_id = node_id.clone();
        let bs_config = config.clone();
        let bs_state = state.clone();
        let bs_identity = Arc::new(RwLock::new(identity.clone()));
        let bs_home = config.home.clone();
        let bs_gateway_addr = gateway_addr.clone();
        let bs_readopted = readopted.clone();
        // Cloned BEFORE the bootstrap closure moves it in — the
        // message callback (created after connect) also needs it.
        let dispatch_identity = bs_identity.clone();
        // The node HTTP server (proxy auth, Phase 5a) also reads the
        // live identity — cloned before message_callback moves it.
        let http_identity = bs_identity.clone();
        // The install executor reads the token per download, so it needs
        // its own handle (cloned before the bootstrap closure takes one).
        let install_identity = bs_identity.clone();
        // So does the memory migration pass: the credential is re-read per
        // retry round, because a first boot mints it WHILE the pass waits.
        let migration_identity = bs_identity.clone();

        // ADR-055 Phase 5a: the credential slot was created above (before the
        // tunnel spawn so Hello shares it). Clone for the enroll_result swap.
        let bs_credentials = mqtt_credentials.clone();
        // ADR-134: bumped by the message callback on every enroll_result it
        // consumes. A first-boot bootstrap (no node_token yet) waits on it
        // after publishing the enroll request, before announcing NodeReady,
        // so the Gateway never routes work to a node whose Runtime
        // credential handout would still be empty.
        let (enroll_replied_tx, bs_enroll_rx) = tokio::sync::watch::channel(0u64);
        let bootstrap = Arc::new(move |client: AsyncClient| {
            let node_id = bs_node_id.clone();
            let config = bs_config.clone();
            let state = bs_state.clone();
            let identity = bs_identity.clone();
            let home = bs_home.clone();
            let gateway_addr = bs_gateway_addr.clone();
            let readopted = bs_readopted.clone();
            let mut enroll_rx = bs_enroll_rx.clone();
            tokio::spawn(async move {
                let status_topic = node_status_topic(&node_id);
                let info_topic = node_info_topic(&node_id);

                if let Err(e) = client
                    .publish(
                        status_topic.clone(),
                        QoS::AtLeastOnce,
                        true,
                        "online".as_bytes(),
                    )
                    .await
                {
                    tracing::warn!(error = %e, "Failed to publish node status=online");
                }

                // §6.3.3: re-detect the live LAN IP on every (re)connect
                // and store it in shared state, so Start/Stop/heartbeat
                // publish NodeInfo with the CURRENT address (a Wi-Fi
                // hotspot switch is healed here without a restart).
                let live_host = refresh_live_advertise_host(&state, &config);
                let agent_count = state.agent_count() as u32;
                let info = build_node_info(
                    &identity.read().await.clone(),
                    &config,
                    &live_host,
                    agent_count,
                );
                let envelope = DataEnvelope {
                    gateway_id: String::new(),
                    epoch: String::new(),
                    version: 1,
                    payload: Some(data_envelope::Payload::NodeInfo(info)),
                };
                if let Err(e) = client
                    .publish(
                        info_topic,
                        QoS::AtLeastOnce,
                        true,
                        prost::Message::encode_to_vec(&envelope),
                    )
                    .await
                {
                    tracing::warn!(error = %e, "Failed to publish node info");
                }

                // ADR-055 §6.5: publish the retained installed-package
                // inventory so the Gateway can rebuild its installed_agents
                // view without scanning the packages dir (L2-9). Re-run on
                // every (re)connect because clean_session drops the broker's
                // retained set on a fresh broker.
                let installed: Vec<_> = state.installed_all();
                for entry in installed {
                    let Some(info) =
                        crate::middleware::domain::package::build_installed_info(&entry)
                    else {
                        continue;
                    };
                    let installed_topic = node_agent_installed_topic(&node_id, &entry.instance_id);
                    let envelope = DataEnvelope {
                        gateway_id: String::new(),
                        epoch: String::new(),
                        version: 1,
                        payload: Some(data_envelope::Payload::InstalledAgentInfo(info)),
                    };
                    if let Err(e) = client
                        .publish(
                            installed_topic,
                            QoS::AtLeastOnce,
                            true,
                            prost::Message::encode_to_vec(&envelope),
                        )
                        .await
                    {
                        tracing::warn!(error = %e, "Failed to publish installed-agent info");
                    }
                }

                // ADR-055 §6.7: re-assert the retained per-node LSP
                // relay endpoint on every (re)connect — clean_session
                // drops the broker's retained set on a fresh broker,
                // and the sidecar supervisor's transition publishes may
                // have happened before this ConnAck. Ready state comes
                // from the shared process state (None → unavailable).
                let lsp_ready = state
                    .lsp_relay_process()
                    .as_ref()
                    .map(|p| p.ready)
                    .unwrap_or(false);
                if let Err(e) = crate::middleware::domain::sidecar::publish_lsps_state(
                    &client,
                    &node_id,
                    &config.advertise_host,
                    config.lsp_relay_port,
                    lsp_ready,
                )
                .await
                {
                    tracing::warn!(error = %e, "Failed to publish node LSP relay state");
                }

                // ADR-055 Phase 5a: request a long-lived node token.
                // Idempotent on every (re)connect — a node that already
                // holds a token presents it so the Gateway can re-sync
                // its store (one-shot enrollment would strand a node
                // with an orphaned token after a Gateway store loss).
                // Snapshot first: an argument temporary (guard) would
                // otherwise live across the awaited publish and stall
                // the identity writer (261a8f77 lock-discipline class).
                let identity_snapshot = identity.read().await.clone();
                let had_token = identity_snapshot.node_token.is_some();
                let enroll_cursor = *enroll_rx.borrow();

                // Control subscriptions: node-level + agent-level.
                //
                // ADR-134: SUBSCRIBE **before** PUBLISH enroll. The session
                // uses clean_session, so an enroll_result the broker routes
                // before this SUBSCRIBE is processed is dropped — the
                // first-boot node then never receives its node_token and
                // the Gateway rejects every credential it hands out.
                // rumqttc queues in order, so the broker sees the
                // SUBSCRIBEs before the PUBLISH below.
                for filter in [
                    format!("acowork/nodes/{node_id}/control/#"),
                    format!("acowork/nodes/{node_id}/agents/+/control/#"),
                    // ADR-055 Phase 5a: enrollment reply (own node).
                    format!("acowork/nodes/{node_id}/enroll_result"),
                ] {
                    if let Err(e) = client.subscribe(filter, QoS::AtLeastOnce).await {
                        tracing::warn!(error = %e, "Failed to subscribe node control filter");
                    }
                }

                let enroll_sent = publish_enroll(&client, &identity_snapshot, &config).await;

                // ADR-134: a first boot has no credential until the
                // Gateway answers enroll. Wait (bounded) for that reply
                // before announcing NodeReady so the Gateway does not
                // hand out Runtime credentials for a node that has none.
                // Already-enrolled reconnects do not wait; a rejected or
                // timed-out enrollment keeps the legacy behavior (warn
                // and publish NodeReady anyway).
                if should_wait_for_enroll_reply(had_token, enroll_sent) {
                    let replied = wait_for_enroll_reply(
                        &mut enroll_rx,
                        enroll_cursor,
                        std::time::Duration::from_secs(5),
                    )
                    .await;
                    if replied {
                        let token_present = identity.read().await.node_token.is_some();
                        if token_present {
                            tracing::info!(
                                node_id = %node_id,
                                "enroll_result received; node token ready"
                            );
                        } else {
                            tracing::warn!(
                                node_id = %node_id,
                                "enroll_result received without a node token (rejected); publishing NodeReady anyway"
                            );
                        }
                    } else {
                        tracing::warn!(
                            node_id = %node_id,
                            "no enroll_result within 5s; publishing NodeReady anyway"
                        );
                    }
                }

                // ADR-059 §7.2: NodeReady — the control-plane readiness
                // signal. Published AFTER CONNECT + every control
                // subscription is submitted (rumqttc queues in order, so
                // the broker sees the SUBSCRIBEs before this PUBLISH).
                // Retained so a Gateway (re)start converges without
                // polling; re-published on every (re)connect. Only the
                // two protocol fields travel — no generation counters
                // (ADR-059 §7.2 OCP boundary).
                let ready_topic = acowork_core::node::node_ready_topic(&node_id);
                // Same envelope as the periodic presence re-assert below —
                // see `node_ready_envelope` / `reassert_presence`.
                let boot_epoch = state.boot_epoch();
                let ready_envelope = node_ready_envelope(&node_id, boot_epoch);
                if let Err(e) = client
                    .publish(
                        ready_topic,
                        QoS::AtLeastOnce,
                        true,
                        prost::Message::encode_to_vec(&ready_envelope),
                    )
                    .await
                {
                    tracing::warn!(error = %e, "Failed to publish NodeReady (retained)");
                }

                // Mark enrolled (idempotent) + persist.
                {
                    let mut id = identity.write().await;
                    // ADR-075 D4: identity.json is the source of truth — a
                    // rename may have landed while we waited for the enroll
                    // result, and saving the boot-time name back would
                    // clobber it (same re-read the heartbeat and the
                    // shutdown path do).
                    if let Ok(Some(disk)) =
                        NodeIdentity::load_for(&home, &config.identity_key())
                    {
                        id.node_name = disk.node_name;
                    }
                    id.mark_enrolled(&gateway_addr);
                    let _ = id.save(&home);
                }
                {
                    let s = std::sync::Arc::clone(&state);
                    s.set_connected(true, Some(gateway_addr));
                    s.save_snapshot(&home);
                }
                // ADR-055 §6.19: emit the `node_readopted` diagnostic
                // event once, if this boot re-adopted any orphans. The
                // Runtime's own MQTT reconnect + retained `http_endpoint`
                // replay already converges the Gateway (§6.19 point 6);
                // this event is for observability only.
                if let Ok(mut guard) = readopted.try_lock()
                    && let Some(ids) = guard.take()
                    && !ids.is_empty()
                {
                    let event = NodeEvent {
                        node_id: node_id.clone(),
                        request_id: "node_readopted".to_string(),
                        status: "ok".to_string(),
                        message: format!(
                            "re-adopted {} orphan Runtime(s): {}",
                            ids.len(),
                            ids.join(", ")
                        ),
                        result_json: None,
                    };
                    let envelope = DataEnvelope {
                        gateway_id: String::new(),
                        epoch: String::new(),
                        version: 1,
                        payload: Some(data_envelope::Payload::NodeEvent(event)),
                    };
                    let _ = client
                        .publish(
                            node_events_topic(&node_id),
                            QoS::AtLeastOnce,
                            false,
                            prost::Message::encode_to_vec(&envelope),
                        )
                        .await;
                }
                tracing::info!(node_id = %node_id, "Node bootstrap complete");
            });
        });

        // Incoming control command dispatch.
        let dispatch_node_id = node_id.clone();
        let dispatch_dedup = dedup.clone();
        let dispatch_service: std::sync::Arc<dyn crate::service::node_control::NodeControlService> =
            std::sync::Arc::new(
                crate::middleware::domain::node_control::DaemonNodeControl::with_runtime(
                    config.clone(),
                    state.clone(),
                    // Live identity: commands read the freshest node_token.
                    dispatch_identity.clone(),
                    runtime_endpoints,
                ),
            );
        let dispatch_home = config.home.clone();
        let dispatch_credentials = bs_credentials.clone();
        let dispatch_enroll_tx = enroll_replied_tx.clone();
        let message_callback: NodeMqttMessageCallback = Arc::new(move |topic, payload| {
            let node_id = dispatch_node_id.clone();
            let dedup = dispatch_dedup.clone();
            let service = dispatch_service.clone();
            let identity = dispatch_identity.clone();
            let home = dispatch_home.clone();
            let credentials = dispatch_credentials.clone();
            let enroll_tx = dispatch_enroll_tx.clone();
            tokio::spawn(async move {
                // ADR-055 Phase 5a: enrollment reply — persist the
                // Gateway-issued node_token into identity.json and
                // switch the live CONNECT credential so a reconnect
                // never re-presents the (now consumed) enrollment
                // token.
                if handle_enroll_result(&topic, &payload, &identity, &home).await {
                    // Wake a bootstrap waiting on the first-boot
                    // credential gate (ADR-134), whether or not the
                    // reply carried a token.
                    enroll_tx.send_modify(|n| *n = n.wrapping_add(1));
                    // Snapshot the token before the awaited credential
                    // swap: a guard held across await (if-let scrutinee
                    // temporary) would stall the identity writer
                    // (261a8f77 lock-discipline class).
                    let token = identity.read().await.node_token.clone();
                    if let Some(token) = token {
                        *credentials.lock().await = Some(token);
                    }
                    return;
                }
                if let Err(e) = handle_incoming(
                    &node_id,
                    &topic,
                    &payload,
                    &dedup,
                    service.as_ref(),
                    &identity,
                )
                .await
                {
                    tracing::warn!(topic = %topic, error = %e, "Failed to process node control message");
                }
            });
        });

        let client = NodeMqttClient::connect(
            &mqtt_host,
            mqtt_port,
            &node_id,
            mqtt_credentials,
            // ADR-059 §7.2: poll-task disconnect clears this retained
            // snapshot (daemon only — the one-shot enrollment path
            // below passes None: it never announced NodeReady).
            Some(node_ready_topic(&node_id)),
            bootstrap,
            Some(message_callback),
        )
        .await?;

        // Route command replies through this connection. The dispatcher
        // re-binds rather than first-wins, so a later plane in the same
        // process (a restart after a fatal, `enroll` then `start`) owns the
        // replies it publishes; `release` below is identity-scoped for the
        // same reason. The handle is the connection's SHARED `Arc`, whose
        // inner client is swapped on a soft restart — publishing keeps
        // working across reconnects without re-installing.
        let reply_handle = client.shared_handle();
        dispatcher::install(reply_handle.clone());

        // ADR-073 install atomicity: one install slot per node. Started
        // here rather than in `NodeState::new()` because the gate's
        // worker publishes retained inventory — it needs the client
        // created above. Until this runs, an install command is refused
        // with a clear error instead of being silently queued.
        {
            let executor: Arc<dyn crate::middleware::common::install_gate::InstallExecutor> =
                Arc::new(install_exec::NodeInstallExecutor::new(
                    state.clone(),
                    &config,
                    node_id.clone(),
                    install_identity,
                ));
            // The sink completes the caller's operation once the slot has
            // processed the job — the immediate reply only says "queued".
            let sink: Arc<dyn crate::middleware::common::install_gate::InstallOutcomeSink> =
                Arc::new(install_exec::NodeInstallOutcomeSink::new(node_id.clone()));
            let gate = crate::middleware::common::install_gate::InstallGate::new();
            state.set_install_gate(gate.clone());
            tokio::spawn(async move { gate.run_worker(executor, sink).await });
        }

        // ADR-101 decision 10: hand the memories that still live in each
        // instance's workspace store over to the memory service, once. A
        // background task — the Gateway spawns that service as one of its own
        // startup steps, so the pass waits for it (bounded retry) instead of
        // delaying the control plane, and an instance already dealt with is
        // recognised from its `.migrated` sentinel.
        {
            let migration_state = state.clone();
            let migration_config = config.clone();
            tokio::spawn(crate::middleware::domain::memory_migration::startup_pass(
                migration_state,
                migration_config,
                migration_identity,
            ));
        }

        // ADR-055 §6.4: start the node reverse proxy (`:19900`) so the
        // Gateway reaches every local Runtime through one port. It is a
        // best-effort service — if the port is taken (e.g. another node
        // instance) the control plane still runs, only HTTP reverse
        // proxying is disabled.
        let proxy_state = state.clone();
        let proxy_bind = format!("{}:{}", config.proxy_bind, config.proxy_port);
        let proxy_node_id = node_id.clone();
        // The rename route (ADR-075 D4) writes `identity.json` under
        // `config.home` and rebuilds the info snapshot with it.
        let proxy_config = config.clone();

        // ── ADR-091: LSP registry + relay control ──
        // Load + merge + persist BEFORE any route or relay child can read the
        // registry, so the first boot is what creates
        // `{node_home}/lsp_servers.json` (§5.6 steps 1-2).
        let lsp_asset_dir = acowork_core::lsp::lsp_asset_dir_from_env();
        let lsp_registry = crate::middleware::domain::lsp_registry::LspRegistry::load(
            &config.home,
            lsp_asset_dir.clone(),
        )
        .await;
        // ADR-089 D1: spawn and probe share one bind host. ADR-091 D16: the
        // runtime dir and the preset asset dir are two separate variables.
        let lsp_bind_host = crate::middleware::domain::sidecar::lsp_relay::relay_bind_host(
            config.expose_lsp_relay,
            &config.advertise_host,
        );
        let lsp_dirs = crate::middleware::domain::sidecar::lsp_relay::LspRelayDirs {
            config_dir: config.home.clone(),
            asset_dir: lsp_asset_dir,
        };
        // Config-restart channel (§5.6): the write routes send requests, the
        // supervisor owns the receiver and debounces them.
        let (restart_tx, restart_rx) = tokio::sync::mpsc::unbounded_channel();
        let lsp_relay = crate::adapter::http::state::LspRelayControl {
            bind_host: lsp_bind_host.clone(),
            port: config.lsp_relay_port,
            restart: restart_tx,
        };
        let lsp_registry_for_supervisor = lsp_registry.clone();

        // ── ADR-130: interactive shell session table ──
        // Created HERE, not inside the HTTP task: node shutdown must reach
        // the same table to unwind live PTYs, and the HTTP task owns only a
        // clone. `--no-shell` still creates it (empty and disabled) so the
        // routes answer 409 rather than not existing.
        let shell_registry: crate::shell::SharedShellRegistry = if config.shell_enabled {
            std::sync::Arc::new(crate::shell::ShellRegistry::new(
                crate::shell::limits::MAX_SESSIONS_PER_NODE,
            ))
        } else {
            crate::shell::ShellRegistry::disabled_shared()
        };
        let shell_for_http = shell_registry.clone();
        // ADR-136: the HTTP layer inherits the live Gateway link plus the
        // Node's own MQTT client, so `PATCH /node/gateway` can follow a
        // Gateway address change in place (swap the upstream, redial the
        // client) instead of asking for a Node restart.
        let gateway_link_for_http = crate::adapter::http::state::GatewayLinkControl {
            link: gateway_link.clone(),
            mqtt: client.clone(),
        };
        // Signals that the node HTTP server (hosting `/health`) is
        // bound — the LSP relay sidecar start waits for this so the
        // relay's parent-health watchdog has a live target from birth.
        let (health_tx, health_rx) = tokio::sync::oneshot::channel::<()>();
        tokio::spawn(async move {
            // ADR-055 §6.4 + L7-1: the node HTTP server hosts the
            // `/agents/{id}/*` reverse proxy, the `/fs/browse` remote
            // filesystem browser and (ADR-009 §5) the read-only agent
            // asset service on the same `:19900` listener.
            // ADR-055 Phase 5a §6.8: the node HTTP router carries the
            // live identity so the proxy can validate inbound
            // `X-ACowork-Node-Token` against the issued node_token.
            let node_http_state = crate::adapter::http::state::NodeHttpState {
                node: proxy_state.clone(),
                identity: http_identity,
                config: proxy_config,
                lsp: lsp_registry,
                lsp_relay,
                shell: shell_for_http.clone(),
                gateway_link: Some(gateway_link_for_http),
            };
            let app = crate::adapter::http::proxy::router(node_http_state.clone())
                .merge(crate::adapter::http::fs_browse::router(
                    node_http_state.clone(),
                ))
                .merge(crate::adapter::http::package_content::router(
                    node_http_state.clone(),
                ))
                .merge(crate::adapter::http::runtime_binding::router(
                    node_http_state.clone(),
                ))
                .merge(crate::adapter::http::node_identity::router(
                    node_http_state.clone(),
                ))
                // ADR-136: the same Gateway at another address, adopted in
                // place by the running Node.
                .merge(crate::adapter::http::gateway_link::router(
                    node_http_state.clone(),
                ))
                // One answer for the whole node's agent liveness, so the
                // Gateway's presence double-check costs one tunnel stream
                // per node instead of one per agent.
                .merge(crate::adapter::http::agent_health::router(
                    node_http_state.clone(),
                ))
                // ADR-123: this node's storage rows + the fan-out over the
                // Runtimes it hosts (Gateway → Node → Runtime).
                .merge(crate::adapter::http::storage::router(
                    node_http_state.clone(),
                ))
                // ADR-130: `/shell` (WS) + the two session endpoints. Gated
                // by the node token like every other node route; the
                // *user*-level gate lives in the Gateway.
                .merge(crate::shell::router(node_http_state.clone()))
                // ADR-091 §5.5: the eight `/lsp/...` registry routes.
                .merge(crate::adapter::http::lsp::router(node_http_state))
                // The Desktop's same-machine (loopback) calls are cross-origin
                // from the webview's point of view, and the ticket they carry
                // is a custom header — without this the preflight is answered
                // by the auth gate and the request never happens. Permissive
                // for the same reason the Gateway is (`build_router`): the gate
                // is the token/ticket, never the origin, and this layer is
                // outermost so a preflight (which carries no credential) is
                // answered here instead of by `auth::guard`.
                .layer(tower_http::cors::CorsLayer::permissive());
            let listener = match tokio::net::TcpListener::bind(&proxy_bind).await {
                Ok(l) => l,
                Err(e) => {
                    tracing::warn!(
                        addr = %proxy_bind,
                        error = %e,
                        "Node reverse proxy failed to bind — agent HTTP reverse-proxy disabled"
                    );
                    return;
                }
            };
            tracing::info!(
                addr = %proxy_bind,
                node_id = %proxy_node_id,
                "Node reverse proxy listening"
            );
            let _ = health_tx.send(());
            // ConnectInfo: the local-ticket branch of `auth::guard` accepts a
            // ticket only from a loopback peer, and this is what gives it the
            // peer address to check (see `middleware::common::auth`).
            if let Err(e) = axum::serve(
                listener,
                app.into_make_service_with_connect_info::<std::net::SocketAddr>(),
            )
            .await
            {
                tracing::error!(error = %e, "Node reverse proxy terminated");
            }
        });

        // ADR-055 §6.7: start the node-local LSP relay sidecar once the
        // node HTTP server is up (its `/health` is the relay's
        // self-exit watchdog target). Best-effort — a failed bind
        // leaves the node running without codebase tooling.
        if health_rx.await.is_ok() {
            let sup_cfg = crate::middleware::domain::sidecar::lsp_relay_supervisor::LspRelaySupervisorConfig {
                data_dir: config.home.clone(),
                port: config.lsp_relay_port,
                health_url: format!("http://127.0.0.1:{}/health", config.proxy_port),
                node_id: node_id.clone(),
                advertise_host: config.advertise_host.clone(),
                // ADR-089 D1: bind + probe share one host (loopback
                // unless the operator set --expose-lsp-relay).
                bind_host: lsp_bind_host,
                // ADR-091 D16: injected on the relay command, not inherited.
                dirs: lsp_dirs,
                lsp_registry: lsp_registry_for_supervisor,
            };
            crate::middleware::domain::sidecar::lsp_relay_supervisor::start_lsp_relay_supervisor(
                sup_cfg,
                state.clone(),
                restart_rx,
            );
        }

        // Process-level self-watchdog: probe our own `/health` from a
        // plain OS thread (independent of the tokio runtime) so a hung
        // HTTP accept loop still gets detected — see `spawn_http_watchdog`
        // for the incident background.
        spawn_http_watchdog(config.proxy_port);

        let plane = Self {
            config,
            identity,
            state,
            client,
            shell: shell_registry,
        };

        let result = plane.run_loop().await;
        // Teardown: drop OUR binding only. Leaving a dead handle bound would
        // make every later publish report `Ok` into nothing — the failure
        // mode the ownership rule above exists to prevent.
        dispatcher::release(&reply_handle);
        result
    }
}
