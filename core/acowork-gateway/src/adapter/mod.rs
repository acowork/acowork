//! Protocol edges (ADR-133): HTTP · MQTT · CLI · relay · hosted-app.
//!
//! Adapters translate wire protocols into `service` calls. Composition may
//! construct domain impls and inject `Arc<dyn Trait>`; handlers must not
//! embed business rules.

pub mod app;
pub mod cli;
pub mod http;
pub mod mqtt;
pub mod node_tunnel;
pub mod relay;
