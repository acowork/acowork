//! MQTT control-plane domain (ADR-133 / G-004).
//!
//! Enrollment, node/agent registries, ACL config, and node control commands
//! live here — not next to the broker/client adapter edge.

pub mod acl;
pub mod agent_registry;
pub mod enrollment;
pub mod node_control;
pub mod node_registry;
pub mod node_transport;
