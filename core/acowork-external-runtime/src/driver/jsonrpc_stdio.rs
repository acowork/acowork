//! NDJSON RPC peer over a child process stdio pair.
//!
//! ACP uses JSON-RPC 2.0 (`jsonrpc: "2.0"`). Codex app-server uses the same
//! method/id/params shape **without** the `jsonrpc` field — configure via
//! [`NdjsonRpcOptions`].

use crate::error::{ExtRuntimeError, Result};
use crate::session::permission_gate::{acp_permission_outcome, permission_gate};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot, Mutex};

/// Default bound for short setup calls (`initialize`, `session/new`, `thread/start`).
pub const DEFAULT_REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy)]
pub struct NdjsonRpcOptions {
    /// When true, emit `jsonrpc: "2.0"` on every outbound message (ACP).
    pub include_jsonrpc: bool,
}

impl Default for NdjsonRpcOptions {
    fn default() -> Self {
        Self {
            include_jsonrpc: true,
        }
    }
}

impl NdjsonRpcOptions {
    pub const fn acp() -> Self {
        Self {
            include_jsonrpc: true,
        }
    }

    pub const fn codex() -> Self {
        Self {
            include_jsonrpc: false,
        }
    }
}

/// How to answer vendor → host JSON-RPC/NDJSON requests (method + id).
#[derive(Debug, Clone)]
pub enum ServerRequestPolicy {
    /// ACP `session/request_permission` → allow-once; others method-not-found.
    /// Used by CLI / conformance (no Host session bound).
    AcpAllowOnce,
    /// ACP permission waits on Host Desktop approval for `host_session_id`.
    AcpHostMediated { host_session_id: String },
    /// Codex approval/elicitation methods → accept (full_access / approvalPolicy=never).
    CodexAutoApprove,
    /// Codex approval/elicitation waits on Host Desktop for `host_session_id`.
    CodexHostMediated { host_session_id: String },
    /// Codex approval/elicitation → decline (no Host session bound; no fail-open).
    CodexRejectApprovals,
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
    options: NdjsonRpcOptions,
}

impl JsonRpcPeer {
    pub fn new(stdin: ChildStdin, stdout: ChildStdout) -> Self {
        Self::with_options(
            stdin,
            stdout,
            NdjsonRpcOptions::acp(),
            ServerRequestPolicy::AcpAllowOnce,
        )
    }

