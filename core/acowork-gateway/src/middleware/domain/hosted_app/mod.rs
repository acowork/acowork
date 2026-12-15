//! Hosted-application domain (ADR-116 / ADR-133 G-006).
//!
//! Registry, supervisor and install jobs — no axum. HTTP edges stay in
//! `adapter/app`.

pub mod install;
pub mod install_jobs;
pub mod registry;
pub mod supervisor;
