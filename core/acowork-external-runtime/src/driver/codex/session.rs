//! Live Codex app-server session (NDJSON RPC without `jsonrpc` field).

use crate::driver::codex::map::{map_codex_notification, read_thread_id, read_turn_id};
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
    last_turn_id: Arc<Mutex<Option<String>>>,
    permission: Value,
    disposed: bool,
}

fn server_request_policy(permission: &Value) -> ServerRequestPolicy {
    // Only auto-accept when Host asked for full_access (`approvalPolicy: never`).
    // `on-request` must not fail-open — reject until Host mediation exists.
    match permission
        .get("approvalPolicy")
        .and_then(|v| v.as_str())
        .unwrap_or("")
    {
        "never" => ServerRequestPolicy::CodexAutoApprove,
        _ => ServerRequestPolicy::CodexRejectApprovals,
    }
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
    } = parts;

    let peer = Arc::new(JsonRpcPeer::with_options(
        stdin,
        stdout,
        NdjsonRpcOptions::codex(),
        server_request_policy(&permission),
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

    let mut start_params = json!({
        "cwd": cwd,
        "threadSource": "user",
    });
    if let (Some(obj), Some(perm)) = (start_params.as_object_mut(), permission.as_object()) {
        for (k, v) in perm {
            obj.insert(k.clone(), v.clone());
        }
    }

    let opened = peer.request("thread/start", start_params).await?;
    let thread_id = read_thread_id(&opened).ok_or_else(|| {
        ExtRuntimeError::Session(format!(
            "codex thread/start missing thread id: {opened}"
        ))
    })?;

    Ok(Box::new(CodexSession {
        peer,
        child,
        thread_id,
        last_turn_id: Arc::new(Mutex::new(None)),
        permission,
        disposed: false,
    }))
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
        if let (Some(obj), Some(perm)) = (params.as_object_mut(), self.permission.as_object()) {
            for (k, v) in perm {
                obj.insert(k.clone(), v.clone());
            }
        }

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
}
