//! Minimal Claude stream-json server on stdio for driver integration tests.
//!
//! Honors `ACOWORK_FAKE_CLAUDE_RESUME` (clap owns argv for `serve-fake-claude`).
//! Ids prefixed with `fail-` force a new session so the driver can emit
//! `resume_fallback`.

use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, stdin, stdout};
use uuid::Uuid;

/// Run until stdin EOF. Intended as `acowork-external-runtime serve-fake-claude`.
pub async fn run_serve_fake_claude() -> anyhow::Result<()> {
    let mut lines = BufReader::new(stdin()).lines();
    let mut out = stdout();
    let resume = std::env::var("ACOWORK_FAKE_CLAUDE_RESUME")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let session_id = match resume.as_deref() {
        Some(id) if id.starts_with("fail-") => Uuid::new_v4().to_string(),
        Some(id) => id.to_string(),
        None => Uuid::new_v4().to_string(),
    };
    let mut init_sent = false;
    let mut turn_count: u32 = 0;

    while let Some(line) = lines.next_line().await? {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let frame: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let typ = frame.get("type").and_then(|t| t.as_str()).unwrap_or("");

        match typ {
            "control_request" => {
                let request_id = frame.get("request_id").cloned().unwrap_or(json!(null));
                let subtype = frame
                    .pointer("/request/subtype")
                    .and_then(|s| s.as_str())
                    .unwrap_or("");
                write_frame(
                    &mut out,
                    &json!({
                        "type": "control_response",
                        "response": {
                            "subtype": "success",
                            "request_id": request_id,
                            "response": {}
                        }
                    }),
                )
                .await?;
                if subtype == "initialize" && !init_sent {
                    init_sent = true;
                    write_frame(
                        &mut out,
                        &json!({
                            "type": "system",
                            "subtype": "init",
                            "session_id": session_id,
                            "model": "claude-fake",
                            "cwd": ".",
                            "tools": [],
                            "permissionMode": "default",
                        }),
                    )
                    .await?;
                }
                if subtype == "interrupt" {
                    write_frame(
                        &mut out,
                        &json!({
                            "type": "result",
                            "subtype": "error_during_execution",
                            "is_error": true,
                            "session_id": session_id,
                        }),
                    )
                    .await?;
                }
            }
            "user" => {
                let text = frame
                    .pointer("/message/content")
                    .and_then(|c| {
                        if let Some(s) = c.as_str() {
                            Some(s.to_string())
                        } else if let Some(arr) = c.as_array() {
                            Some(
                                arr.iter()
                                    .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
                                    .collect::<Vec<_>>()
                                    .join(""),
                            )
                        } else {
                            None
                        }
                    })
                    .unwrap_or_default();
                turn_count += 1;
                let delta = format!("claude-echo:{text}|turn:{turn_count}|sid:{session_id}");
                write_frame(
                    &mut out,
                    &json!({
                        "type": "stream_event",
                        "session_id": session_id,
                        "event": {
                            "type": "content_block_delta",
                            "index": 0,
                            "delta": { "type": "text_delta", "text": delta }
                        }
                    }),
                )
                .await?;
                write_frame(
                    &mut out,
                    &json!({
                        "type": "assistant",
                        "session_id": session_id,
                        "message": {
                            "role": "assistant",
                            "content": [{
                                "type": "tool_use",
                                "id": "t1",
                                "name": "Echo",
                                "input": { "text": text }
                            }]
                        }
                    }),
                )
                .await?;
                write_frame(
                    &mut out,
                    &json!({
                        "type": "result",
                        "subtype": "success",
                        "session_id": session_id,
                        "is_error": false,
                        "result": delta
                    }),
                )
                .await?;
            }
            _ => {}
        }
    }
    Ok(())
}

async fn write_frame(out: &mut tokio::io::Stdout, frame: &Value) -> anyhow::Result<()> {
    out.write_all(serde_json::to_string(frame)?.as_bytes())
        .await?;
    out.write_all(b"\n").await?;
    out.flush().await?;
    Ok(())
}
