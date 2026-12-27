//! HTTP adapters for the node listener (`:19900`, ADR-055 §6.4).
//!
//! Every router here is mounted behind the node-token middleware
//! ([`crate::middleware::common::auth`]) — mounting a router does not
//! authenticate it.

pub mod agent_health;
pub mod fs_browse;
pub mod gateway_link;
pub mod lsp;
pub mod node_identity;
pub mod package_content;
pub mod runtime_binding;
pub mod shell;
pub mod proxy;
pub mod state;
pub mod storage;
