//! MCP lifecycle helpers for the Agent process (ADR-090).
//!
//! These modules sit next to [`crate::middleware::domain::tools::mcp_manager`]:
//! the manager owns the connected-server table, while the modules here own
//! the *transitions* around it — first-enable ensure, status projection,
//! change notification and retry. All of them are service-impl surfaces
//! called through `crate::service`, never from an adapter directly.

pub mod mcp_ensure;
pub mod mcp_notify;
pub mod mcp_retry;
pub mod mcp_status;
