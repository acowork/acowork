//! acowork-gateway — Gateway library
//!
//! Long-running system process: manages Agent lifecycle, Intent routing, key
//! distribution, budget coordination.
//!
//! ## Layering (ADR-133)
//!
//! `adapter` → `service` ← `middleware/domain` → `middleware/common` → `model`,
//! with `startup` as the composition root (former `gateway/`). Adapters reach
//! business capabilities only through [`service`]. Crate-root aliases below
//! keep external `acowork_gateway::http` / `::mqtt` / … imports stable.

pub mod adapter;
pub mod middleware;
pub mod model;
pub mod service;
pub mod startup;

// ── Transitional crate-root aliases (ADR-133 S1/S3; shrink in S4) ─────────
pub use adapter::app;
pub use adapter::cli;
pub use adapter::http;
pub use adapter::mqtt;
pub use adapter::node_tunnel;
pub use adapter::relay;

pub use middleware::domain::auth;
pub use middleware::domain::bootstrap;
pub use middleware::domain::budget;
pub use middleware::domain::capability;
pub use middleware::domain::cron;
pub use middleware::domain::intent;
pub use middleware::domain::lifecycle;
pub use middleware::domain::probe;
pub use middleware::domain::storage_watch;
pub use middleware::domain::vault;

pub use middleware::common::embedding_providers;
pub use middleware::common::interaction_store;
pub use middleware::common::operation_store;
pub use middleware::common::rate;
pub use middleware::common::resource_cache;
pub use middleware::common::security;
pub use middleware::common::util;

pub use model::config;
pub use model::error;

/// Former `gateway/` composition root — prefer `startup` in new code.
pub use startup as gateway;

/// Test-only helpers (loopback ports / clients) shared by the in-tree test
/// modules, so a port is never hand-picked twice. See the module docs.
#[cfg(test)]
pub(crate) mod test_support;

/// Type alias for the tracing reload handle used to dynamically change log levels.
pub type LogReloadHandle =
    tracing_subscriber::reload::Handle<tracing_subscriber::EnvFilter, tracing_subscriber::Registry>;
