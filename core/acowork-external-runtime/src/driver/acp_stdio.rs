//! Real ACP session over stdio JSON-RPC (minimal initialize / session/new / session/prompt).

use crate::driver::jsonrpc_stdio::{JsonRpcPeer, NdjsonRpcOptions, ServerRequestPolicy};
use crate::driver::traits::{AcpStdioParts, VendorSession};
use crate::error::{ExtRuntimeError, Result};
use crate::event::VendorEvent;
use async_trait::async_trait;
use futures_util::stream::{self, BoxStream};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::process::Child;

pub const ACP_PROTOCOL_VERSION: u64 = 1;

struct AcpStdioSession {
    peer: Arc<JsonRpcPeer>,
    child: Child,
    session_id: String,
    disposed: bool,
    /// Set when `session/resume` failed and we opened a fresh `session/new`.
    open_notice: Option<(String, String)>,
}

#[async_trait]
impl VendorSession for AcpStdioSession {
    async fn start_turn(&mut self, input: &str) -> Result<BoxStream<'static, Result<VendorEvent>>> {
        if self.disposed {
            return Err(ExtRuntimeError::Session("session disposed".into()));
        }

        let peer = self.peer.clone();
        let session_id = self.session_id.clone();
        let prompt = input.to_string();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<VendorEvent>>();

        let collect = tokio::spawn(async move {
            let params = json!({
                "sessionId": session_id,
                "prompt": [{ "type": "text", "text": prompt }]
            });

            let peer_notif = peer.clone();
            let tx_notif = tx.clone();
            let drain = tokio::spawn(async move {
                while let Some(n) = peer_notif.recv_notification().await {
                    if n.method == "session/update" {
                        for ev in map_session_update(&n.params) {
                            if tx_notif.send(Ok(ev)).is_err() {
                                break;
                            }
                        }
                    }
                }
            });

            // ACP `session/prompt` stays open for the whole turn; tool work
            // streams via `session/update` notifications. Do not apply the
            // short setup timeout — that aborted live explores at 60s.
            match peer.request_timeout("session/prompt", params, None).await {
                Ok(_result) => {
                    let _ = tx.send(Ok(VendorEvent::TurnEnd));
                }
                Err(err) => {
                    let _ = tx.send(Ok(VendorEvent::TurnError {
                        message: err.to_string(),
                    }));
                }
            }
            drain.abort();
        });

        let stream = stream::unfold((rx, Some(collect)), |(mut rx, join)| async move {
            match rx.recv().await {
                Some(item) => Some((item, (rx, join))),
                None => {
                    if let Some(j) = join {
                        let _ = j.await;
                    }
                    None
                }
            }
        });

        Ok(stream.boxed())
    }

    async fn cancel(&mut self) -> Result<()> {
        if self.disposed {
            return Ok(());
        }
        let params = json!({ "sessionId": self.session_id });
        self.peer.notify("session/cancel", params).await
    }

    async fn set_option(&mut self, key: &str, _value: &str) -> Result<()> {
        Err(ExtRuntimeError::UnsupportedOption(key.into()))
    }

    async fn dispose(&mut self) -> Result<()> {
        if self.disposed {
            return Ok(());
        }
        self.disposed = true;
        let _ = self.child.kill().await;
        Ok(())
    }

    fn provider_session_id(&self) -> Option<String> {
        Some(self.session_id.clone())
    }

    fn take_open_notice(&mut self) -> Option<(String, String)> {
        self.open_notice.take()
    }
}

