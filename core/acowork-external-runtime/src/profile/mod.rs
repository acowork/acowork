//! Engine Profile loading (design 40 §3.3–3.5).

pub mod loader;
pub mod manifest;
pub mod projection_cfg;

pub use loader::{load_engines_dir, load_profile_dir, merge_catalogs, EngineProfile, ProfileCatalog};
pub use manifest::{
    AccountMode, Capabilities, EnforcementMode, EngineManifest, ModelDiscovery, ShipStatus,
    TransportKind, PROFILE_SCHEMA_VERSION,
};
pub use projection_cfg::{ProjectionConfig, PROJECTION_SCHEMA_VERSION};
