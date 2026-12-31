//! `chat_history_read` — read the Chat session history an Intent envelope
//! points at (design doc 27 §5.3.2, §7.3, §9).
//!
//! An agent @-mentioned in a group chat does **not** automatically receive
//! the whole group history (§5.2): the envelope carries the
//! `source_chat_session_id`, and the agent pulls only what it needs with
//! this tool. The read goes through the Gateway (`GET
//! /api/intents/chat-history`), which verifies the caller's node identity
//! and the user service enforces participation plus the hard caps — the
//! tool layer documents them, the server enforces them (§9).

use acowork_core::error::Result as CoreResult;
use acowork_core::tools::traits::{Tool, ToolContext, ToolResult, ToolSpec};
use async_trait::async_trait;
use serde_json::Value;

use super::intent_send::IntentSendConfig;

/// Mirrors the Gateway hard caps (design 27 §5.6). The server is the
/// authority; these only shape the tool's own error text.
const MAX_COUNT: usize = 50;
const DEFAULT_COUNT: usize = 20;

pub struct ChatHistoryReadTool {
    config: IntentSendConfig,
    client: reqwest::Client,
}

impl ChatHistoryReadTool {
    pub fn new(config: IntentSendConfig) -> Self {
        Self {
            config,
            client: reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(15))
                .build()
                .expect("reqwest client build"),
        }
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
}

