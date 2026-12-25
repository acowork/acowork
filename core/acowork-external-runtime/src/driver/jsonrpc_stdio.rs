//! NDJSON JSON-RPC 2.0 peer over a child process stdio pair.

use crate::error::{ExtRuntimeError, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot, Mutex};

#[derive(Debug, Serialize)]
struct OutRequest<'a> {
    jsonrpc: &'static str,
    id: u64,
    method: &'a str,
    params: &'a Value,
}

#[derive(Debug, Serialize)]
struct OutNotify<'a> {
    jsonrpc: &'static str,
    method: &'a str,
    params: &'a Value,
}

#[derive(Debug, Deserialize)]
struct Incoming {
    #[serde(default)]
    id: Option<Value>,
    #[serde(default)]
    method: Option<String>,
    #[serde(default)]
    params: Option<Value>,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    error: Option<Value>,
}

type PendingMap = Arc<Mutex<HashMap<u64, oneshot::Sender<std::result::Result<Value, String>>>>>;

#[derive(Debug, Clone)]
pub struct IncomingNotification {
    pub method: String,
    pub params: Value,
}

pub struct JsonRpcPeer {
    stdin: Mutex<ChildStdin>,
    next_id: AtomicU64,
    pending: PendingMap,
    notifications: Mutex<mpsc::UnboundedReceiver<IncomingNotification>>,
    reader_task: tokio::task::JoinHandle<()>,
}

impl JsonRpcPeer {
    pub fn new(stdin: ChildStdin, stdout: ChildStdout) -> Self {
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let (notif_tx, notif_rx) = mpsc::unbounded_channel();
        let pending_reader = pending.clone();

        let reader_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        handle_incoming_line(&line, &pending_reader, &notif_tx).await;
                    }
                    Ok(None) => break,
                    Err(err) => {
                        tracing::warn!(error = %err, "ACP stdio reader ended");
                        break;
                    }
                }
            }
        });

        Self {
            stdin: Mutex::new(stdin),
            next_id: AtomicU64::new(1),
            pending,
            notifications: Mutex::new(notif_rx),
            reader_task,
        }
    }

    pub async fn request(&self, method: &str, params: Value) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);

        let msg = OutRequest {
            jsonrpc: "2.0",
            id,
            method,
            params: &params,
        };
        self.write_line(&serde_json::to_string(&msg)?).await?;

        match tokio::time::timeout(std::time::Duration::from_secs(60), rx).await {
            Ok(Ok(Ok(value))) => Ok(value),
            Ok(Ok(Err(err))) => Err(ExtRuntimeError::Session(format!(
                "JSON-RPC error on `{method}`: {err}"
            ))),
            Ok(Err(_)) => Err(ExtRuntimeError::Session(format!(
                "JSON-RPC response channel closed for `{method}`"
            ))),
            Err(_) => {
                self.pending.lock().await.remove(&id);
                Err(ExtRuntimeError::Session(format!(
                    "JSON-RPC timeout waiting for `{method}`"
                )))
            }
        }
    }

    pub async fn notify(&self, method: &str, params: Value) -> Result<()> {
        let msg = OutNotify {
            jsonrpc: "2.0",
            method,
            params: &params,
        };
        self.write_line(&serde_json::to_string(&msg)?).await
    }

    pub async fn recv_notification(&self) -> Option<IncomingNotification> {
        self.notifications.lock().await.recv().await
    }

    async fn write_line(&self, line: &str) -> Result<()> {
        let mut stdin = self.stdin.lock().await;
        stdin.write_all(line.as_bytes()).await?;
        stdin.write_all(b"\n").await?;
        stdin.flush().await?;
        Ok(())
    }
}

impl Drop for JsonRpcPeer {
    fn drop(&mut self) {
        self.reader_task.abort();
    }
}

async fn handle_incoming_line(
    line: &str,
    pending: &PendingMap,
    notif_tx: &mpsc::UnboundedSender<IncomingNotification>,
) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    let Ok(msg) = serde_json::from_str::<Incoming>(line) else {
        tracing::warn!(%line, "ACP stdio: non-JSON line ignored");
        return;
    };

    if let Some(id) = coerce_id(msg.id) {
        let mut map = pending.lock().await;
        if let Some(tx) = map.remove(&id) {
            let outcome = match msg.error {
                Some(err) => Err(err.to_string()),
                None => Ok(msg.result.unwrap_or(Value::Null)),
            };
            let _ = tx.send(outcome);
        }
        return;
    }

    if let Some(method) = msg.method {
        let _ = notif_tx.send(IncomingNotification {
            method,
            params: msg.params.unwrap_or(Value::Null),
        });
    }
}

fn coerce_id(id: Option<Value>) -> Option<u64> {
    match id? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}
