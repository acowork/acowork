//! Relay-side view of the Gateway's machine identity.
//!
//! The identity itself lives in [`crate::model::gateway_identity`] (ADR-133):
//! it names the Gateway, not the tunnel. This module only keeps the relay
//! adapter's import path stable.

pub use crate::model::gateway_identity::{RelayIdentity, identity_path, machine_gw_id};
