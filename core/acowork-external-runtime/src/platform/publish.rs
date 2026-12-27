//! MQTT session event publisher — Host proto shapes on Host topics.

use acowork_core::mqtt_proto::{
    data_envelope, session_message, ContextUsagePayload, DataEnvelope, DonePayload, ErrorPayload,
    RecordCompletePayload, SessionConfig, SessionCreated, SessionMessage, SessionState,
    StreamDeltaPayload, StreamLine, ToolApprovalNeededPayload,
};
use acowork_core::protocol::ContextUsageInfo;
use prost::Message;
use rumqttc::{AsyncClient, QoS};
use std::sync::Arc;
use tokio::sync::Mutex;

/// Publishes Host-compatible session lifecycle / stream events.
#[derive(Clone)]
pub struct SessionEventBus {
    instance_id: String,
    agent_id: String,
    client: Arc<Mutex<Option<AsyncClient>>>,
}

impl SessionEventBus {
    pub fn new(instance_id: String, agent_id: String) -> Self {
        Self {
            instance_id,
            agent_id,
            client: Arc::new(Mutex::new(None)),
        }
    }

    pub async fn attach_client(&self, client: AsyncClient) {
        *self.client.lock().await = Some(client);
    }

    async fn publish(&self, topic: &str, payload: Vec<u8>, qos: QoS, retain: bool) {
        let guard = self.client.lock().await;
        let Some(client) = guard.as_ref() else {
            tracing::debug!(%topic, "session event dropped — MQTT client not attached yet");
            return;
        };
        if let Err(e) = client.publish(topic, qos, retain, payload).await {
            tracing::warn!(%topic, error = %e, "failed to publish session event");
        }
    }

