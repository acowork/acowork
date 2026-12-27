//! Live Pi RPC session (type-tagged JSONL).

use crate::driver::jsonl_rpc::JsonlRpcPeer;
use crate::driver::pi::map::map_pi_record;
use crate::driver::traits::{AcpStdioParts, VendorSession};
use crate::error::{ExtRuntimeError, Result};
use crate::event::VendorEvent;
use async_trait::async_trait;
use futures_util::stream::{self, BoxStream};
use futures_util::StreamExt;
use serde_json::{json, Map, Value};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use tokio::process::Child;

pub struct PiSession {
    peer: Arc<JsonlRpcPeer>,
    child: Child,
    #[allow(dead_code)]
    session_file: Option<String>,
    disposed: bool,
}

pub async fn open_pi_session(parts: AcpStdioParts) -> Result<Box<dyn VendorSession>> {
    let AcpStdioParts {
        child,
        stdin,
        stdout,
        cwd: _,
        profile_id: _,
        resume_session_id: _,
        host_session_id: _,
        mcp_servers: _,
    } = parts;

    let peer = Arc::new(JsonlRpcPeer::new(stdin, stdout));
    let state = peer.request("get_state", Map::new()).await?;
    let session_file = state
        .get("sessionFile")
        .and_then(|s| s.as_str())
        .map(str::to_string);

    Ok(Box::new(PiSession {
        peer,
        child,
        session_file,
        disposed: false,
    }))
}

#[async_trait]
impl VendorSession for PiSession {
    async fn start_turn(&mut self, input: &str) -> Result<BoxStream<'static, Result<VendorEvent>>> {
        if self.disposed {
            return Err(ExtRuntimeError::Session("session disposed".into()));
        }

        let mut params = Map::new();
        params.insert("message".into(), Value::String(input.into()));
        params.insert("images".into(), json!([]));

        let peer = self.peer.clone();
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<Result<VendorEvent>>();
        let ended = Arc::new(AtomicBool::new(false));

        let collect = tokio::spawn(async move {
            let peer_ev = peer.clone();
            let tx_ev = tx.clone();
            let ended_ev = ended.clone();
            // `prompt` ACK means accepted, not finished — wait for agent_settled.
            let drain = tokio::spawn(async move {
                while let Some(rec) = peer_ev.recv_event().await {
                    for ev in map_pi_record(&rec.type_name, &rec.raw) {
                        let is_end =
                            matches!(ev, VendorEvent::TurnEnd | VendorEvent::TurnError { .. });
                        if is_end && ended_ev.swap(true, Ordering::SeqCst) {
                            return;
                        }
                        if tx_ev.send(Ok(ev)).is_err() {
                            return;
                        }
                        if is_end {
                            return;
                        }
                    }
                }
                if !ended_ev.swap(true, Ordering::SeqCst) {
                    let _ = tx_ev.send(Ok(VendorEvent::TurnError {
                        message: "pi event stream closed before agent_settled".into(),
                    }));
                }
            });

            match peer.request_timeout("prompt", params, None).await {
                Ok(_) => {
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
        let _ = self.peer.request("abort", Map::new()).await;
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
