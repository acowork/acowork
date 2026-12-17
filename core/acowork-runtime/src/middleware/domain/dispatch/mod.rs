//! Dispatch capability module — runtime-side message routing (ADR-133).
//!
//! `inbound_dispatch` is the inbound message dispatch table moved out of
//! `startup::gateway_loop` so that loop only polls; `runtime_signal`,
//! `instance_change` and `platform` are the small routing facts it depends
//! on. Nothing here owns storage.

pub mod inbound_dispatch;
pub mod instance_change;
pub mod platform;
pub mod runtime_signal;