    pub async fn publish_session_created(&self, session_id: &str) {
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::SessionCreated(SessionCreated {
                agent_id: self.agent_id.clone(),
                session_id: session_id.to_string(),
                title: String::new(),
                created_at: chrono::Utc::now().to_rfc3339(),
            })),
        };
        let topic = format!("acowork/agents/{}/sessions/created", self.instance_id);
        self.publish(&topic, envelope.encode_to_vec(), QoS::AtLeastOnce, false)
            .await;
    }

    /// Retained `sessions/{sid}/config` — Desktop applies workspace_id / title
    /// / per-session `context_window` from this snapshot (ADR-043 / ADR-074).
    pub async fn publish_session_config(
        &self,
        session_id: &str,
        workspace_id: &str,
        title: Option<&str>,
        model: Option<&str>,
        provider: Option<&str>,
        context_window: Option<u64>,
    ) {
        let config = SessionConfig {
            agent_id: self.agent_id.clone(),
            session_id: session_id.to_string(),
            title: title.unwrap_or("").to_string(),
            provider_id: provider.unwrap_or("").to_string(),
            model_id: model.unwrap_or("").to_string(),
            reasoning_effort: String::new(),
            temperature: f32::NAN,
            workspace_id: workspace_id.to_string(),
            llm_availability: 0,
            context_window,
            account_id: String::new(),
        };
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::SessionConfig(config)),
        };
        let topic = format!(
            "acowork/agents/{}/sessions/{}/config",
            self.instance_id, session_id
        );
        self.publish(&topic, envelope.encode_to_vec(), QoS::AtLeastOnce, true)
            .await;
    }

    pub async fn publish_session_state(
        &self,
        session_id: &str,
        status_json: &str,
        message_count: u64,
    ) {
        self.publish_session_state_with_usage(session_id, status_json, message_count, None)
            .await;
    }

    pub async fn publish_session_state_with_usage(
        &self,
        session_id: &str,
        status_json: &str,
        message_count: u64,
        usage: Option<&ContextUsageInfo>,
    ) {
        let (input_tokens, output_tokens, total_input, total_output, ratio, cu_json) =
            if let Some(u) = usage {
                let ratio = if u.context_window > 0 {
                    (u.input_tokens as f64) / (u.context_window as f64)
                } else {
                    1.0
                };
                (
                    u.input_tokens,
                    u.output_tokens,
                    u.total_input_tokens.unwrap_or(0),
                    u.total_output_tokens.unwrap_or(0),
                    ratio,
                    serde_json::to_string(u).unwrap_or_default(),
                )
            } else {
                (0, 0, 0, 0, 1.0, String::new())
            };
        let state = SessionState {
            agent_id: self.agent_id.clone(),
            session_id: session_id.to_string(),
            status: status_json.to_string(),
            message_count,
            input_tokens,
            output_tokens,
            total_input_tokens: total_input,
            total_output_tokens: total_output,
            ratio,
            context_usage: cu_json,
            updated_at: chrono::Utc::now().to_rfc3339(),
            pending_intents: Vec::new(),
            background_shell_jobs: Vec::new(),
        };
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::SessionState(state)),
        };
        let topic = format!(
            "acowork/agents/{}/sessions/{}/state",
            self.instance_id, session_id
        );
        self.publish(&topic, envelope.encode_to_vec(), QoS::AtLeastOnce, true)
            .await;
    }

    /// Desktop StatusBar / RightPanel prefer this nested `ContextUsageInfo` JSON.
    pub async fn publish_context_usage(&self, session_id: &str, ctx: &ContextUsageInfo) {
        let event = SessionMessage {
            agent_id: self.agent_id.clone(),
            session_id: session_id.to_string(),
            event: Some(session_message::Event::ContextUsage(ContextUsagePayload {
                session_id: session_id.to_string(),
                input_tokens: ctx.input_tokens,
                output_tokens: ctx.output_tokens,
                total_input_tokens: ctx.total_input_tokens.unwrap_or(0),
                total_output_tokens: ctx.total_output_tokens.unwrap_or(0),
                context_usage: serde_json::to_string(ctx).unwrap_or_default(),
            })),
        };
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::SessionMessage(event)),
        };
        let topic = format!(
            "acowork/agents/{}/sessions/{}/messages/context_usage",
            self.instance_id, session_id
        );
        self.publish(&topic, envelope.encode_to_vec(), QoS::AtMostOnce, false)
            .await;
    }

    pub async fn publish_stream_delta(
        &self,
        session_id: &str,
        message_id: &str,
        content_line: &str,
        seq: u64,
        role: &str,
    ) {
        let event = SessionMessage {
            agent_id: self.agent_id.clone(),
            session_id: session_id.to_string(),
            event: Some(session_message::Event::StreamDelta(StreamDeltaPayload {
                session_id: session_id.to_string(),
                lines: vec![StreamLine {
                    role: role.to_string(),
                    message_id: message_id.to_string(),
                    line_no: 0,
                    content: content_line.to_string(),
                }],
                seq: Some(seq),
            })),
        };
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::SessionMessage(event)),
        };
        let topic = format!(
            "acowork/agents/{}/sessions/{}/messages/stream_delta",
            self.instance_id, session_id
        );
        self.publish(&topic, envelope.encode_to_vec(), QoS::AtLeastOnce, false)
            .await;
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn publish_record_complete(
        &self,
        session_id: &str,
        role: &str,
        message_id: &str,
        content: &str,
        seq: u64,
        tool_name: &str,
        tool_call_id: &str,
        is_error: bool,
        block_id: Option<&str>,
        block_open: Option<bool>,
    ) {
        let final_content = if role == "tool_result" {
            truncate_tool_result_lines(content)
        } else {
            content.to_string()
        };
        let event = SessionMessage {
            agent_id: self.agent_id.clone(),
            session_id: session_id.to_string(),
            event: Some(session_message::Event::RecordComplete(
                RecordCompletePayload {
                    session_id: session_id.to_string(),
                    role: role.to_string(),
                    message_id: message_id.to_string(),
                    content: final_content,
                    tool_name: tool_name.to_string(),
                    tool_call_id: tool_call_id.to_string(),
                    is_error,
                    seq: Some(seq),
                    metadata_json: None,
                    block_id: Some(block_id.unwrap_or(message_id).to_string()),
                    block_open,
                    ts: Some(chrono::Utc::now().to_rfc3339()),
                },
            )),
        };
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::SessionMessage(event)),
        };
        let topic = format!(
            "acowork/agents/{}/sessions/{}/messages/record_complete",
            self.instance_id, session_id
        );
        self.publish(&topic, envelope.encode_to_vec(), QoS::AtLeastOnce, false)
            .await;
    }

    pub async fn publish_done(&self, session_id: &str, message_id: &str) {
        let event = SessionMessage {
            agent_id: self.agent_id.clone(),
            session_id: session_id.to_string(),
            event: Some(session_message::Event::Done(DonePayload {
                message_id: message_id.to_string(),
            })),
        };
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::SessionMessage(event)),
        };
        let topic = format!(
            "acowork/agents/{}/sessions/{}/messages/done",
            self.instance_id, session_id
        );
        self.publish(&topic, envelope.encode_to_vec(), QoS::AtLeastOnce, false)
            .await;
    }

    pub async fn publish_error(&self, session_id: &str, message_id: &str, error: &str) {
        let event = SessionMessage {
            agent_id: self.agent_id.clone(),
            session_id: session_id.to_string(),
            event: Some(session_message::Event::Error(ErrorPayload {
                message_id: message_id.to_string(),
                error: error.to_string(),
            })),
        };
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::SessionMessage(event)),
        };
        let topic = format!(
            "acowork/agents/{}/sessions/{}/messages/error",
            self.instance_id, session_id
        );
        self.publish(&topic, envelope.encode_to_vec(), QoS::AtLeastOnce, false)
            .await;
    }

    /// Retained blocking event — Desktop shows the tool-approval card.
    pub async fn publish_tool_approval_needed(
        &self,
        session_id: &str,
        request_id: &str,
        tool_name: &str,
        tool_call_id: &str,
        reason: &str,
        approval_timeout_secs: u64,
    ) {
        let event = SessionMessage {
            agent_id: self.agent_id.clone(),
            session_id: session_id.to_string(),
            event: Some(session_message::Event::ToolApprovalNeeded(
                ToolApprovalNeededPayload {
                    session_id: session_id.to_string(),
                    request_id: request_id.to_string(),
                    tool_name: tool_name.to_string(),
                    action: "execute".into(),
                    risk_level: "Medium".into(),
                    reason: reason.to_string(),
                    tool_call_id: tool_call_id.to_string(),
                    approval_timeout_secs,
                },
            )),
        };
        let envelope = DataEnvelope {
            gateway_id: String::new(),
            epoch: String::new(),
            version: 1,
            payload: Some(data_envelope::Payload::SessionMessage(event)),
        };
        let topic = format!(
            "acowork/agents/{}/sessions/{}/messages/tool_approval_needed",
            self.instance_id, session_id
        );
        self.publish(&topic, envelope.encode_to_vec(), QoS::AtLeastOnce, true)
            .await;
    }

    /// Zero-byte retained clear — Desktop drops the pending approval card.
    pub async fn clear_tool_approval_needed(&self, session_id: &str) {
        let topic = format!(
            "acowork/agents/{}/sessions/{}/messages/tool_approval_needed",
            self.instance_id, session_id
        );
        self.publish(&topic, Vec::new(), QoS::AtLeastOnce, true)
            .await;
    }
}

/// ADR-035 D9.2: truncate tool_result to first 5 lines for frontend display.
fn truncate_tool_result_lines(result_json: &str) -> String {
    let lines: Vec<&str> = result_json.lines().collect();
    if lines.len() <= 5 {
        return result_json.to_string();
    }
    let mut out = lines[..5].join("\n");
    out.push_str("\n…");
    out
}
