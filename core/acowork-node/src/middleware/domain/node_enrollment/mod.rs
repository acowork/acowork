//! Node enrollment and shutdown business (ADR-055 §6.12/§6.13).
//!
//! What the node publishes to enroll, how it applies the Gateway's
//! enrollment result, and which retained signals it clears on the way
//! out. The temporary MQTT session that carries these messages is
//! assembled by the composition root (`crate::control`), not here.

pub mod enroll;
pub mod shutdown;
