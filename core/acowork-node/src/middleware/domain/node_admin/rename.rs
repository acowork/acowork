//! `acowork-node rename` — display-name change (ADR-075 D4).
//!
//! Moved out of the one-shot control-plane assembly unchanged: the
//! operation is node business (validate, decide, persist, publish, roll
//! back), and the temporary MQTT client it uses is middleware, not an
//! adapter. The CLI reaches it through [`crate::service::node_admin`].


use acowork_core::mqtt_proto::{data_envelope, DataEnvelope};
use acowork_core::node::{node_info_topic, node_status_topic};
use prost::Message as _;
use rumqttc::QoS;

use crate::model::config::NodeConfig;
use crate::model::error::NodeError;
use crate::model::identity::{validate_rename_target, NodeIdentity};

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

    let mut identity = NodeIdentity::load_for(&config.home, &config.identity_key())?.ok_or_else(|| {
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
    // Re-read first: the snapshot above is up to 5 s old (the retained
    // status wait), and a whole-record write would revert whatever the
    // daemon persisted meanwhile (ADR-075 D4 — identity.json is the
    // source of truth).
    if let Some(fresh) = NodeIdentity::load_for(&config.home, &config.identity_key())? {
        identity = fresh;
    }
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
                gateway_id: String::new(),
                epoch: String::new(),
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
