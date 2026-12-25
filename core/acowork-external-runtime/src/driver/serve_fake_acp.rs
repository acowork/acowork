//! Minimal ACP server on stdio for driver integration tests.
//!
//! Speaks initialize / session/new / session/prompt and emits session/update
//! notifications so [`super::acp`] can be exercised without a vendor CLI.

use crate::driver::acp_stdio::ACP_PROTOCOL_VERSION;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, stdin, stdout};
use uuid::Uuid;

#[derive(Debug, serde::Deserialize)]
struct Incoming {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    params: Option<Value>,
}

/// Run until stdin EOF. Intended as `acowork-external-runtime serve-fake-acp`.
pub async fn run_serve_fake_acp() -> anyhow::Result<()> {
    let mut lines = BufReader::new(stdin()).lines();
    let mut out = stdout();
    let mut session_id: Option<String> = None;

    while let Some(line) = lines.next_line().await? {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let msg: Incoming = match serde_json::from_str(line) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let Some(method) = msg.method.as_deref() else {
            continue;
        };
        let Some(id) = msg.id else {
            // ignore client notifications
            continue;
        };

        match method {
            "initialize" => {
                write_result(
                    &mut out,
                    &id,
                    json!({
                        "protocolVersion": ACP_PROTOCOL_VERSION,
                        "agentCapabilities": {
                            "loadSession": false,
                            "promptCapabilities": { "image": false, "audio": false, "embeddedContext": false }
                        },
                        "agentInfo": { "name": "acowork-fake-acp", "version": "0.0.1" }
                    }),
                )
                .await?;
            }
            "session/new" => {
                let sid = Uuid::new_v4().to_string();
                session_id = Some(sid.clone());
                write_result(&mut out, &id, json!({ "sessionId": sid })).await?;
            }
            "session/prompt" => {
                let text = msg
                    .params
                    .as_ref()
                    .and_then(|p| p.get("prompt"))
                    .and_then(|p| p.as_array())
                    .and_then(|arr| arr.first())
                    .and_then(|item| item.get("text"))
                    .and_then(|t| t.as_str())
                    .unwrap_or("");
                let sid = session_id.clone().unwrap_or_else(|| "unknown".into());
                write_notification(
                    &mut out,
                    "session/update",
                    json!({
                        "sessionId": sid,
                        "update": {
                            "sessionUpdate": "agent_message_chunk",
                            "content": { "type": "text", "text": format!("stdio-echo:{text}") }
                        }
                    }),
                )
                .await?;
                write_notification(
                    &mut out,
                    "session/update",
                    json!({
                        "sessionId": sid,
                        "update": {
                            "sessionUpdate": "tool_call",
                            "toolCallId": "t1",
                            "title": "noop",
                            "rawInput": {}
                        }
                    }),
                )
                .await?;
                write_notification(
                    &mut out,
                    "session/update",
                    json!({
                        "sessionId": sid,
                        "update": {
                            "sessionUpdate": "tool_call_update",
                            "toolCallId": "t1",
                            "rawOutput": { "ok": true }
                        }
                    }),
                )
                .await?;
                write_result(
                    &mut out,
                    &id,
                    json!({ "stopReason": "end_turn" }),
                )
                .await?;
            }
            other => {
                write_error(
                    &mut out,
                    &id,
                    -32601,
                    format!("method not found: {other}"),
                )
                .await?;
            }
        }
    }
    Ok(())
}

async fn write_result(
    out: &mut tokio::io::Stdout,
    id: &Value,
    result: Value,
) -> anyhow::Result<()> {
    let msg = json!({ "jsonrpc": "2.0", "id": id, "result": result });
    out.write_all(serde_json::to_string(&msg)?.as_bytes()).await?;
    out.write_all(b"\n").await?;
    out.flush().await?;
    Ok(())
}

async fn write_error(
    out: &mut tokio::io::Stdout,
    id: &Value,
    code: i64,
    message: String,
) -> anyhow::Result<()> {
    let msg = json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": { "code": code, "message": message }
    });
    out.write_all(serde_json::to_string(&msg)?.as_bytes()).await?;
    out.write_all(b"\n").await?;
    out.flush().await?;
    Ok(())
}

async fn write_notification(
    out: &mut tokio::io::Stdout,
    method: &str,
    params: Value,
) -> anyhow::Result<()> {
    let msg = json!({ "jsonrpc": "2.0", "method": method, "params": params });
    out.write_all(serde_json::to_string(&msg)?.as_bytes()).await?;
    out.write_all(b"\n").await?;
    out.flush().await?;
    Ok(())
}
