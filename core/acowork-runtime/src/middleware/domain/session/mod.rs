//! Session capability module — the `session_*` service impls (ADR-133).
//!
//! One module per `crate::service` session trait: action (enqueue),
//! config, control (lifecycle), metadata. `session_config_meta` is the
//! crate-internal helper behind `session_config_impl` and is not part of
//! the cross-boundary surface.

pub mod session_action_impl;
pub mod session_config_impl;
pub(crate) mod session_config_meta;
pub mod session_control_impl;
pub mod session_metadata_impl;
