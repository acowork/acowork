//! Live Codex app-server session (NDJSON RPC without `jsonrpc` field).

use crate::driver::codex::map::{
    map_codex_notification, read_thread_id, read_thread_model, read_turn_id,
};
use crate::driver::jsonrpc_stdio::{JsonRpcPeer, NdjsonRpcOptions, ServerRequestPolicy};
use crate::driver::traits::{AcpStdioParts, VendorSession};
use crate::error::{ExtRuntimeError, Result};
use crate::event::VendorEvent;
use async_trait::async_trait;
use futures_util::stream::{self, BoxStream};
use futures_util::StreamExt;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::process::Child;
use tokio::sync::Mutex;

pub struct CodexSession {
    peer: Arc<JsonRpcPeer>,
    child: Child,
    thread_id: String,
    /// From `thread/start|resume` — Host Status read-only (set unsupported).
    model: Option<String>,
    /// From `model/list` after open (W2.1); empty when RPC unsupported.
    available_models: Vec<String>,
    last_turn_id: Arc<Mutex<Option<String>>>,
    permission: Value,
    disposed: bool,
    open_notice: Option<(String, String)>,
}

fn server_request_policy(
    permission: &Value,
    host_session_id: Option<&str>,
) -> ServerRequestPolicy {
    // Only auto-accept when Host asked for full_access (`approvalPolicy: never`).
    // Otherwise mediate via Host UI when a Host session is bound; reject when not.
    let never = permission
        .get("approvalPolicy")
        .and_then(|v| v.as_str())
        == Some("never");
    if never {
        return ServerRequestPolicy::CodexAutoApprove;
    }
    match host_session_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sid) => ServerRequestPolicy::CodexHostMediated {
            host_session_id: sid.to_string(),
        },
        None => ServerRequestPolicy::CodexRejectApprovals,
    }
}

fn merge_permission(base: &mut Value, permission: &Value) {
    if let (Some(obj), Some(perm)) = (base.as_object_mut(), permission.as_object()) {
        for (k, v) in perm {
            obj.insert(k.clone(), v.clone());
        }
    }
}

async fn thread_start(
    peer: &JsonRpcPeer,
    cwd: &std::path::Path,
    permission: &Value,
) -> Result<(String, Option<String>)> {
    let mut start_params = json!({
        "cwd": cwd,
        "threadSource": "user",
    });
    merge_permission(&mut start_params, permission);
    let opened = peer.request("thread/start", start_params).await?;
    let thread_id = read_thread_id(&opened).ok_or_else(|| {
        ExtRuntimeError::Session(format!("codex thread/start missing thread id: {opened}"))
    })?;
    Ok((thread_id, read_thread_model(&opened)))
}

pub async fn open_codex_session(
    parts: AcpStdioParts,
    permission: Value,
) -> Result<Box<dyn VendorSession>> {
    let AcpStdioParts {
        child,
        stdin,
        stdout,
        cwd,
        profile_id: _,
        resume_session_id,
        host_session_id,
        mcp_servers: _,
    } = parts;

    let peer = Arc::new(JsonRpcPeer::with_options(
        stdin,
        stdout,
        NdjsonRpcOptions::codex(),
        server_request_policy(&permission, host_session_id.as_deref()),
    ));

    peer.request(
        "initialize",
        json!({
            "clientInfo": {
                "name": "acowork",
                "title": "ACowork",
                "version": env!("CARGO_PKG_VERSION")
            },
            "capabilities": { "experimentalApi": true }
        }),
    )
    .await?;
    peer.notify("initialized", json!({})).await?;

    let mut open_notice = None;
    let (thread_id, model) = if let Some(resume_id) = resume_session_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mut resume_params = json!({
            "threadId": resume_id,
            "excludeTurns": true,
        });
        merge_permission(&mut resume_params, &permission);
        match peer.request("thread/resume", resume_params).await {
            Ok(resumed) => (
                read_thread_id(&resumed).unwrap_or_else(|| resume_id.to_string()),
                read_thread_model(&resumed),
            ),
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    resume_id,
                    "Codex thread/resume failed — falling back to thread/start"
                );
                open_notice = Some((
                    "resume_fallback".into(),
                    format!(
                        "Could not restore the previous Codex thread ({err}). Started a new thread — earlier turns in this chat may not be in the model context."
                    ),
                ));
                thread_start(&peer, &cwd, &permission).await?
            }
        }
    } else {
        thread_start(&peer, &cwd, &permission).await?
    };

    let available_models = fetch_model_list(&peer).await;

    Ok(Box::new(CodexSession {
        peer,
        child,
        thread_id,
        model,
        available_models,
        last_turn_id: Arc::new(Mutex::new(None)),
        permission,
        disposed: false,
        open_notice,
    }))
}

