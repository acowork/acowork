//! Data model layer — pure data and the invariants on it.
//!
//! Nothing in this module may import another crate-internal module:
//! no MQTT, no HTTP, no filesystem, no process spawning. Persistence
//! lives in `middleware/common/store`, business logic in
//! `middleware/domain` (S2) and the protocol adapters in `adapter`.

pub mod agent;
pub mod config;
pub mod error;
pub mod fs_browse;
pub mod identity;
pub mod install;
pub mod mqtt_error;
pub mod node_info;
pub mod package_assets;
pub mod lsp_relay;
pub mod lsp_registry;
pub mod snapshot;
pub mod storage;
pub mod unit;
