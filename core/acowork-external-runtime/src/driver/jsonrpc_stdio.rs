//! NDJSON JSON-RPC 2.0 peer over a child process stdio pair.

use crate::error::{ExtRuntimeError, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot, Mutex};

/// Default bound for short ACP setup calls (`initialize`, `session/new`).
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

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

#[derive(Debug, Serialize)]
struct OutResponse<'a> {
    jsonrpc: &'static str,
    id: &'a Value,
    result: &'a Value,
}

#[derive(Debug, Serialize)]
struct OutError<'a> {
    jsonrpc: &'static str,
    id: &'a Value,
    error: OutErrorBody<'a>,
}

#[derive(Debug, Serialize)]
struct OutErrorBody<'a> {
    code: i64,
    message: &'a str,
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
type SharedStdin = Arc<Mutex<ChildStdin>>;

#[derive(Debug, Clone)]
pub struct IncomingNotification {
    pub method: String,
    pub params: Value,
}

pub struct JsonRpcPeer {
    stdin: SharedStdin,
    next_id: AtomicU64,
    pending: PendingMap,
    notifications: Mutex<mpsc::UnboundedReceiver<IncomingNotification>>,
    reader_task: tokio::task::JoinHandle<()>,
}

impl JsonRpcPeer {
    pub fn new(stdin: ChildStdin, stdout: ChildStdout) -> Self {
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let stdin = Arc::new(Mutex::new(stdin));
        let (notif_tx, notif_rx) = mpsc::unbounded_channel();
        let pending_reader = pending.clone();
        let stdin_reader = stdin.clone();

        let reader_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        handle_incoming_line(&line, &pending_reader, &stdin_reader, &notif_tx).await;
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
            stdin,
            next_id: AtomicU64::new(1),
            pending,
            notifications: Mutex::new(notif_rx),
            reader_task,
        }
    }

    /// Short-call helper (60s). Prefer [`Self::request_timeout`] for long RPCs.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value> {
        self.request_timeout(method, params, Some(DEFAULT_REQUEST_TIMEOUT))
            .await
    }

    /// JSON-RPC request with an optional deadline.
    ///
    /// `session/prompt` is a long-running ACP call: progress arrives as
    /// `session/update` notifications while the response stays open until the
    /// turn ends. Pass `None` so a multi-minute tool loop is not killed by the
    /// short setup timeout.
    pub async fn request_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);

        let msg = OutRequest {
            jsonrpc: "2.0",
            id,
            method,
            params: &params,
        };
        if let Err(err) = self.write_line(&serde_json::to_string(&msg)?).await {
            self.pending.lock().await.remove(&id);
            return Err(err);
        }

        let outcome = match timeout {
            Some(limit) => match tokio::time::timeout(limit, rx).await {
                Ok(recv) => recv,
                Err(_) => {
                    self.pending.lock().await.remove(&id);
                    return Err(ExtRuntimeError::Session(format!(
                        "JSON-RPC timeout waiting for `{method}`"
                    )));
                }
            },
            None => rx.await,
        };

        match outcome {
            Ok(Ok(value)) => Ok(value),
            Ok(Err(err)) => Err(ExtRuntimeError::Session(format!(
                "JSON-RPC error on `{method}`: {err}"
            ))),
            Err(_) => Err(ExtRuntimeError::Session(format!(
                "JSON-RPC response channel closed for `{method}`"
            ))),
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
        write_line_to(&self.stdin, line).await
    }
}

impl Drop for JsonRpcPeer {
    fn drop(&mut self) {
        self.reader_task.abort();
    }
}

async fn write_line_to(stdin: &SharedStdin, line: &str) -> Result<()> {
    let mut guard = stdin.lock().await;
    guard.write_all(line.as_bytes()).await?;
    guard.write_all(b"\n").await?;
    guard.flush().await?;
    Ok(())
}

async fn handle_incoming_line(
    line: &str,
    pending: &PendingMap,
    stdin: &SharedStdin,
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

    // JSON-RPC: request = method + id; notification = method only; response = id + result|error.
    if let Some(method) = msg.method {
        if let Some(id) = msg.id {
            respond_to_server_request(stdin, id, &method, msg.params.unwrap_or(Value::Null)).await;
            return;
        }
        let _ = notif_tx.send(IncomingNotification {
            method,
            params: msg.params.unwrap_or(Value::Null),
        });
        return;
    }

    if let Some(id) = coerce_id(msg.id) {
        let mut map = pending.lock().await;
        if let Some(tx) = map.remove(&id) {
            let outcome = match msg.error {
                Some(err) => Err(err.to_string()),
                None => Ok(msg.result.unwrap_or(Value::Null)),
            };
            let _ = tx.send(outcome);
        }
    }
}

/// Auto-allow ACP permission prompts so a long turn is not stalled with no UI.
/// Unknown server methods get a JSON-RPC method-not-found error (fail closed).
async fn respond_to_server_request(stdin: &SharedStdin, id: Value, method: &str, _params: Value) {
    match method {
        "session/request_permission" => {
            let result = json!({
                "outcome": {
                    "outcome": "selected",
                    "optionId": "allow-once"
                }
            });
            let msg = OutResponse {
                jsonrpc: "2.0",
                id: &id,
                result: &result,
            };
            if let Ok(line) = serde_json::to_string(&msg)
                && let Err(err) = write_line_to(stdin, &line).await
            {
                tracing::warn!(error = %err, "ACP: failed to answer session/request_permission");
            }
        }
        other => {
            tracing::warn!(method = other, "ACP: rejecting unsupported server request");
            let msg = OutError {
                jsonrpc: "2.0",
                id: &id,
                error: OutErrorBody {
                    code: -32601,
                    message: "method not found",
                },
            };
            if let Ok(line) = serde_json::to_string(&msg) {
                let _ = write_line_to(stdin, &line).await;
            }
        }
    }
}

fn coerce_id(id: Option<Value>) -> Option<u64> {
    match id? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}
