//! `topic` — host-side group-panel control (ADR-138 D8).
//!
//! One protected builtin on the chat face: `action: invite | conclude`.
//! Wakes are **tool parameters**, never scraped from prose `@`. Gateway is
//! the delivery channel (`POST /api/intents/topic`); this tool does not
//! invent routing policy beyond forwarding the host's choice.
//!
//! **Invite timing:** the chat-host answer row is appended only after the
//! turn finishes. A mid-turn `invite` therefore queues against the
//! pre-minted `answer_row_id` and flushes after append (see
//! `SubagentHostManager::flush_pending_topic_invites`). An explicit
//! `host_row` still goes to the Gateway immediately (re-invite of a prior
//! host message).
//!
//! **Sender attribution:** the chat host's local `instance_id` is a synthetic
//! UUID that never appears in Gateway presence. Direct calls (`conclude`,
//! re-invite with `host_row`) must send the parent bot instance — the same
//! identity deferred invite flush already uses — or D4 returns 401
//! "intent sender is not online — cannot attribute".

use acowork_core::error::Result as CoreResult;
use acowork_core::tools::traits::{Tool, ToolContext, ToolResult, ToolSpec};
use async_trait::async_trait;
use serde_json::Value;

use super::intent_send::{IntentSendConfig, PendingTopicConclude, PendingTopicInvite};

pub struct TopicTool {
    config: IntentSendConfig,
    client: reqwest::Client,
}

impl TopicTool {
    pub fn new(config: IntentSendConfig) -> Self {
        Self {
            config,
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(60))
                .build()
                .expect("reqwest client build"),
        }
    }

    /// Gateway D4 sender: parent bot when this is the chat face, else self.
    fn attributed_sender(&self) -> &str {
        self.config
            .chat_execute
            .as_ref()
            .map(|l| l.instance_id.as_str())
            .filter(|s| !s.is_empty())
            .unwrap_or(self.config.instance_id.as_str())
    }

    fn fail(content: impl Into<String>) -> ToolResult {
        ToolResult {
            content_parts: None,
            ok: false,
            content: String::new(),
            error: Some(content.into()),
            token_usage: None,
        }
    }

    fn ok_json(v: Value) -> ToolResult {
        ToolResult {
            content_parts: None,
            ok: true,
            content: v.to_string(),
            error: None,
            token_usage: None,
        }
    }

    fn gateway_url(&self, path: &str) -> String {
        if let Some(base) = self.config.gateway_http_base.as_ref() {
            format!("{}{}", base.trim_end_matches('/'), path)
        } else {
            format!("http://{}:19876{}", self.config.gateway_host, path)
        }
    }

    async fn post_gateway(&self, body: Value) -> ToolResult {
        let url = self.gateway_url("/api/intents/topic");
        let mut req = self.client.post(&url).json(&body);
        if !self.config.node_token.is_empty() {
            req = req.header("X-ACowork-Node-Token", &self.config.node_token);
        }
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => return Self::fail(format!("topic gateway request failed: {e}")),
        };
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Self::fail(format!(
                "topic {} rejected ({status}): {text}",
                body.get("action").and_then(|v| v.as_str()).unwrap_or("?")
            ));
        }
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::String(text));
        Self::ok_json(parsed)
    }
}

