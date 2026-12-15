//! Hosted-application HTTP edge (ADR-116).
//!
//! Registry / supervisor / install live in `middleware/domain/hosted_app` and
//! are reached through [`crate::service::hosted_app`]; this module keeps the
//! axum routes, reverse proxy, platform API and webview tickets.

pub mod api;
pub mod mcp_proxy;
pub mod platform;
pub mod proxy;
pub mod ticket;

#[cfg(test)]
mod framework_tests;

// Domain surfaces, re-exported so `crate::app::registry` etc. stay stable.
pub use crate::service::hosted_app::{install, install_jobs, registry, supervisor};
