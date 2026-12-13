//! Middleware layer — the seam between the business interfaces and the
//! data model (ADR-132).
//!
//! Two sub-layers, dependencies pointing inward only:
//!
//! - [`common`] — business-agnostic capabilities. Depends on `model` only.
//! - [`domain`] — one implementation module per service. Depends on
//!   `model` + `common` + the service trait it implements.
//!
//! Nothing here may depend on a protocol adapter (HTTP router, MQTT
//! command dispatcher, CLI).

pub mod common;
pub mod domain;
