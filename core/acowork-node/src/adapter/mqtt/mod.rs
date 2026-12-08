//! The MQTT control-plane edge (ADR-055 §6.2).
//!
//! Inbound: topic routing, envelope decode, QoS 1 duplicate discipline
//! and the reply publish. Outbound state publishes go through the
//! `mqtt_dispatcher` middleware.

pub mod incoming;
pub mod presence;
