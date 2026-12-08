//! Middleware layer — the seam between the business interfaces and the
//! data model.
//!
//! Two sub-layers, dependencies pointing inward only:
//!
//! - [`common`] — business-agnostic capabilities (auth, MQTT client,
//!   request dedup, event dispatcher, port allocator, filesystem guards,
//!   persistence stores). Depends on `model` only.
//! - `domain` — one implementation module per service (landed in S2).
//!   Depends on `model` + `common` + the service trait it implements.
//!
//! Nothing here may depend on a protocol adapter (HTTP router, MQTT
//! command dispatcher, CLI).

pub mod common;
pub mod domain;
