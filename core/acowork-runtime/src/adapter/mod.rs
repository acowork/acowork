//! Protocol adapters — the Runtime's outermost edge (ADR-132).
//!
//! An adapter translates a protocol request into a [`crate::service`]
//! call and the service's typed error back into a protocol response. It
//! holds no business rules: session lifecycle, tool toggles and catalog
//! persistence live behind traits.
//!
//! `http` is the localhost reverse-proxy target, `mqtt` the Gateway
//! control/event plane, `cli` the process entry (composition + standalone).

pub mod cli;
pub mod http;
pub mod mqtt;
