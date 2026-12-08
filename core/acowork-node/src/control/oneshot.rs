//! One-shot control-plane operations behind the CLI: `enroll`, `rename`
//! and `leave` (ADR-055 §6.12/§6.13). Each connects a temporary client,
//! does one job and exits — the daemon's status/LWT are never touched.
//!
//! S3: moved out of `control/mod.rs` unchanged.

use std::sync::Arc;

use acowork_core::mqtt_proto::{data_envelope, DataEnvelope};
use acowork_core::node::{node_info_topic, node_status_topic};
use prost::Message as _;
use rumqttc::{AsyncClient, QoS};
use tokio::sync::{Mutex, RwLock};

use crate::middleware::common::request_dedup::RequestDedup;
use crate::middleware::common::mqtt_dispatcher as dispatcher;
use super::enroll::{handle_enroll_result, publish_enroll};
use crate::adapter::mqtt::incoming::handle_incoming;
use crate::middleware::common::mqtt_client::{
    NodeMqttClient, NodeMqttMessageCallback, SharedNodeMqttCredentials,
};
use super::shutdown::{clear_retained, drain_running_agents};
use super::NodeControlPlane;
use crate::middleware::domain::node_control::advertise::refresh_live_advertise_host;
use crate::model::config::NodeConfig;
use crate::model::error::NodeError;
use crate::model::node_info::build_node_info;
use crate::model::identity::{validate_rename_target, NodeIdentity};
use crate::state::{NodeState, SharedNodeState};

