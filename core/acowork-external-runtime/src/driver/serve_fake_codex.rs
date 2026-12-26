//! Minimal Codex app-server on stdio for driver integration tests.
//!
//! Speaks initialize / thread/start / turn/start without a `jsonrpc` field,
//! emits agentMessage deltas + turn/completed.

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

/// Run until stdin EOF. Intended as `acowork-external-runtime serve-fake-codex`.
pub async fn run_serve_fake_codex() -> anyhow::Result<()> {
    let mut lines = BufReader::new(stdin()).lines();
    let mut out = stdout();
    let mut thread_id: Option<String> = None;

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
            continue;
        };

        match method {
            "initialize" => {
                write_result(
                    &mut out,
                    &id,
                    json!({
                        "serverInfo": { "name": "acowork-fake-codex", "version": "0.0.1" }
                    }),
                )
                .await?;
            }
            "thread/start" => {
                let tid = Uuid::new_v4().to_string();
                thread_id = Some(tid.clone());
                write_result(&mut out, &id, json!({ "thread": { "id": tid } })).await?;
            }
            "turn/start" => {
                let text = msg
                    .params
                    .as_ref()
                    .and_then(|p| p.get("input"))
                    .and_then(|i| i.as_array())
                    .and_then(|arr| arr.first())
                    .and_then(|item| item.get("text"))
                    .and_then(|t| t.as_str())
                    .unwrap_or("")
                    .to_string();
                let tid = thread_id.clone().unwrap_or_else(|| "unknown".into());
                let turn_id = Uuid::new_v4().to_string();
                // Real app-server: turn/start result first (in-progress), then
                // async notifications including turn/completed.
                write_result(
                    &mut out,
                    &id,
                    json!({
                        "turn": { "id": turn_id, "status": "inProgress" }
                    }),
                )
                .await?;
                write_notification(
                    &mut out,
                    "turn/started",
                    json!({ "threadId": tid, "turn": { "id": turn_id } }),
                )
                .await?;
                write_notification(
                    &mut out,
                    "item/agentMessage/delta",
                    json!({
                        "threadId": tid,
                        "turnId": turn_id,
                        "delta": format!("codex-echo:{text}")
                    }),
                )
                .await?;
                write_notification(
                    &mut out,
                    "turn/completed",
                    json!({
                        "threadId": tid,
                        "turn": { "id": turn_id, "status": "completed" }
                    }),
                )
                .await?;
            }
            "turn/interrupt" => {
                write_result(&mut out, &id, json!({ "ok": true })).await?;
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
    // Codex: no `jsonrpc` field.
    let msg = json!({ "id": id, "result": result });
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
    let msg = json!({ "method": method, "params": params });
    out.write_all(serde_json::to_string(&msg)?.as_bytes()).await?;
    out.write_all(b"\n").await?;
    out.flush().await?;
    Ok(())
}
