//! Protocol adapters — the node's outermost edge.
//!
//! An adapter translates a protocol request into a [`crate::service`]
//! call and the service's typed error back into a protocol response. It
//! holds no rules: what a category means, what may be deleted and what a
//! refusal costs all live behind the trait.
//!
//! `http` is the node listener (`:19900`); the MQTT control plane and the
//! CLI join it in S3 / S4.

pub mod http;
