//! acowork-external-runtime — third-party agent glue (design 40).
//!
//! Extension rule: new vendors with an existing transport = Profile config only;
//! new wire protocols = new Transport Driver (requires rebuild).

pub mod driver;
pub mod error;
pub mod event;
pub mod http;
pub mod mqtt;
pub mod platform;
pub mod profile;
pub mod projection;
pub mod session;
pub mod vendor_cli;

pub use driver::{
    check_vendor_login, DriverRegistry, InstallState, LoginState, SessionRequest, FAKE_ACP_COMMAND,
    FAKE_CLAUDE_COMMAND, FAKE_CODEX_COMMAND, FAKE_PI_COMMAND,
};
pub use error::{ExtRuntimeError, Result};
pub use event::{PlatformEvent, VendorEvent};
pub use profile::{
    load_engines_dir, load_profile_dir, merge_catalogs, EngineProfile, ModelDiscovery,
    ProfileCatalog, ShipStatus, TransportKind, PROFILE_SCHEMA_VERSION,
};
pub use session::{SessionLaneTable, SessionSupervisor, TurnOutcome, TurnRequest};

use std::path::PathBuf;

/// Built-in engines shipped next to this crate (`engines/`).
pub fn bundled_engines_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("engines")
}