#[async_trait]
impl Tool for TopicTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "topic".to_string(),
            description: "Group-topic host control (ADR-138). Use only when this turn's panel block says you are the host. action=invite: wake roster participants (ids or short labels from the panel block; omit participants = whole roster). Call invite in the same turn as your opinion — delivery waits until your answer is posted. action=conclude: required in the same turn as your final conclusion — stamps panel_close on that answer so the topic capsule closes; do not invite again in that turn. Do not rely on prose @-mentions for delivery.".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "action": {
                        "type": "string",
                        "enum": ["invite", "conclude"],
                        "description": "invite = wake participants; conclude = host-side end of invites"
                    },
                    "topic": {
                        "type": "string",
                        "description": "topic_no (e.g. \"12\") or panel_root UUID. Optional when this turn already carries one topic."
                    },
                    "host_row": {
                        "type": "string",
                        "description": "Optional. message_id of an already-posted host agent_message to re-invite under. Omit to bind this turn's answer (preferred)."
                    },
                    "participants": {
                        "type": "array",
                        "items": { "type": "string" },
                        "description": "Invite only these roster members (id or label). Empty / omitted = entire roster."
                    }
                },
                "required": ["action"]
            }),
        }
    }

    async fn execute(&self, _params: Value, _work_dir: Option<&str>) -> CoreResult<ToolResult> {
        Ok(Self::fail(
            "topic must be dispatched via execute_with_context (no session context reached the tool)",
        ))
    }

    async fn execute_with_context(
        &self,
        params: Value,
        ctx: &ToolContext,
    ) -> CoreResult<ToolResult> {
        let action = params
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        if action != "invite" && action != "conclude" {
            return Ok(Self::fail("action must be invite or conclude"));
        }
        let chat_session_id = ctx
            .chat_session_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(chat_session_id) = chat_session_id else {
            return Ok(Self::fail(
                "topic requires a chat session binding (group panel host turn)",
            ));
        };
        let topic = params
            .get("topic")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .or_else(|| {
                ctx.panel_root
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string())
            });
        let Some(topic) = topic else {
            return Ok(Self::fail(
                "topic id missing: pass topic (topic_no or panel_root) or run inside a panel host turn",
            ));
        };
        let host_row_param = params
            .get("host_row")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string());
        let participants: Vec<String> = params
            .get("participants")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str())
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect()
            })
            .unwrap_or_default();

        // ── invite / conclude: defer to this turn's answer row when possible ──
        // When an answer_row_id is already minted, never fall through to an
        // immediate Gateway call without host_row: that would stamp/wake the
        // *prior* host row, then this turn's answer lands without panel_close
        // / mentions and (for conclude) re-opens the topic.
        if host_row_param.is_none() {
            if let (Some(link), Some(sid)) = (
                self.config.chat_execute.as_ref(),
                ctx.session_id.as_deref().map(str::trim).filter(|s| !s.is_empty()),
            ) {
                let answer_row_id = {
                    let coords = link.coords.read().await;
                    coords
                        .get(sid)
                        .map(|c| c.answer_row_id.clone())
                        .unwrap_or_default()
                };
                if !answer_row_id.is_empty() {
                    let Some(host) = link.host.upgrade() else {
                        return Ok(Self::fail(
                            "topic defer failed: chat host unavailable — retry",
                        ));
                    };
                    if action == "invite" {
                        let queued = host
                            .lock()
                            .await
                            .queue_topic_invite(
                                sid,
                                PendingTopicInvite {
                                    topic: topic.clone(),
                                    participants: participants.clone(),
                                    host_row: answer_row_id.clone(),
                                },
                            )
                            .await;
                        if !queued {
                            return Ok(Self::fail(
                                "topic invite defer failed: chat projection missing — retry",
                            ));
                        }
                        return Ok(Self::ok_json(serde_json::json!({
                            "ok": true,
                            "action": "invite",
                            "deferred": true,
                            "host_row": answer_row_id,
                            "topic": topic,
                            "participants": participants,
                            "note": "invite will deliver after this answer is posted to the group",
                        })));
                    }
                    if action == "conclude" {
                        let queued = host
                            .lock()
                            .await
                            .queue_topic_conclude(
                                sid,
                                PendingTopicConclude {
                                    topic: topic.clone(),
                                    host_row: answer_row_id.clone(),
                                },
                            )
                            .await;
                        if !queued {
                            return Ok(Self::fail(
                                "topic conclude defer failed: chat projection missing — retry",
                            ));
                        }
                        return Ok(Self::ok_json(serde_json::json!({
                            "ok": true,
                            "action": "conclude",
                            "deferred": true,
                            "host_row": answer_row_id,
                            "topic": topic,
                            "note": "panel_close will stamp after this answer is posted to the group",
                        })));
                    }
                }
            }
        }

        let mut body = serde_json::json!({
            "action": action,
            "sender": self.attributed_sender(),
            "chat_session_id": chat_session_id,
            "topic": topic,
            "participants": participants,
        });
        if let Some(row) = host_row_param {
            body["host_row"] = Value::String(row);
        }

        Ok(self.post_gateway(body).await)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spec_is_single_topic_tool() {
        let t = TopicTool::new(IntentSendConfig {
            instance_id: "i".into(),
            gateway_host: "127.0.0.1".into(),
            gateway_http_base: None,
            node_token: String::new(),
            subagents_catalog: None,
            subagent_host: None,
            chat_execute: None,
        });
        let s = t.spec();
        assert_eq!(s.name, "topic");
        let actions = s.input_schema["properties"]["action"]["enum"]
            .as_array()
            .unwrap();
        assert!(actions.iter().any(|v| v.as_str() == Some("invite")));
        assert!(actions.iter().any(|v| v.as_str() == Some("conclude")));
    }

    #[test]
    fn chat_face_attributes_sender_as_parent_instance() {
        use super::super::intent_send::ChatExecuteLink;

        let t = TopicTool::new(IntentSendConfig {
            instance_id: "synthetic-chat-host".into(),
            gateway_host: "127.0.0.1".into(),
            gateway_http_base: None,
            node_token: String::new(),
            subagents_catalog: None,
            subagent_host: None,
            chat_execute: Some(ChatExecuteLink {
                parent_sessions: std::sync::Arc::new(tokio::sync::RwLock::new(None)),
                coords: std::sync::Arc::new(tokio::sync::RwLock::new(
                    std::collections::HashMap::new(),
                )),
                instance_id: "parent-bot".into(),
                host: std::sync::Weak::new(),
            }),
        });
        assert_eq!(t.attributed_sender(), "parent-bot");
    }

    #[test]
    fn primary_face_keeps_own_instance_as_sender() {
        let t = TopicTool::new(IntentSendConfig {
            instance_id: "primary".into(),
            gateway_host: "127.0.0.1".into(),
            gateway_http_base: None,
            node_token: String::new(),
            subagents_catalog: None,
            subagent_host: None,
            chat_execute: None,
        });
        assert_eq!(t.attributed_sender(), "primary");
    }
}
