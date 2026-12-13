//! Session action enqueue — HTTP → dispatch channel (ADR-132 D-005).
//!
//! Lifecycle (create/open/close/…) stays on
//! [`SessionControlService`](crate::service::SessionControlService).
//! User-triggered actions (chat / stop / continue / …) only **queue** an
//! [`InboundMessage`](crate::middleware::domain::agent::inbound::InboundMessage)
//! onto the same channel MQTT used; [`InboundDispatchService`](crate::service::InboundDispatchService)
//! consumes that channel inside the gateway loop.
//!
//! Adapters keep authorization and `InboundMessage` construction; this
//! trait owns the hand-off only.

use async_trait::async_trait;

use crate::middleware::domain::agent::inbound::InboundMessage;

/// Queue a session-scoped inbound message for later `dispatch_inbound`.
#[async_trait]
pub trait SessionActionService: Send + Sync {
    /// Returns `false` when the dispatch channel is not ready yet
    /// (HTTP maps to 503). A later execution failure is reported on the
    /// MQTT event plane, not here.
    async fn enqueue(&self, label: &str, session_id: &str, msg: InboundMessage) -> bool;
}
