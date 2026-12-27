//! ARP-min MQTT T0 bootstrap (design 40 §5.1): status + meta + http_endpoint + LWT.

use acowork_core::defaults::GATEWAY_MQTT_MAX_PACKET_SIZE;
use acowork_core::mqtt_proto::{
    data_envelope, AgentLifecycleState, AgentMeta, AgentStatus, DataEnvelope,
};
use acowork_mqtt_session::{MqttClient, MqttClientConfig, MqttClientHandler, MqttTransport};
use async_trait::async_trait;
use prost::Message;
use rumqttc::{AsyncClient, LastWill, QoS};
use std::sync::Arc;

#[derive(Debug, Clone)]
pub struct ArpMinIdentity {
    pub agent_id: String,
    pub instance_id: String,
    pub node_id: String,
    pub version: String,
    pub http_endpoint: String,
    /// Always `external` for this binary.
    pub track: String,
    pub engine_kind: String,
    pub ui_profile: String,
    pub capabilities_json: String,
}

impl ArpMinIdentity {
    pub fn status_topic(&self) -> String {
        format!("acowork/agents/{}/status", self.instance_id)
    }
    pub fn meta_topic(&self) -> String {
        format!("acowork/agents/{}/meta", self.instance_id)
    }
    pub fn http_endpoint_topic(&self) -> String {
        format!("acowork/agents/{}/http_endpoint", self.instance_id)
    }
}

fn encode_status(id: &ArpMinIdentity, online: bool, state: AgentLifecycleState) -> Vec<u8> {
    let status = AgentStatus {
        agent_id: id.agent_id.clone(),
        online,
        instance_id: id.instance_id.clone(),
        node_id: id.node_id.clone(),
        state: state as i32,
        detail: String::new(),
    };
    DataEnvelope {
        gateway_id: String::new(),
        epoch: String::new(),
        version: 1,
        payload: Some(data_envelope::Payload::AgentStatus(status)),
    }
    .encode_to_vec()
}

fn encode_meta(id: &ArpMinIdentity) -> Vec<u8> {
    let meta = AgentMeta {
        agent_id: id.agent_id.clone(),
        name: String::new(),
        avatar: String::new(),
        builtin_avatar: String::new(),
        version: id.version.clone(),
        instance_id: id.instance_id.clone(),
        node_id: id.node_id.clone(),
        track: id.track.clone(),
        engine_kind: id.engine_kind.clone(),
        ui_profile: id.ui_profile.clone(),
        capabilities_json: id.capabilities_json.clone(),
    };
    DataEnvelope {
        gateway_id: String::new(),
        epoch: String::new(),
        version: 1,
        payload: Some(data_envelope::Payload::AgentMeta(meta)),
    }
    .encode_to_vec()
}

struct ExtMqttHandler {
    id: ArpMinIdentity,
    bus: Option<Arc<crate::platform::SessionEventBus>>,
}

#[async_trait]
impl MqttClientHandler for ExtMqttHandler {
    async fn on_connack(&self, client: &AsyncClient) -> Result<(), String> {
        if let Some(bus) = &self.bus {
            bus.attach_client(client.clone()).await;
        }

        // ADR-085: Desktop `waitForAgentReady` gates on `sessions_ready`.
        // External ARP-min exposes Host session/workspace HTTP in the same
        // process, so once MQTT is up the agent is already sessions-capable —
        // publishing only `HttpReady` left the Desktop polling for 15s then
        // toasting "Agent did not become ready".
        let status = encode_status(&self.id, true, AgentLifecycleState::SessionsReady);
        client
            .publish(self.id.status_topic(), QoS::AtLeastOnce, true, status)
            .await
            .map_err(|e| format!("publish status: {e}"))?;

        let meta = encode_meta(&self.id);
        client
            .publish(self.id.meta_topic(), QoS::AtLeastOnce, true, meta)
            .await
            .map_err(|e| format!("publish meta: {e}"))?;

        client
            .publish(
                self.id.http_endpoint_topic(),
                QoS::AtLeastOnce,
                true,
                self.id.http_endpoint.as_bytes(),
            )
            .await
            .map_err(|e| format!("publish http_endpoint: {e}"))?;

        tracing::info!(
            instance_id = %self.id.instance_id,
            endpoint = %self.id.http_endpoint,
            engine_kind = %self.id.engine_kind,
            "ARP-min MQTT bootstrap complete"
        );
        Ok(())
    }
}

