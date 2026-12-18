//! Protocol adapters — the node's outermost edge.
//!
//! An adapter translates a protocol request into a [`crate::service`]
//! call and the service's typed error back into a protocol response. It
//! holds no rules: what a category means, what may be deleted and what a
//! refusal costs all live behind the trait.
//!
//! `http` is the node listener (`:19900`), `mqtt` the control plane; the
//! CLI joins them in S4.

pub mod cli;
pub mod http;
pub mod node_tunnel;
pub mod os_service;
pub mod mqtt;
