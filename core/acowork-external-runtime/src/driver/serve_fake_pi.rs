//! Minimal Pi RPC server on stdio for driver integration tests.

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, stdin, stdout};

#[derive(Debug, serde::Deserialize)]
struct Incoming {
    #[serde(rename = "type")]
    type_name: Option<String>,
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    message: Option<String>,
}

/// Run until stdin EOF. Intended as `acowork-external-runtime serve-fake-pi`.
pub async fn run_serve_fake_pi() -> anyhow::Result<()> {
    let mut lines = BufReader::new(stdin()).lines();
    let mut out = stdout();
    let session_file = std::env::temp_dir()
        .join(format!("acowork-fake-pi-{}.jsonl", std::process::id()))
        .display()
        .to_string();

    while let Some(line) = lines.next_line().await? {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let msg: Incoming = match serde_json::from_str(line) {
            Ok(m) => m,
            Err(_) => continue,
        };
        let Some(cmd) = msg.type_name.as_deref() else {
            continue;
        };

        match cmd {
            "get_state" => {
                write_response(
                    &mut out,
                    &msg.id,
                    "get_state",
                    json!({
                        "sessionFile": session_file,
                        "sessionId": "fake-pi",
                        "model": { "id": "fake", "provider": "test" },
                        "isStreaming": false,
                        "isCompacting": false,
                    }),
                )
                .await?;
            }
            "prompt" => {
                let text = msg.message.as_deref().unwrap_or("");
                write_response(&mut out, &msg.id, "prompt", json!({})).await?;
                write_event(&mut out, json!({ "type": "agent_start" })).await?;
                write_event(
                    &mut out,
                    json!({
                        "type": "message_start",
                        "message": { "role": "assistant", "content": [] }
                    }),
                )
                .await?;
                let delta = format!("pi-echo:{text}");
                write_event(
                    &mut out,
                    json!({
                        "type": "message_update",
                        "assistantMessageEvent": {
                            "type": "text_delta",
                            "contentIndex": 0,
                            "delta": delta
                        },
                        "message": { "role": "assistant", "content": [{ "type": "text", "text": delta }] }
                    }),
                )
                .await?;
                write_event(
                    &mut out,
                    json!({
                        "type": "tool_execution_start",
                        "toolCallId": "t1",
                        "toolName": "echo",
                        "args": { "text": text }
                    }),
                )
                .await?;
                write_event(
                    &mut out,
                    json!({
                        "type": "tool_execution_end",
                        "toolCallId": "t1",
                        "toolName": "echo",
                        "result": { "ok": true },
                        "isError": false
                    }),
                )
                .await?;
                write_event(&mut out, json!({ "type": "agent_end" })).await?;
                write_event(&mut out, json!({ "type": "agent_settled" })).await?;
            }
            "abort" => {
                write_response(&mut out, &msg.id, "abort", json!({})).await?;
                write_event(&mut out, json!({ "type": "agent_end" })).await?;
                write_event(&mut out, json!({ "type": "agent_settled" })).await?;
            }
            other => {
                write_response(&mut out, &msg.id, other, json!({})).await?;
            }
        }
    }
    Ok(())
}

async fn write_response(
    out: &mut tokio::io::Stdout,
    id: &Option<Value>,
    command: &str,
    data: Value,
) -> anyhow::Result<()> {
    let mut msg = json!({
        "type": "response",
        "command": command,
        "success": true,
        "data": data,
    });
    if let Some(id) = id {
        msg.as_object_mut()
            .unwrap()
            .insert("id".into(), id.clone());
    }
    out.write_all(serde_json::to_string(&msg)?.as_bytes()).await?;
    out.write_all(b"\n").await?;
    out.flush().await?;
    Ok(())
}

async fn write_event(out: &mut tokio::io::Stdout, frame: Value) -> anyhow::Result<()> {
    out.write_all(serde_json::to_string(&frame)?.as_bytes())
        .await?;
    out.write_all(b"\n").await?;
    out.flush().await?;
    Ok(())
}