#[async_trait]
impl Tool for ChatHistoryReadTool {
    fn spec(&self) -> ToolSpec {
        ToolSpec {
            name: "chat_history_read".to_string(),
            description: "Read a Chat session's message log. Every execution session is bound to the Chat session it was started from (1:1 user-agent chat, agent-agent chat, or group chat). Your task brief already comes from that Chat — do NOT read chat history to \"get context\": it mostly belongs to other tasks and will dilute yours. Legitimate uses: (1) the task itself is about the chat log (summarize a discussion, find an earlier message); (2) your brief references a message you were not given — read one small window (count <= 5) to recover it. Returns up to 50 messages per call, newest window first; page older with `offset` (design 27 §5.3.2).".to_string(),
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "chat_session_id": {
                        "type": "string",
                        "description": "Optional. A different Chat session id to read. Omit to read the chat this session is bound to."
                    },
                    "source": {
                        "type": "string",
                        "enum": ["chat", "self"],
                        "description": "Which log to read. `chat` (default) = the group/1:1 Chat log. `self` = this chat agent's OWN session transcript — the whole thing, including the rounds the context window has moved past (ADR-135 D24: the window shifts, nothing is summarized away)."
                    },
                    "offset": {
                        "type": "integer",
                        "description": "How many newest messages to skip before the window (paging toward older). Default 0."
                    },
                    "count": {
                        "type": "integer",
                        "description": "Messages to return, 1-50 (server hard cap). Default 20."
                    }
                },
                "required": []
            }),
        }
    }

    async fn execute(&self, _params: Value, _work_dir: Option<&str>) -> CoreResult<ToolResult> {
        Ok(Self::fail(
            "chat_history_read must be dispatched via execute_with_context (no session context reached the tool)",
        ))
    }

    async fn execute_with_context(
        &self,
        params: Value,
        ctx: &ToolContext,
    ) -> CoreResult<ToolResult> {
        // Resolve the target Chat session: explicit parameter first, then
        // the session's persistent chat binding (from ToolContext). The agent
        // does not need to know internal ids — the runtime binding is enough.
        let offset = params.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
        let count = params
            .get("count")
            .and_then(|v| v.as_u64())
            .map(|c| c as usize)
            .unwrap_or(DEFAULT_COUNT)
            .clamp(1, MAX_COUNT);

        // ADR-135 D24: the chat agent reads back the rounds its window has
        // moved past. Same transcript the desktop shows, read-only.
        if params.get("source").and_then(|v| v.as_str()) == Some("self") {
            let Some(instance_id) = self.config.chat_execute.as_ref().map(|l| l.instance_id.clone())
            else {
                return Ok(Self::fail(
                    "source=self reads the chat agent's own session — only the chat agent has one",
                ));
            };
            let Some(session_id) = ctx.session_id.clone().filter(|s| !s.is_empty()) else {
                return Ok(Self::fail("source=self needs this session's id, and there is none"));
            };
            let url = crate::model::config::gateway_http_url(
                Some(&self.config.gateway_host),
                self.config.gateway_http_base.as_deref(),
                &format!("/api/agents/{instance_id}/subagents/chat/sessions/{session_id}/messages"),
            );
            let mut req = self.client.get(&url).query(&[
                ("offset", offset.to_string()),
                ("limit", count.to_string()),
                ("from_tail", "true".to_string()),
            ]);
            if !self.config.node_token.is_empty() {
                req = req.header(
                    acowork_core::auth::NODE_TOKEN_HEADER,
                    &self.config.node_token,
                );
            }
            let resp = match req.send().await {
                Ok(r) => r,
                Err(e) => return Ok(Self::fail(format!("own transcript request failed: {e}"))),
            };
            let status = resp.status();
            let body: Value = match resp.json().await {
                Ok(v) => v,
                Err(e) => {
                    return Ok(Self::fail(format!(
                        "own transcript is not JSON (HTTP {status}): {e}"
                    )))
                }
            };
            if !status.is_success() {
                let detail = body
                    .get("error")
                    .or_else(|| body.get("message"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("Gateway rejected the read");
                return Ok(Self::fail(format!(
                    "own transcript not available (HTTP {status}): {detail}"
                )));
            }
            return Ok(ToolResult {
                content_parts: None,
                ok: true,
                content: body.to_string(),
                error: None,
                token_usage: None,
            });
        }

        let param_id = params
            .get("chat_session_id")
            .and_then(|v| v.as_str())
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let session_id = match param_id.or_else(|| ctx.chat_session_id.clone()) {
            Some(ref s) if !s.is_empty() => s.clone(),
            _ => {
                return Ok(Self::fail(
                    "No chat_session_id provided and this session is not bound to a Chat session — pass a chat_session_id explicitly if you have one.",
                ));
            }
        };
        let url = crate::model::config::gateway_http_url(
            Some(&self.config.gateway_host),
            self.config.gateway_http_base.as_deref(),
            "/api/intents/chat-history",
        );

        let mut req = self.client.get(&url).query(&[
            ("sender", self.config.instance_id.as_str()),
            ("session_id", session_id.as_str()),
            ("offset", &offset.to_string()),
            ("count", &count.to_string()),
        ]);
        if !self.config.node_token.is_empty() {
            req = req.header(acowork_core::auth::NODE_TOKEN_HEADER, &self.config.node_token);
        }
        let resp = match req.send().await {
            Ok(r) => r,
            Err(e) => return Ok(Self::fail(format!("chat history request failed: {e}"))),
        };
        let status = resp.status();
        let body: Value = match resp.json().await {
            Ok(v) => v,
            Err(e) => return Ok(Self::fail(format!("chat history is not JSON (HTTP {status}): {e}"))),
        };
        if !status.is_success() {
            let detail = body
                .get("message")
                .or_else(|| body.get("error"))
                .and_then(|v| v.as_str())
                .unwrap_or("Gateway rejected the chat history read");
            return Ok(Self::fail(format!("chat history not available (HTTP {status}): {detail}")));
        }
        // ADR-138 §7.2: one group Chat holds several topics — the page keeps
        // only this turn's.
        let body = match ctx.panel_root.as_deref().filter(|r| !r.is_empty()) {
            Some(root) => only_this_topic(body, root),
            None => body,
        };
        Ok(ToolResult {
            content_parts: None,
            ok: true,
            content: body.to_string(),
            error: None,
            token_usage: None,
        })
    }
}

/// ADR-138 §7.2: a turn inside a 多 Bot 协作 topic reads that topic and nothing
/// else. Several topics share one group Chat, and the group Chat's log has no
/// way to tell them apart on its own — the rows of the other topic would be
/// read as if they were this one's.
///
/// A row with no `panel_root` is not part of any topic, so it is left out too.
///
/// ponytail: the cut happens here, on one page the server already capped, so a
/// sparse topic can come back nearly empty and the agent has to page further
/// with `offset`. Upgrade path: a `panel_root` query parameter on
/// `/api/intents/chat-history`, filtered by the user service — when "paging
/// finds nothing" actually happens.
fn only_this_topic(mut body: Value, root: &str) -> Value {
    let Some(rows) = body.get_mut("messages").and_then(Value::as_array_mut) else {
        return body;
    };
    rows.retain(|row| {
        row.get("meta")
            .and_then(|m| m.get("panel_root"))
            .and_then(Value::as_str)
            == Some(root)
    });
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(chat_execute: Option<super::super::intent_send::ChatExecuteLink>) -> ChatHistoryReadTool {
        ChatHistoryReadTool::new(IntentSendConfig {
            instance_id: "i1".into(),
            gateway_host: "127.0.0.1".into(),
            gateway_http_base: None,
            node_token: String::new(),
            subagents_catalog: None,
            subagent_host: None,
            chat_execute,
        })
    }

    /// ADR-135 D24: only the chat agent has an own transcript to read back.
    #[tokio::test]
    async fn source_self_is_refused_on_a_host_without_a_chat_link() {
        let ctx = ToolContext {
            session_id: Some("s1".into()),
            ..Default::default()
        };
        let out = tool(None)
            .execute_with_context(serde_json::json!({ "source": "self" }), &ctx)
            .await
            .expect("tool returns rather than errors");
        assert!(!out.ok);
        assert!(
            out.error.unwrap_or_default().contains("only the chat agent"),
            "the refusal must say why"
        );
    }

    /// ADR-135 D24 / §9.8 #22: the chat agent reads its own transcript back
    /// through the Gateway, oldest rows included — that is how a row the
    /// window has moved past is still reachable.
    #[tokio::test]
    async fn source_self_reads_the_own_transcript_back_from_the_gateway() {
        use super::super::intent_send::ChatExecuteLink;
        use std::sync::Arc;

        let seen: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let sink = Arc::clone(&seen);
        let app = axum::Router::new().route(
            "/api/agents/i1/subagents/chat/sessions/s1/messages",
            axum::routing::get(move |axum::extract::RawQuery(q): axum::extract::RawQuery| {
                let sink = Arc::clone(&sink);
                async move {
                    sink.lock().unwrap().push(q.unwrap_or_default());
                    axum::Json(serde_json::json!({
                        "name": "chat",
                        "session_id": "s1",
                        "messages": [{ "role": "user", "content": "question 0" }],
                        "offset": 0,
                        "limit": 20,
                        "total": 20,
                        "readonly": true,
                    }))
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let link = ChatExecuteLink {
            parent_sessions: Arc::new(tokio::sync::RwLock::new(None)),
            coords: Arc::new(tokio::sync::RwLock::new(std::collections::HashMap::new())),
            instance_id: "i1".into(),
            host: std::sync::Weak::new(),
        };
        let mut config = IntentSendConfig {
            instance_id: "i1".into(),
            gateway_host: "127.0.0.1".into(),
            gateway_http_base: None,
            node_token: String::new(),
            subagents_catalog: None,
            subagent_host: None,
            chat_execute: Some(link),
        };
        config.gateway_http_base = Some(base);
        let ctx = ToolContext {
            session_id: Some("s1".into()),
            ..Default::default()
        };

        let out = ChatHistoryReadTool::new(config)
            .execute_with_context(serde_json::json!({ "source": "self", "count": 5 }), &ctx)
            .await
            .expect("tool returns rather than errors");

        assert!(out.ok, "own transcript read: {:?}", out.error);
        assert!(
            out.content.contains("question 0"),
            "the row the window dropped comes back: {}",
            out.content
        );
        let query = seen.lock().unwrap().join("&");
        assert!(query.contains("from_tail=true"), "newest-anchored read: {query}");
        assert!(query.contains("limit=5"), "the caller's count is honoured: {query}");
    }

    /// ADR-138 §7.2 / §10-4: two topics live in one group Chat, so a read made
    /// from inside one of them must not hand the model the other's rows — and a
    /// row that belongs to no topic is not this topic's either.
    #[tokio::test]
    async fn a_topic_turn_reads_only_its_own_topics_rows() {
        let app = axum::Router::new().route(
            "/api/intents/chat-history",
            axum::routing::get(|| async {
                axum::Json(serde_json::json!({
                    "messages": [
                        { "from": "a", "body": "mine", "meta": { "panel_root": "root-1" } },
                        { "from": "b", "body": "theirs", "meta": { "panel_root": "root-2" } },
                        { "from": "c", "body": "no topic at all" },
                    ],
                }))
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut config = IntentSendConfig {
            instance_id: "i1".into(),
            gateway_host: "127.0.0.1".into(),
            gateway_http_base: None,
            node_token: String::new(),
            subagents_catalog: None,
            subagent_host: None,
            chat_execute: None,
        };
        config.gateway_http_base = Some(base);
        let tool = ChatHistoryReadTool::new(config);

        // inside a topic: only that topic's rows
        let ctx = ToolContext {
            chat_session_id: Some("chat-1".into()),
            panel_root: Some("root-1".into()),
            ..Default::default()
        };
        let out = tool
            .execute_with_context(serde_json::json!({ "count": 3 }), &ctx)
            .await
            .expect("tool returns rather than errors");
        assert!(out.ok, "read: {:?}", out.error);
        assert!(out.content.contains("mine"), "{}", out.content);
        assert!(!out.content.contains("theirs"), "the other topic leaked: {}", out.content);
        assert!(!out.content.contains("no topic at all"), "{}", out.content);

        // outside any topic: the whole page, byte for byte what it always was
        let ctx = ToolContext {
            chat_session_id: Some("chat-1".into()),
            ..Default::default()
        };
        let out = tool
            .execute_with_context(serde_json::json!({ "count": 3 }), &ctx)
            .await
            .expect("tool returns rather than errors");
        assert!(out.content.contains("theirs"), "{}", out.content);
        assert!(out.content.contains("no topic at all"), "{}", out.content);
    }
}
