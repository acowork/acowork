//! Live Claude stream-json session (NDJSON frames, not JSON-RPC).

use crate::driver::claude::stream_map::map_claude_frame;
use crate::driver::traits::{AcpStdioParts, VendorSession};
use crate::error::{ExtRuntimeError, Result};
use crate::event::VendorEvent;
use async_trait::async_trait;
use futures_util::stream::{self, BoxStream};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout};
use tokio::sync::{mpsc, Mutex};

struct LinePeer {
    stdin: Mutex<ChildStdin>,
    lines: Mutex<mpsc::UnboundedReceiver<Value>>,
    reader_task: tokio::task::JoinHandle<()>,
    next_control_id: AtomicU64,
}

impl LinePeer {
    fn new(stdin: ChildStdin, stdout: ChildStdout) -> Self {
        let (tx, rx) = mpsc::unbounded_channel();
        let reader_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        let line = line.trim();
                        if line.is_empty() {
                            continue;
                        }
                        match serde_json::from_str::<Value>(line) {
                            Ok(v) => {
                                if tx.send(v).is_err() {
                                    break;
                                }
                            }
                            Err(_) => {
                                tracing::warn!(%line, "claude: non-JSON line ignored");
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(err) => {
                        tracing::warn!(error = %err, "claude reader ended");
                        break;
                    }
                }
            }
        });
        Self {
            stdin: Mutex::new(stdin),
            lines: Mutex::new(rx),
            reader_task,
            next_control_id: AtomicU64::new(1),
        }
    }

    async fn write_json(&self, value: &Value) -> Result<()> {
        let mut guard = self.stdin.lock().await;
        guard
            .write_all(serde_json::to_string(value)?.as_bytes())
            .await?;
        guard.write_all(b"\n").await?;
        guard.flush().await?;
        Ok(())
    }

    async fn recv(&self) -> Option<Value> {
        self.lines.lock().await.recv().await
    }

    fn next_request_id(&self) -> String {
        format!(
            "acowork-ctrl-{}",
            self.next_control_id.fetch_add(1, Ordering::Relaxed)
        )
    }
}

impl Drop for LinePeer {
    fn drop(&mut self) {
        self.reader_task.abort();
    }
}

pub struct ClaudeSession {
    peer: Arc<LinePeer>,
    child: Child,
    session_id: Option<String>,
    auto_allow_tools: bool,
    disposed: bool,
}

pub async fn open_claude_session(
    parts: AcpStdioParts,
    auto_allow_tools: bool,
) -> Result<Box<dyn VendorSession>> {
    let AcpStdioParts {
        child,
        stdin,
        stdout,
        cwd: _,
        profile_id: _,
    } = parts;

    let peer = Arc::new(LinePeer::new(stdin, stdout));
    let request_id = peer.next_request_id();
    peer.write_json(&json!({
        "type": "control_request",
        "request_id": request_id,
        "request": { "subtype": "initialize" }
    }))
    .await?;

    let deadline = Instant::now() + Duration::from_secs(30);
    let mut session_id = None;
    let mut saw_init = false;
    while Instant::now() < deadline {
        let Some(frame) = peer.recv().await else {
            break;
        };
        let typ = frame.get("type").and_then(|t| t.as_str()).unwrap_or("");
        if typ == "system" && frame.get("subtype").and_then(|s| s.as_str()) == Some("init") {
            saw_init = true;
            session_id = frame
                .get("session_id")
                .and_then(|s| s.as_str())
                .map(str::to_string);
            break;
        }
        // Ignore control_response and other startup noise until init.
    }

    if !saw_init {
        return Err(ExtRuntimeError::Session(
            "claude stream-json: timed out waiting for system/init".into(),
        ));
    }

    Ok(Box::new(ClaudeSession {
        peer,
        child,
        session_id,
        auto_allow_tools,
        disposed: false,
    }))
}

async fn answer_control_request(
    peer: &LinePeer,
    frame: &Value,
    auto_allow_tools: bool,
) -> Result<()> {
    let request_id = frame.get("request_id").cloned().unwrap_or(json!(null));
    let subtype = frame
        .pointer("/request/subtype")
        .and_then(|s| s.as_str())
        .unwrap_or("");

    let response_body = match subtype {
        "can_use_tool" => {
            let tool_use_id = frame
                .pointer("/request/tool_use_id")
                .cloned()
                .unwrap_or(json!(null));
            if auto_allow_tools {
                let input = frame
                    .pointer("/request/input")
                    .cloned()
                    .unwrap_or(json!({}));
                json!({
                    "behavior": "allow",
                    "updatedInput": input,
                    "toolUseID": tool_use_id,
                })
            } else {
                json!({
                    "behavior": "deny",
                    "message": "Host ask mode: tool use denied until interactive mediation exists",
                    "toolUseID": tool_use_id,
                })
            }
        }
        "interrupt" => json!({}),
        "initialize" => json!({}),
        _ => json!({}),
    };

    peer.write_json(&json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": response_body,
        }
    }))
    .await
}

#[async_trait]
impl VendorSession for ClaudeSession {
    async fn start_turn(&mut self, input: &str) -> Result<BoxStream<'static, Result<VendorEvent>>> {
        if self.disposed {
            return Err(ExtRuntimeError::Session("session disposed".into()));
        }

        let user = json!({
            "type": "user",
            "message": {
                "role": "user",
                "content": input,
            },
            "session_id": self.session_id,
        });
        self.peer.write_json(&user).await?;

        let peer = self.peer.clone();
        let auto_allow = self.auto_allow_tools;
        let (tx, rx) = mpsc::unbounded_channel::<Result<VendorEvent>>();
        let ended = Arc::new(AtomicBool::new(false));

        let collect = tokio::spawn(async move {
            // No short wall — wait for `result` (or stream close). Control
            // requests must be answered or the CLI blocks forever.
            loop {
                let Some(frame) = peer.recv().await else {
                    break;
                };
                let typ = frame.get("type").and_then(|t| t.as_str()).unwrap_or("");
                if typ == "control_request" {
                    if let Err(err) = answer_control_request(&peer, &frame, auto_allow).await {
                        if !ended.swap(true, Ordering::SeqCst) {
                            let _ = tx.send(Ok(VendorEvent::TurnError {
                                message: err.to_string(),
                            }));
                        }
                        return;
                    }
                    continue;
                }
                for ev in map_claude_frame(&frame) {
                    let is_end =
                        matches!(ev, VendorEvent::TurnEnd | VendorEvent::TurnError { .. });
                    if is_end && ended.swap(true, Ordering::SeqCst) {
                        return;
                    }
                    if tx.send(Ok(ev)).is_err() {
                        return;
                    }
                    if is_end {
                        return;
                    }
                }
            }
            if !ended.swap(true, Ordering::SeqCst) {
                let _ = tx.send(Ok(VendorEvent::TurnError {
                    message: "claude stream closed before result".into(),
                }));
            }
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
        let request_id = self.peer.next_request_id();
        let _ = self
            .peer
            .write_json(&json!({
                "type": "control_request",
                "request_id": request_id,
                "request": { "subtype": "interrupt" }
            }))
            .await;
        Ok(())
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