pub async fn open_acp_stdio(parts: AcpStdioParts) -> Result<Box<dyn VendorSession>> {
    let AcpStdioParts {
        child,
        stdin,
        stdout,
        cwd,
        resume_session_id,
        host_session_id,
        mcp_servers,
        ..
    } = parts;
    let mcp_servers = serde_json::Value::Array(mcp_servers.clone());

    let policy = match host_session_id.filter(|s| !s.is_empty()) {
        Some(sid) => ServerRequestPolicy::AcpHostMediated {
            host_session_id: sid,
        },
        None => ServerRequestPolicy::AcpAllowOnce,
    };
    let peer = Arc::new(JsonRpcPeer::with_options(
        stdin,
        stdout,
        NdjsonRpcOptions::acp(),
        policy,
    ));

    peer.request(
        "initialize",
        json!({
            "protocolVersion": ACP_PROTOCOL_VERSION,
            "clientCapabilities": {
                "fs": { "readTextFile": false, "writeTextFile": false },
                "terminal": false
            },
            "clientInfo": {
                "name": "acowork-external-runtime",
                "version": env!("CARGO_PKG_VERSION")
            }
        }),
    )
    .await?;

    let _ = peer.notify("initialized", json!({})).await;

    // Vendors (e.g. DSH ACP) reject relative cwd such as `.`.
    let cwd_abs = std::fs::canonicalize(&cwd).unwrap_or(cwd);
    let cwd_s = cwd_abs.to_string_lossy().to_string();

    // DSH / Orca: prefer session/resume when Host rebound a prior ACP id.
    // On failure, fall through to session/new and surface a Host notice.
    let mut open_notice = None;
    let session_id = if let Some(resume_id) = resume_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        match peer
            .request(
                "session/resume",
                json!({
                    "sessionId": resume_id,
                    "cwd": cwd_s,
                    "mcpServers": mcp_servers
                }),
            )
            .await
        {
            Ok(resumed) => resumed
                .get("sessionId")
                .and_then(|v| v.as_str())
                .unwrap_or(resume_id)
                .to_string(),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    resume_id,
                    "ACP session/resume failed — falling back to session/new"
                );
                open_notice = Some((
                    "resume_fallback".into(),
                    format!(
                        "Could not restore the previous engine session ({err}). Started a new session — earlier turns in this chat may not be in the model context."
                    ),
                ));
                let created = peer
                    .request(
                        "session/new",
                        json!({
                            "cwd": cwd_s,
                            "mcpServers": mcp_servers
                        }),
                    )
                    .await?;
                created
                    .get("sessionId")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        ExtRuntimeError::Session(format!(
                            "session/new missing sessionId after resume failure: {created}"
                        ))
                    })?
                    .to_string()
            }
        }
    } else {
        let created = peer
            .request(
                "session/new",
                json!({
                    "cwd": cwd_s,
                    "mcpServers": mcp_servers
                }),
            )
            .await?;
        created
            .get("sessionId")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                ExtRuntimeError::Session(format!("session/new missing sessionId: {created}"))
            })?
            .to_string()
    };

    Ok(Box::new(AcpStdioSession {
        peer,
        child,
        session_id,
        disposed: false,
        open_notice,
    }))
}

