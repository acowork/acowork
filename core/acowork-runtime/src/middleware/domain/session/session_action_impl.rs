//! [`SessionActionService`] over the Runtime's shared dispatch sender.
//!
//! Same bytes as the former `adapter::http::server::dispatch_session_action`
//! body — moved here so HTTP handlers depend on the trait, not on
//! locking `HttpState.dispatch_tx` themselves (ADR-133 D-005).

use std::sync::Arc;

use async_trait::async_trait;

use crate::middleware::domain::agent::inbound::InboundMessage;
use crate::middleware::domain::agent::level_config::SharedDispatchSender;
use crate::service::SessionActionService;

/// Production impl: clones the late-bound sender Arc the gateway loop fills.
pub struct RuntimeSessionActionService {
    agent_id: String,
    dispatch_tx: SharedDispatchSender,
}

impl RuntimeSessionActionService {
    pub fn new(agent_id: String, dispatch_tx: SharedDispatchSender) -> Self {
        Self {
            agent_id,
            dispatch_tx,
        }
    }
}

#[async_trait]
impl SessionActionService for RuntimeSessionActionService {
    async fn enqueue(&self, label: &str, session_id: &str, msg: InboundMessage) -> bool {
        let tx_opt = self.dispatch_tx.lock().await.clone();
        let Some(tx) = tx_opt else {
            tracing::warn!(
                agent_id = %self.agent_id,
                session_id,
                label,
                "session action dispatch skipped: dispatch channel not ready"
            );
            return false;
        };
        match tx.send((session_id.to_string(), msg)) {
            Ok(()) => {
                tracing::info!(
                    agent_id = %self.agent_id,
                    session_id,
                    label,
                    "session action dispatched via HTTP"
                );
                true
            }
            Err(_) => {
                tracing::warn!(
                    agent_id = %self.agent_id,
                    session_id,
                    label,
                    "session action dispatch failed: dispatch channel closed"
                );
                false
            }
        }
    }
}

/// Convenience constructor for composition roots that already hold an Arc.
pub fn arc_session_action(
    agent_id: String,
    dispatch_tx: SharedDispatchSender,
) -> Arc<dyn SessionActionService> {
    Arc::new(RuntimeSessionActionService::new(agent_id, dispatch_tx))
}
