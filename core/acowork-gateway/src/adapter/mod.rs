//! Protocol edges (ADR-133): HTTP · MQTT · CLI · handlers · relay.
//!
//! Adapters translate wire protocols into `service` calls. Composition may
//! construct domain impls and inject `Arc<dyn Trait>`; handlers must not
//! embed business rules (end state — see gateway-layering-debt G-001).

pub mod app;
pub mod cli;
pub mod handlers;
pub mod http;
pub mod mqtt;
pub mod relay;