    pub fn with_options(
        stdin: ChildStdin,
        stdout: ChildStdout,
        options: NdjsonRpcOptions,
        server_policy: ServerRequestPolicy,
    ) -> Self {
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
                        handle_incoming_line(
                            &line,
                            &pending_reader,
                            &stdin_reader,
                            &notif_tx,
                            options,
                            server_policy.clone(),
                        )
                        .await;
                    }
                    Ok(None) => break,
                    Err(err) => {
                        tracing::warn!(error = %err, "NDJSON RPC reader ended");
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
            options,
        }
    }

    /// Short-call helper (60s). Prefer [`Self::request_timeout`] for long RPCs.
    pub async fn request(&self, method: &str, params: Value) -> Result<Value> {
        self.request_timeout(method, params, Some(DEFAULT_REQUEST_TIMEOUT))
            .await
    }

    /// Request with an optional deadline.
    ///
    /// Pass `None` for long-running calls (ACP `session/prompt`). Codex
    /// `turn/start` also uses `None`, but completion is `turn/completed`
    /// notifications — the RPC reply is only the in-progress ACK.
    pub async fn request_timeout(
        &self,
        method: &str,
        params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending.lock().await.insert(id, tx);

        let msg = self.envelope_request(id, method, &params);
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
        let msg = self.envelope_notify(method, &params);
        self.write_line(&serde_json::to_string(&msg)?).await
    }

    pub async fn recv_notification(&self) -> Option<IncomingNotification> {
        self.notifications.lock().await.recv().await
    }

    fn envelope_request(&self, id: u64, method: &str, params: &Value) -> Value {
        let mut map = serde_json::Map::new();
        if self.options.include_jsonrpc {
            map.insert("jsonrpc".into(), Value::String("2.0".into()));
        }
        map.insert("id".into(), Value::Number(id.into()));
        map.insert("method".into(), Value::String(method.into()));
        map.insert("params".into(), params.clone());
        Value::Object(map)
    }

    fn envelope_notify(&self, method: &str, params: &Value) -> Value {
        let mut map = serde_json::Map::new();
        if self.options.include_jsonrpc {
            map.insert("jsonrpc".into(), Value::String("2.0".into()));
        }
        map.insert("method".into(), Value::String(method.into()));
        map.insert("params".into(), params.clone());
        Value::Object(map)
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
    options: NdjsonRpcOptions,
    server_policy: ServerRequestPolicy,
) {
    let line = line.trim();
    if line.is_empty() {
        return;
    }
    let Ok(msg) = serde_json::from_str::<Incoming>(line) else {
        tracing::warn!(%line, "NDJSON RPC: non-JSON line ignored");
        return;
    };

    // Request = method + id; notification = method only; response = id + result|error.
    if let Some(method) = msg.method {
        if let Some(id) = msg.id {
            respond_to_server_request(
                stdin,
                id,
                &method,
                msg.params.unwrap_or(Value::Null),
                options,
                server_policy,
            )
            .await;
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

async fn respond_to_server_request(
    stdin: &SharedStdin,
    id: Value,
    method: &str,
    params: Value,
    options: NdjsonRpcOptions,
    policy: ServerRequestPolicy,
) {
    match policy {
        ServerRequestPolicy::AcpAllowOnce => match method {
            "session/request_permission" => {
                let result = acp_permission_outcome(true, &params);
                write_response(stdin, &id, &result, options).await;
            }
            other => {
                tracing::warn!(method = other, "ACP: rejecting unsupported server request");
                write_error_response(stdin, &id, -32601, "method not found", options).await;
            }
        },
        ServerRequestPolicy::AcpHostMediated { host_session_id } => match method {
            "session/request_permission" => {
                let approved = permission_gate()
                    .decide(&host_session_id, &params)
                    .await;
                let result = acp_permission_outcome(approved, &params);
                write_response(stdin, &id, &result, options).await;
            }
            other => {
                tracing::warn!(method = other, "ACP: rejecting unsupported server request");
                write_error_response(stdin, &id, -32601, "method not found", options).await;
            }
        },
        ServerRequestPolicy::CodexAutoApprove => {
            if is_codex_approval_method(method) {
                let result = json!({ "decision": "accept" });
                write_response(stdin, &id, &result, options).await;
            } else {
                tracing::warn!(method, "Codex: rejecting unsupported server request");
                write_error_response(stdin, &id, -32601, "method not found", options).await;
            }
        }
        ServerRequestPolicy::CodexHostMediated { host_session_id } => {
            if is_codex_approval_method(method) {
                let approved = permission_gate()
                    .decide(&host_session_id, &params)
                    .await;
                let decision = if approved { "accept" } else { "decline" };
                let result = json!({ "decision": decision });
                write_response(stdin, &id, &result, options).await;
            } else {
                tracing::warn!(method, "Codex: rejecting unsupported server request");
                write_error_response(stdin, &id, -32601, "method not found", options).await;
            }
        }
        ServerRequestPolicy::CodexRejectApprovals => {
            if is_codex_approval_method(method) {
                // No Host session — do not fail-open.
                let result = json!({ "decision": "decline" });
                write_response(stdin, &id, &result, options).await;
            } else {
                tracing::warn!(method, "Codex: rejecting unsupported server request");
                write_error_response(stdin, &id, -32601, "method not found", options).await;
            }
        }
    }
}

fn is_codex_approval_method(method: &str) -> bool {
    method.contains("requestApproval")
        || method.contains("requestUserInput")
        || method.contains("elicitation")
}

async fn write_response(
    stdin: &SharedStdin,
    id: &Value,
    result: &Value,
    options: NdjsonRpcOptions,
) {
    let mut map = serde_json::Map::new();
    if options.include_jsonrpc {
        map.insert("jsonrpc".into(), Value::String("2.0".into()));
    }
    map.insert("id".into(), id.clone());
    map.insert("result".into(), result.clone());
    if let Ok(line) = serde_json::to_string(&Value::Object(map))
        && let Err(err) = write_line_to(stdin, &line).await
    {
        tracing::warn!(error = %err, "NDJSON RPC: failed to answer server request");
    }
}

async fn write_error_response(
    stdin: &SharedStdin,
    id: &Value,
    code: i64,
    message: &str,
    options: NdjsonRpcOptions,
) {
    let mut map = serde_json::Map::new();
    if options.include_jsonrpc {
        map.insert("jsonrpc".into(), Value::String("2.0".into()));
    }
    map.insert("id".into(), id.clone());
    map.insert(
        "error".into(),
        json!({ "code": code, "message": message }),
    );
    if let Ok(line) = serde_json::to_string(&Value::Object(map)) {
        let _ = write_line_to(stdin, &line).await;
    }
}

fn coerce_id(id: Option<Value>) -> Option<u64> {
    match id? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acp_envelope_includes_jsonrpc() {
        let peer_opts = NdjsonRpcOptions::acp();
        let mut map = serde_json::Map::new();
        if peer_opts.include_jsonrpc {
            map.insert("jsonrpc".into(), Value::String("2.0".into()));
        }
        map.insert("method".into(), Value::String("initialize".into()));
        let v = Value::Object(map);
        assert_eq!(v.get("jsonrpc").and_then(|x| x.as_str()), Some("2.0"));
    }

    #[test]
    fn codex_envelope_omits_jsonrpc() {
        assert!(!NdjsonRpcOptions::codex().include_jsonrpc);
    }
}