/// Best-effort `model/list` for Host GET /model (picker stays off until set works).
async fn fetch_model_list(peer: &JsonRpcPeer) -> Vec<String> {
    match peer
        .request(
            "model/list",
            json!({
                "limit": 64,
                "includeHidden": false
            }),
        )
        .await
    {
        Ok(reply) => parse_model_list(&reply),
        Err(err) => {
            tracing::debug!(error = %err, "codex model/list unavailable");
            Vec::new()
        }
    }
}

fn parse_model_list(reply: &Value) -> Vec<String> {
    let arr = reply
        .get("data")
        .or_else(|| reply.get("models"))
        .or_else(|| reply.get("items"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut out = Vec::new();
    for item in arr {
        let id = item
            .get("id")
            .or_else(|| item.get("model"))
            .or_else(|| item.get("name"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        if let Some(id) = id {
            out.push(id.to_string());
        }
    }
    out
}

#[async_trait]
impl VendorSession for CodexSession {
    async fn start_turn(&mut self, input: &str) -> Result<BoxStream<'static, Result<VendorEvent>>> {
        if self.disposed {
            return Err(ExtRuntimeError::Session("session disposed".into()));
        }

        let mut params = json!({
            "threadId": self.thread_id,
            "input": [{ "type": "text", "text": input }],
        });
        merge_permission(&mut params, &self.permission);

        let peer = self.peer.clone();
        let last_turn = self.last_turn_id.clone();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<VendorEvent>>();
        let ended = Arc::new(AtomicBool::new(false));

        let collect = tokio::spawn(async move {
            let peer_notif = peer.clone();
            let tx_notif = tx.clone();
            let last_turn_notif = last_turn.clone();
            let ended_notif = ended.clone();
            // Completion is `turn/completed` (or error), not the turn/start RPC
            // reply — that returns immediately with in-progress status.
            let drain = tokio::spawn(async move {
                while let Some(n) = peer_notif.recv_notification().await {
                    if n.method == "turn/started"
                        && let Some(tid) = read_turn_id(&n.params)
                    {
                        *last_turn_notif.lock().await = Some(tid);
                    }
                    for ev in map_codex_notification(&n.method, &n.params) {
                        let is_end =
                            matches!(ev, VendorEvent::TurnEnd | VendorEvent::TurnError { .. });
                        if is_end && ended_notif.swap(true, Ordering::SeqCst) {
                            return;
                        }
                        if tx_notif.send(Ok(ev)).is_err() {
                            return;
                        }
                        if is_end {
                            return;
                        }
                    }
                }
                if !ended_notif.swap(true, Ordering::SeqCst) {
                    let _ = tx_notif.send(Ok(VendorEvent::TurnError {
                        message: "codex notification stream closed before turn/completed".into(),
                    }));
                }
            });

            match peer.request_timeout("turn/start", params, None).await {
                Ok(reply) => {
                    if let Some(tid) = read_turn_id(&reply) {
                        *last_turn.lock().await = Some(tid);
                    }
                    // Wait for drain to see turn/completed — never synthesize
                    // TurnEnd from the ACK alone.
                    let _ = drain.await;
                }
                Err(err) => {
                    drain.abort();
                    if !ended.swap(true, Ordering::SeqCst) {
                        let _ = tx.send(Ok(VendorEvent::TurnError {
                            message: err.to_string(),
                        }));
                    }
                }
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
        let turn_id = self.last_turn_id.lock().await.clone();
        if let Some(turn_id) = turn_id {
            let _ = self
                .peer
                .request(
                    "turn/interrupt",
                    json!({
                        "threadId": self.thread_id,
                        "turnId": turn_id,
                    }),
                )
                .await;
        }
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

    fn provider_session_id(&self) -> Option<String> {
        Some(self.thread_id.clone())
    }

    fn take_open_notice(&mut self) -> Option<(String, String)> {
        self.open_notice.take()
    }

    fn current_model(&self) -> Option<String> {
        self.model.clone()
    }

    fn available_models(&self) -> Vec<String> {
        if !self.available_models.is_empty() {
            return self.available_models.clone();
        }
        self.current_model().into_iter().collect()
    }
}

#[cfg(test)]
mod list_tests {
    use super::*;

    #[test]
    fn parse_model_list_shapes() {
        assert_eq!(
            parse_model_list(&json!({ "data": [{ "id": "a" }, { "id": "b" }] })),
            vec!["a".to_string(), "b".to_string()]
        );
        assert_eq!(
            parse_model_list(&json!({ "models": [{ "name": "x" }] })),
            vec!["x".to_string()]
        );
    }
}