fn map_session_update(params: &Value) -> Vec<VendorEvent> {
    let update = params
        .get("update")
        .cloned()
        .unwrap_or_else(|| params.clone());
    let kind = update
        .get("sessionUpdate")
        .or_else(|| update.get("type"))
        .and_then(|v| v.as_str())
        .unwrap_or("");

    match kind {
        "agent_message_chunk" | "agent_message" => {
            let text = update
                .pointer("/content/text")
                .or_else(|| update.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if text.is_empty() {
                vec![VendorEvent::Named {
                    name: "agent_message_chunk".into(),
                    payload: update,
                }]
            } else {
                vec![VendorEvent::TextDelta { text }]
            }
        }
        "agent_thought_chunk" => {
            let text = update
                .pointer("/content/text")
                .or_else(|| update.get("text"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            vec![VendorEvent::ReasoningDelta { text }]
        }
        "tool_call" => vec![VendorEvent::ToolCallBegin {
            call_id: tool_call_id(&update),
            name: tool_call_name(&update),
            input_json: extract_tool_input(&update),
        }],
        "tool_call_update" => map_tool_call_update(&update),
        // ACP v1: context-window fill (`used`/`size`) + optional cost.
        "usage_update" => vec![parse_usage_update(&update)],
        // ACP token-usage RFD: per-model-call Usage object.
        "token_usage" => vec![parse_token_usage(&update)],
        // Vendor compacted / truncated context — Host system notice (W2.3).
        "compaction" | "compact" | "context_compaction" | "truncated" | "context_truncated" => {
            vec![VendorEvent::SessionNotice {
                code: kind.to_string(),
                message: update
                    .get("message")
                    .or_else(|| update.get("detail"))
                    .or_else(|| update.get("reason"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("The engine compacted or truncated context to stay within the window.")
                    .to_string(),
            }]
        }
        other if !other.is_empty() => vec![VendorEvent::Named {
            name: other.into(),
            payload: update,
        }],
        _ => Vec::new(),
    }
}

fn tool_call_id(update: &Value) -> String {
    update
        .get("toolCallId")
        .or_else(|| update.get("call_id"))
        .and_then(|v| v.as_str())
        .unwrap_or("unknown")
        .to_string()
}

/// Prefer programmatic `name`, then human `title` (DSH puts the tool id in `title`).
fn tool_call_name(update: &Value) -> String {
    update
        .get("name")
        .or_else(|| update.get("title"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("tool")
        .to_string()
}

/// Host ExploreBlock parses `content` as JSON args. Strings become plain text
/// (summary via clipSummary); objects/arrays stay JSON.
fn value_as_tool_content(v: &Value) -> String {
    match v {
        Value::Null => "{}".into(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn extract_tool_input(update: &Value) -> String {
    update
        .get("rawInput")
        .or_else(|| update.get("input"))
        .filter(|v| !v.is_null())
        .map(value_as_tool_content)
        .unwrap_or_else(|| "{}".into())
}

/// DSH completes tools with `content: [{type:content, content:{type:text,text}}]`,
/// not `rawOutput`. Prefer rawOutput when present; else join text blocks.
fn extract_tool_output(update: &Value) -> String {
    if let Some(v) = update
        .get("rawOutput")
        .or_else(|| update.get("output"))
        .filter(|v| !v.is_null())
    {
        return value_as_tool_content(v);
    }
    let Some(items) = update.get("content").and_then(|c| c.as_array()) else {
        return String::new();
    };
    let mut parts = Vec::new();
    for item in items {
        if let Some(text) = item.pointer("/content/text").and_then(|t| t.as_str())
            && !text.is_empty()
        {
            parts.push(text.to_string());
            continue;
        }
        if let Some(text) = item.get("text").and_then(|t| t.as_str())
            && !text.is_empty()
        {
            parts.push(text.to_string());
        }
    }
    parts.join("\n")
}

fn map_tool_call_update(update: &Value) -> Vec<VendorEvent> {
    let call_id = tool_call_id(update);
    let status = update
        .get("status")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let mut events = Vec::new();

    // Upsert: a later update may carry rawInput that the initial report omitted.
    let has_input = update
        .get("rawInput")
        .or_else(|| update.get("input"))
        .is_some_and(|v| !v.is_null());
    if has_input {
        events.push(VendorEvent::ToolCallBegin {
            call_id: call_id.clone(),
            name: tool_call_name(update),
            input_json: extract_tool_input(update),
        });
    }

    let terminal = matches!(status, "completed" | "failed");
    let has_output = update
        .get("rawOutput")
        .or_else(|| update.get("output"))
        .is_some_and(|v| !v.is_null())
        || update
            .get("content")
            .and_then(|c| c.as_array())
            .is_some_and(|a| !a.is_empty());
    if terminal || has_output {
        events.push(VendorEvent::ToolCallEnd {
            call_id: call_id.clone(),
            output_json: extract_tool_output(update),
        });
    }

    // In-progress status-only patches: still surface a named begin so the UI
    // is not stuck on the generic "tool" label when title/name arrives late.
    if events.is_empty() {
        let name = tool_call_name(update);
        if name != "tool" {
            events.push(VendorEvent::ToolCallBegin {
                call_id,
                name,
                input_json: extract_tool_input(update),
            });
        }
    }

    events
}

fn json_u64(v: &Value, keys: &[&str]) -> Option<u64> {
    for key in keys {
        if let Some(n) = v.get(*key).and_then(|x| x.as_u64()) {
            return Some(n);
        }
        // Some agents send floats.
        if let Some(n) = v.get(*key).and_then(|x| x.as_f64()) {
            return Some(n as u64);
        }
    }
    None
}

fn parse_usage_update(update: &Value) -> VendorEvent {
    // Nested `usage` / `cumulativeUsage` may carry input/output when present.
    let nested = update
        .get("usage")
        .or_else(|| update.get("cumulativeUsage"))
        .cloned()
        .unwrap_or(Value::Null);
    VendorEvent::Usage {
        input_tokens: json_u64(&nested, &["inputTokens", "input_tokens", "promptTokens"])
            .or_else(|| json_u64(update, &["inputTokens", "input_tokens"])),
        output_tokens: json_u64(&nested, &["outputTokens", "output_tokens", "completionTokens"])
            .or_else(|| json_u64(update, &["outputTokens", "output_tokens"])),
        context_used: json_u64(update, &["used"]),
        context_size: json_u64(update, &["size"]),
        cache_read_tokens: json_u64(
            &nested,
            &["cachedReadTokens", "cache_read_tokens", "cacheReadTokens"],
        ),
        cache_write_tokens: json_u64(
            &nested,
            &["cachedWriteTokens", "cache_write_tokens", "cacheWriteTokens"],
        ),
    }
}

fn parse_token_usage(update: &Value) -> VendorEvent {
    let usage = update.get("usage").cloned().unwrap_or_else(|| update.clone());
    VendorEvent::Usage {
        input_tokens: json_u64(&usage, &["inputTokens", "input_tokens", "promptTokens"]),
        output_tokens: json_u64(&usage, &["outputTokens", "output_tokens", "completionTokens"]),
        context_used: json_u64(update, &["used"]).or_else(|| json_u64(&usage, &["totalTokens", "total_tokens"])),
        context_size: json_u64(update, &["size"]),
        cache_read_tokens: json_u64(
            &usage,
            &["cachedReadTokens", "cache_read_tokens", "cacheReadTokens"],
        ),
        cache_write_tokens: json_u64(
            &usage,
            &["cachedWriteTokens", "cache_write_tokens", "cacheWriteTokens"],
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn tool_call_maps_raw_input_object() {
        let evs = map_session_update(&json!({
            "update": {
                "sessionUpdate": "tool_call",
                "toolCallId": "c1",
                "title": "pwsh",
                "rawInput": { "command": "Get-Date", "description": "Show time" }
            }
        }));
        match &evs[..] {
            [VendorEvent::ToolCallBegin {
                call_id,
                name,
                input_json,
            }] => {
                assert_eq!(call_id, "c1");
                assert_eq!(name, "pwsh");
                let parsed: Value = serde_json::from_str(input_json).unwrap();
                assert_eq!(parsed["command"], "Get-Date");
                assert_eq!(parsed["description"], "Show time");
            }
            other => panic!("unexpected events: {other:?}"),
        }
    }

    #[test]
    fn tool_call_update_reads_content_text_not_empty_object() {
        let evs = map_session_update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "c1",
            "status": "completed",
            "content": [{
                "type": "content",
                "content": { "type": "text", "text": "tool result body" }
            }]
        }));
        assert_eq!(
            evs,
            vec![VendorEvent::ToolCallEnd {
                call_id: "c1".into(),
                output_json: "tool result body".into(),
            }]
        );
    }

    #[test]
    fn tool_call_update_in_progress_without_payload_is_silent() {
        let evs = map_session_update(&json!({
            "sessionUpdate": "tool_call_update",
            "toolCallId": "c1",
            "status": "in_progress"
        }));
        assert!(evs.is_empty());
    }
}
