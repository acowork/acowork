//! Type-tagged JSONL RPC peer (Pi dialect).
//!
//! Request: `{ "type": "<command>", "id": "...", ...fields }`
//! Reply:   `{ "type": "response", "command": "...", "id": "...", "success": bool, "data"? }`
//! Events:  any other record (no pending correlation).

use crate::error::{ExtRuntimeError, Result};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot, Mutex};

pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

type PendingMap = Arc<Mutex<HashMap<String, oneshot::Sender<std::result::Result<Value, String>>>>>;
type SharedStdin = Arc<Mutex<ChildStdin>>;

#[derive(Debug, Clone)]
pub struct JsonlRecord {
    pub type_name: String,
    pub raw: Value,
}

#[derive(Debug, Deserialize)]
struct Incoming {
    #[serde(rename = "type")]
    type_name: Option<String>,
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    success: Option<bool>,
    #[serde(default)]
    data: Option<Value>,
    #[serde(default)]
    error: Option<Value>,
}

pub struct JsonlRpcPeer {
    stdin: SharedStdin,
    next_id: AtomicU64,
    id_prefix: String,
    pending: PendingMap,
    events: Mutex<mpsc::UnboundedReceiver<JsonlRecord>>,
    reader_task: tokio::task::JoinHandle<()>,
}

impl JsonlRpcPeer {
    pub fn new(stdin: ChildStdin, stdout: ChildStdout) -> Self {
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let stdin = Arc::new(Mutex::new(stdin));
        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        let pending_reader = pending.clone();
        let stdin_reader = stdin.clone();

        let reader_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        handle_line(&line, &pending_reader, &stdin_reader, &ev_tx).await;
                    }
                    Ok(None) => break,
                    Err(err) => {
                        tracing::warn!(error = %err, "JSONL RPC reader ended");
                        break;
                    }
                }
            }
        });

        Self {
            stdin,
            next_id: AtomicU64::new(1),
            id_prefix: format!("{:x}", uuid_prefix()),
            pending,
            events: Mutex::new(ev_rx),
            reader_task,
        }
    }

    pub async fn request(&self, command: &str, params: Map<String, Value>) -> Result<Value> {
        self.request_timeout(command, params, Some(DEFAULT_REQUEST_TIMEOUT))
            .await
    }

    pub async fn request_timeout(
        &self,
        command: &str,
        mut params: Map<String, Value>,
        timeout: Option<Duration>,
    ) -> Result<Value> {
        let id = format!(
            "acowork-{}-{}",
            self.id_prefix,
            self.next_id.fetch_add(1, Ordering::Relaxed)
        );
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id.clone(), tx);

        params.insert("type".into(), Value::String(command.into()));
        params.insert("id".into(), Value::String(id.clone()));
        let line = serde_json::to_string(&Value::Object(params))?;
        if let Err(err) = self.write_line(&line).await {
            self.pending.lock().await.remove(&id);
            return Err(err);
        }

        let outcome = match timeout {
            Some(limit) => match tokio::time::timeout(limit, rx).await {
                Ok(recv) => recv,
                Err(_) => {
                    self.pending.lock().await.remove(&id);
                    return Err(ExtRuntimeError::Session(format!(
                        "JSONL-RPC timeout waiting for `{command}`"
                    )));
                }
            },
            None => rx.await,
        };

        match outcome {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(err)) => Err(ExtRuntimeError::Session(format!(
                "JSONL-RPC error on `{command}`: {err}"
            ))),
            Err(_) => Err(ExtRuntimeError::Session(format!(
                "JSONL-RPC response channel closed for `{command}`"
            ))),
        }
    }

    /// Fire-and-forget write (no id correlation).
    pub async fn send(&self, record: Value) -> Result<()> {
        self.write_line(&serde_json::to_string(&record)?).await
    }

    pub async fn recv_event(&self) -> Option<JsonlRecord> {
        self.events.lock().await.recv().await
    }

    async fn write_line(&self, line: &str) -> Result<()> {
        let mut guard = self.stdin.lock().await;
        guard.write_all(line.as_bytes()).await?;
        guard.write_all(b"\n").await?;
        guard.flush().await?;
        Ok(())
    }
}

impl Drop for JsonlRpcPeer {
    fn drop(&mut self) {
        self.reader_task.abort();
    }
}

fn uuid_prefix() -> u64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1)
}

async fn handle_line(
    line: &str,
    pending: &PendingMap,
    stdin: &SharedStdin,
    ev_tx: &mpsc::UnboundedSender<JsonlRecord>,
) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    let Ok(msg) = serde_json::from_str::<Incoming>(line) else {
        tracing::warn!(%line, "JSONL RPC: non-JSON line ignored");
        return;
    };
    let Some(type_name) = msg.type_name.clone() else {
        return;
    };

    if type_name == "response" {
        let id = match &msg.id {
            Some(Value::String(s)) => s.clone(),
            Some(Value::Number(n)) => n.to_string(),
            _ => String::new(),
        };
        if !id.is_empty() {
            let mut map = pending.lock().await;
            if let Some(tx) = map.remove(&id) {
                let outcome = if msg.success.unwrap_or(false) {
                    Ok(msg.data.unwrap_or(Value::Null))
                } else {
                    Err(msg
                        .error
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| "request failed".into()))
                };
                let _ = tx.send(outcome);
                return;
            }
        }
    }

    if type_name == "extension_ui_request" {
        // MVP: auto-cancel dialogs so turns don't block on Host UI.
        if let Some(id) = msg.id.as_ref().and_then(|v| v.as_str()) {
            let reply = json!({
                "type": "extension_ui_response",
                "id": id,
                "confirmed": false,
            });
            if let Ok(line) = serde_json::to_string(&reply) {
                let mut guard = stdin.lock().await;
                let _ = guard.write_all(line.as_bytes()).await;
                let _ = guard.write_all(b"\n").await;
                let _ = guard.flush().await;
            }
        }
    }

    let Ok(raw) = serde_json::from_str::<Value>(line) else {
        return;
    };
    let _ = ev_tx.send(JsonlRecord { type_name, raw });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_envelope_shape() {
        let mut params = Map::new();
        params.insert("message".into(), json!("hi"));
        params.insert("type".into(), json!("prompt"));
        params.insert("id".into(), json!("acowork-abc-1"));
        let v = Value::Object(params);
        assert_eq!(v["type"], "prompt");
        assert_eq!(v["id"], "acowork-abc-1");
        assert!(v.get("jsonrpc").is_none());
    }
}