pub struct MqttBootstrapArgs {
    pub gateway_host: String,
    pub mqtt_port: u16,
    pub mqtt_username: Option<String>,
    pub mqtt_password: Option<String>,
    pub identity: ArpMinIdentity,
}

/// Opaque handle that keeps the MQTT poll task alive.
pub struct ArpMinMqttHandle {
    _client: Arc<MqttClient<ExtMqttHandler>>,
}

/// Connect and keep the MQTT session alive (ConnAck re-runs T0 bootstrap).
pub async fn start_arp_min_mqtt(
    args: MqttBootstrapArgs,
    bus: Option<Arc<crate::platform::SessionEventBus>>,
) -> anyhow::Result<ArpMinMqttHandle> {
    let id = args.identity;
    let will = LastWill::new(
        id.status_topic(),
        encode_status(&id, false, AgentLifecycleState::Offline),
        QoS::AtLeastOnce,
        true,
    );

    let mut config = MqttClientConfig::new(
        format!("agent:{}", id.instance_id),
        args.gateway_host,
        args.mqtt_port,
    );
    config.transport = MqttTransport::Tcp;
    config.credentials = match (args.mqtt_username, args.mqtt_password) {
        (Some(u), Some(p)) => Some((u, p)),
        _ => None,
    };
    config.last_will = Some(will);
    config.max_packet_size = GATEWAY_MQTT_MAX_PACKET_SIZE;

    let handler = ExtMqttHandler { id, bus };
    let client = MqttClient::connect(config, handler, None).await?;
    Ok(ArpMinMqttHandle {
        _client: Arc::new(client),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_id() -> ArpMinIdentity {
        ArpMinIdentity {
            agent_id: "external.hermes".into(),
            instance_id: "11111111-1111-4111-8111-111111111111".into(),
            node_id: "node-a".into(),
            version: "0.1.0".into(),
            http_endpoint: "http://127.0.0.1:18090".into(),
            track: "external".into(),
            engine_kind: "external.hermes".into(),
            ui_profile: "external_vendor_auth".into(),
            capabilities_json: r#"{"model_list":true}"#.into(),
        }
    }

    #[test]
    fn encode_status_roundtrips_envelope() {
        let id = sample_id();
        let bytes = encode_status(&id, true, AgentLifecycleState::SessionsReady);
        let env = DataEnvelope::decode(bytes.as_slice()).expect("decode");
        match env.payload {
            Some(data_envelope::Payload::AgentStatus(s)) => {
                assert!(s.online);
                assert_eq!(s.agent_id, "external.hermes");
                assert_eq!(s.instance_id, id.instance_id);
                assert_eq!(s.state, AgentLifecycleState::SessionsReady as i32);
            }
            other => panic!("unexpected payload: {other:?}"),
        }
    }

    #[test]
    fn encode_meta_carries_track_and_engine_kind() {
        let id = sample_id();
        let bytes = encode_meta(&id);
        let env = DataEnvelope::decode(bytes.as_slice()).expect("decode");
        match env.payload {
            Some(data_envelope::Payload::AgentMeta(m)) => {
                assert_eq!(m.track, "external");
                assert_eq!(m.engine_kind, "external.hermes");
                assert_eq!(m.ui_profile, "external_vendor_auth");
                assert!(m.capabilities_json.contains("model_list"));
            }
            other => panic!("unexpected payload: {other:?}"),
        }
    }
}
