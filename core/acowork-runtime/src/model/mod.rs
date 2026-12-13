//! Data model layer — pure data and the invariants on it (ADR-132).
//!
//! Nothing in this module may import another crate-internal module:
//! no MQTT, no HTTP, no filesystem, no process spawning. Persistence
//! lives in `middleware/common`, business logic in `middleware/domain`,
//! and protocol adapters in `adapter`.
//!
//! `config` and `error` live here (debt D-019). CLI → config mapping stays
//! in [`crate::adapter::cli`].

pub mod config;
pub mod error;