impl NodeControlPlane {
    /// Enroll-only mode (`acowork-node enroll`): publish the identity
    /// (retained info) once, then exit. The status topic is left at
    /// "offline" because no daemon is running — daemon liveness is
    /// owned by the LWT / explicit status publishes, not enrollment.
    ///
    /// ADR-055 Phase 5a: with `--token` this also performs the
    /// enrollment handshake — the Gateway replies on
    /// `enroll_result` with a long-lived node_token, which is
    /// persisted into identity.json before the command exits.
    pub async fn enroll(config: NodeConfig) -> Result<(), NodeError> {
        config.ensure_dirs()?;

        let gateway_addr = config.gateway_addr();
        let identity = NodeIdentity::load_or_create(
            &config.home,
            config.name.as_deref(),
            Some(&gateway_addr),
        )?;
        let node_id = identity.node_id.clone();

        let state: SharedNodeState = Arc::new(RwLock::new(crate::state::NodeState::new(
            config.max_agents,
        )));
        let dedup: Arc<Mutex<RequestDedup>> = Arc::new(Mutex::new(RequestDedup::default()));

        // Minimal bootstrap for the one-shot enrollment: publish info
        // retained + status online, wait briefly for the QoS 1 flow,
        // then publish status offline retained and return.
        let bs_identity = Arc::new(RwLock::new(identity.clone()));
        let bs_config = config.clone();
        let bs_state = state.clone();
        let bs_home = config.home.clone();
        let bs_gateway_addr = gateway_addr.clone();
        // Cloned BEFORE the bootstrap closure moves it in — the
        // message callback (created after connect) also needs it.
        let dispatch_identity = bs_identity.clone();
        let mqtt_credentials: SharedNodeMqttCredentials = Arc::new(Mutex::new(
            identity
                .node_token
                .clone()
                .or_else(|| config.token.clone()),
        ));
        let bs_credentials = mqtt_credentials.clone();
        let bootstrap = Arc::new(move |client: AsyncClient| {
            let identity = bs_identity.clone();
            let config = bs_config.clone();
            let state = bs_state.clone();
            let home = bs_home.clone();
            let gateway_addr = bs_gateway_addr.clone();
            tokio::spawn(async move {
                let id = identity.read().await.clone();
                let status_topic = node_status_topic(&id.node_id);
                let _ = client
                    .publish(&status_topic, QoS::AtLeastOnce, true, "online".as_bytes())
                    .await;
                let live_host = refresh_live_advertise_host(state.read().await, &config);
                let info = build_node_info(&id, &config, &live_host, 0);
                let envelope = DataEnvelope {
                    version: 1,
                    payload: Some(data_envelope::Payload::NodeInfo(info)),
                };
                let _ = client
                    .publish(
                        node_info_topic(&id.node_id),
                        QoS::AtLeastOnce,
                        true,
                        prost::Message::encode_to_vec(&envelope),
                    )
                    .await;
                // ADR-055 Phase 5a: request the long-lived node token.
                publish_enroll(&client, &id, &config).await;
                {
                    let mut id = identity.write().await;
                    id.mark_enrolled(&gateway_addr);
                    let _ = id.save(&home);
                }
                let mut s = state.write().await;
                s.set_connected(true, Some(gateway_addr));
                s.save_snapshot(&home);
            });
        });

        let dispatch_node_id = node_id.clone();
        let dispatch_dedup = dedup.clone();
        let dispatch_service: std::sync::Arc<dyn crate::service::node_control::NodeControlService> =
            std::sync::Arc::new(crate::middleware::domain::node_control::DaemonNodeControl::new(
                config.clone(),
                state.clone(),
            ));
        let dispatch_home = config.home.clone();
        let dispatch_credentials = bs_credentials.clone();
        // Kept for the final persist below — message_callback moves
        // dispatch_identity into its closure.
        let final_identity = dispatch_identity.clone();
        let message_callback: NodeMqttMessageCallback = Arc::new(move |topic, payload| {
            let node_id = dispatch_node_id.clone();
            let dedup = dispatch_dedup.clone();
            let service = dispatch_service.clone();
            let identity = dispatch_identity.clone();
            let home = dispatch_home.clone();
            let credentials = dispatch_credentials.clone();
            tokio::spawn(async move {
                // ADR-055 Phase 5a: persist the node_token and switch
                // the live CONNECT credential before the one-shot
                // exits.
                if handle_enroll_result(&topic, &payload, &identity, &home).await {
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
                let _ = handle_incoming(
                    &node_id,
                    &topic,
                    &payload,
                    &dedup,
                    service.as_ref(),
                    &identity,
                )
                .await;
            });
        });

        let client = NodeMqttClient::connect(
            &config.gateway_host,
            config.gateway_mqtt_port,
            &node_id,
            mqtt_credentials,
            // One-shot enrollment never announced NodeReady; nothing to
            // clear on disconnect.
            None,
            bootstrap,
            Some(message_callback),
        )
        .await?;
        dispatcher::install(client.shared_handle());

        // Give the QoS 1 publishes time to flush through the event
        // loop before publishing offline + exiting.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        let status_topic = node_status_topic(&node_id);
        let _ = client
            .publish_text(&status_topic, "offline", QoS::AtLeastOnce, true)
            .await;
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;

        let mut identity = final_identity.read().await.clone();
        identity.mark_enrolled(&gateway_addr);
        identity.save(&config.home)?;
        tracing::info!(
            node_id = %identity.node_id,
            node_name = %identity.node_name,
            node_token = identity.node_token.as_deref().map(|_| "<set>").unwrap_or("<none>"),
            gateway = %gateway_addr,
            "Node enrolled (identity persisted)"
        );
        Ok(())
    }

    /// `acowork-node rename <new>` — change ONLY the display name
    /// (ADR-075 D4). `node_id` (the UUID routing key) NEVER changes, so
    /// there is no retained migration, no installed-inventory rebuild,
    /// and no daemon-stop precondition — the daemon keeps running with
    /// its `node:{uuid}` client.
    ///
    /// Precondition: the node is online (retained status = "online").
    /// Flow: connect with the temporary client_id `node:{uuid}:rename`
    /// (no LWT — the daemon's status/LWT stay untouched), read the
    /// retained status, then update identity.json + republish the
    /// info retained snapshot with the new node_name.
    pub async fn rename(config: NodeConfig, new_name: &str) -> Result<(), NodeError> {
        config.ensure_dirs()?;

        let mut identity = NodeIdentity::load(&config.home)?.ok_or_else(|| {
            NodeError::Identity("No identity.json — run `acowork-node start` first".to_string())
        })?;
        let node_id = identity.node_id.clone();
        validate_rename_target(&identity.node_name, new_name)?;

        // Temporary client_id `node:{uuid}:rename` (ADR-075 §3.3): the
        // running daemon owns `node:{uuid}` — reconnecting under the
        // same id would kick it off the broker.
        let client_id = format!("{}:rename", acowork_core::node::node_client_id(&node_id));
        let mut options = rumqttc::MqttOptions::new(
            &client_id,
            &config.gateway_host,
            config.gateway_mqtt_port,
        );
        options.set_keep_alive(std::time::Duration::from_secs(5));
        if let Some(token) = identity.node_token.as_deref() {
            options.set_credentials(client_id.clone(), token.to_string());
        }
        let (client, mut eventloop) = rumqttc::AsyncClient::new(options, 10);

        // Subscribe to the retained status AND the retained info (the
        // snapshot we are about to update — see the merge below). An
        // offline node refuses rename (the retained status is the single
        // source of liveness truth).
        let status_topic = node_status_topic(&node_id);
        let info_topic = node_info_topic(&node_id);
        for topic in [&status_topic, &info_topic] {
            client
                .subscribe(topic, QoS::AtLeastOnce)
                .await
                .map_err(|e| NodeError::Identity(format!("Subscribe failed: {e}")))?;
        }

        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut status: Option<String> = None;
        let mut retained_info: Option<acowork_core::mqtt_proto::NodeInfo> = None;
        while tokio::time::Instant::now() <= deadline {
            if status.is_some() && retained_info.is_some() {
                break;
            }
            match eventloop.poll().await {
                Ok(rumqttc::Event::Incoming(rumqttc::Packet::Publish(p)))
                    if p.topic == status_topic =>
                {
                    status = Some(String::from_utf8_lossy(&p.payload).trim().to_string());
                }
                Ok(rumqttc::Event::Incoming(rumqttc::Packet::Publish(p)))
                    if p.topic == info_topic =>
                {
                    if let Ok(envelope) = DataEnvelope::decode(&p.payload[..])
                        && let Some(data_envelope::Payload::NodeInfo(info)) = envelope.payload
                    {
                        retained_info = Some(info);
                    }
                }
                Ok(rumqttc::Event::Incoming(_)) | Ok(rumqttc::Event::Outgoing(_)) => {}
                Err(e) => {
                    return Err(NodeError::Identity(format!("MQTT error during rename: {e}")));
                }
            }
        }
        let status = status.ok_or_else(|| {
            NodeError::Identity(format!(
                "Timed out reading retained status for node '{node_id}' — is the broker reachable?"
            ))
        })?;
        if status != "online" {
            return Err(NodeError::Identity(format!(
                "Node '{node_id}' is not online (status = '{status}') — rename requires the node to be online"
            )));
        }

        // Persist the new display name; node_id untouched.
        let old_name = identity.node_name.clone();
        identity.node_name = new_name.to_string();
        identity.save(&config.home)?;

        // Republish the info retained snapshot with the new node_name so
        // the NodeRegistry display converges immediately (the daemon's
        // next heartbeat confirms it — and self-heals if we die here).
        // The merge is over the snapshot we just read: agent_count /
        // endpoints / live host belong to the daemon, and fabricating them
        // from a fresh empty state would lie to the Gateway for up to one
        // heartbeat interval.
        match retained_info {
            Some(mut info) => {
                info.node_id = node_id.clone();
                info.node_name = new_name.to_string();
                let envelope = DataEnvelope {
                    version: 1,
                    payload: Some(data_envelope::Payload::NodeInfo(info)),
                };
                let _ = client
                    .publish(
                        info_topic,
                        QoS::AtLeastOnce,
                        true,
                        prost::Message::encode_to_vec(&envelope),
                    )
                    .await;
            }
            None => tracing::warn!(
                node_id = %node_id,
                "No retained info snapshot to update — the daemon heartbeat will republish the new display name"
            ),
        }

        // Flush the QoS 1 publish before disconnecting (raw AsyncClient
        // sends on the event-loop poll).
        for _ in 0..10 {
            if eventloop.poll().await.is_err() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        drop(client);
        tracing::info!(
            node_id = %node_id,
            old_node_name = %old_name,
            node_name = %new_name,
            "Node display name renamed"
        );
        Ok(())
    }

    /// `acowork-node leave [--force]` — decommission the node
    /// (ADR-055 §6.13.2). Gracefully drains local Runtimes (unless
    /// `--force`), clears the retained status/info/installed topics
    /// (which drops the node from the Gateway's view), and leaves
    /// identity.json in place so the node can be re-started later.
    pub async fn leave(config: NodeConfig, force: bool) -> Result<(), NodeError> {
        config.ensure_dirs()?;

        let identity = NodeIdentity::load(&config.home)?.ok_or_else(|| {
            NodeError::Identity("No identity.json — run `acowork-node start` first".to_string())
        })?;
        let node_id = identity.node_id.clone();

        // Drain local Runtimes (unless --force): SIGTERM each running
        // agent and wait for it to exit so the broker sees their LWT.
        if !force {
            drain_running_agents(&config.home).await;
        }

        // Rebuild the install table to enumerate the retained `installed`
        // topics that must be cleared.
        let mut state = NodeState::new(config.max_agents);
        crate::middleware::domain::package::restore_installed_agents(&mut state, &config.packages_dir());
        let installed: Vec<_> = state.installed_agents.values().cloned().collect();

        let node_id_for_cb = node_id.clone();
        let installed_for_cb = installed.clone();
        let bootstrap = Arc::new(move |client: AsyncClient| {
            let node_id = node_id_for_cb.clone();
            let installed = installed_for_cb.clone();
            tokio::spawn(async move {
                clear_retained(&client, &node_id, &installed).await;
            });
        });

        let client = NodeMqttClient::connect(
            &config.gateway_host,
            config.gateway_mqtt_port,
            &node_id,
            // ADR-055 Phase 5a: present the long-lived node token so
            // leave works against an auth-enabled broker.
            Arc::new(Mutex::new(identity.node_token.clone())),
            // One-shot leave does not announce NodeReady.
            None,
            bootstrap,
            None,
        )
        .await?;
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        drop(client);

        tracing::info!(node_id = %node_id, "Node left (retained cleared)");
        Ok(())
    }
}
