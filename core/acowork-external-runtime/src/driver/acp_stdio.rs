//! Real ACP session over stdio JSON-RPC (minimal initialize / session/new / session/prompt).

use crate::driver::jsonrpc_stdio::JsonRpcPeer;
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

            match peer.request("session/prompt", params).await {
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
}

pub async fn open_acp_stdio(parts: AcpStdioParts) -> Result<Box<dyn VendorSession>> {
    let AcpStdioParts {
        child,
        stdin,
        stdout,
        cwd,
        ..
    } = parts;

    let peer = Arc::new(JsonRpcPeer::new(stdin, stdout));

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
    let created = peer
        .request(
            "session/new",
            json!({
                "cwd": cwd_abs.to_string_lossy(),
                "mcpServers": []
            }),
        )
        .await?;

    let session_id = created
        .get("sessionId")
        .and_then(|v| v.as_str())
        .ok_or_else(|| {
            ExtRuntimeError::Session(format!("session/new missing sessionId: {created}"))
        })?
        .to_string();

    Ok(Box::new(AcpStdioSession {
        peer,
        child,
        session_id,
        disposed: false,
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
            call_id: update
                .get("toolCallId")
                .or_else(|| update.get("call_id"))
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string(),
            name: update
                .get("title")
                .or_else(|| update.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("tool")
                .to_string(),
            input_json: update
                .get("rawInput")
                .or_else(|| update.get("input"))
                .map(|v| v.to_string())
                .unwrap_or_else(|| "{}".into()),
        }],
        "tool_call_update" => vec![VendorEvent::ToolCallEnd {
            call_id: update
                .get("toolCallId")
                .or_else(|| update.get("call_id"))
                .and_then(|v| v.as_str())
                .unwrap_or("unknown")
                .to_string(),
            output_json: update
                .get("rawOutput")
                .or_else(|| update.get("output"))
                .map(|v| v.to_string())
                .unwrap_or_else(|| "{}".into()),
        }],
        other if !other.is_empty() => vec![VendorEvent::Named {
            name: other.into(),
            payload: update,
        }],
        _ => Vec::new(),
    }
}
