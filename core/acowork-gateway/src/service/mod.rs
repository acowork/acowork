//! Service layer — adapter-facing façades for Gateway capabilities (ADR-133).
//!
//! Adapters (`http` / `mqtt` / `cli` / …) MUST import business capabilities
//! through this module, not `middleware::domain` or the transitional crate-root
//! aliases. Each submodule re-exports the domain (or common) surface so call
//! sites stay behaviour-identical while the dependency arrow is
//! `adapter → service ← domain`.
//!
//! Trait-shaped seams (async_trait + DI slots on `AppState`) land capability
//! by capability; until then a façade re-export is the structural boundary.
//! See `docs/plan/zh/gateway-layering-debt.md` G-001 / G-002.

pub mod auth {
    pub use crate::middleware::domain::auth::*;
}
pub mod bootstrap {
    pub use crate::middleware::domain::bootstrap::*;
}
pub mod budget {
    pub use crate::middleware::domain::budget::*;
}
pub mod capability {
    pub use crate::middleware::domain::capability::*;
}
pub mod cron;
pub use cron::CronService;
pub mod intent {
    pub use crate::middleware::domain::intent::*;
}
pub mod lifecycle {
    pub use crate::middleware::domain::lifecycle::*;
}
pub mod probe {
    pub use crate::middleware::domain::probe::*;
}
pub mod storage_watch {
    pub use crate::middleware::domain::storage_watch::*;
}
pub mod vault;
pub use vault::VaultService;

pub mod mqtt_control {
    pub use crate::middleware::domain::mqtt_control::*;
}
pub mod hosted_app {
    pub use crate::middleware::domain::hosted_app::*;
}

// Common mechanisms the edge still needs (rate / caches / stores). Kept under
// `service` so adapters never name `middleware::common` for business wiring.
pub mod embedding_providers {
    pub use crate::middleware::common::embedding_providers::*;
}
pub mod interaction_store {
    pub use crate::middleware::common::interaction_store::*;
}
pub mod operation_store {
    pub use crate::middleware::common::operation_store::*;
}
pub mod rate {
    pub use crate::middleware::common::rate::*;
}
pub mod resource_cache {
    pub use crate::middleware::common::resource_cache::*;
}
pub mod security {
    pub use crate::middleware::common::security::*;
}
pub mod util {
    // util items are `pub(crate)`; keep the façade for adapter path stability.
    pub(crate) use crate::middleware::common::util::*;
}
