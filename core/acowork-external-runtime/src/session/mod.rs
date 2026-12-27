//! Session supervision over EGP drivers.

pub mod lane;
pub mod mcp_bridge;
pub mod permission_gate;
pub mod supervisor;

pub use lane::{clear_provider_handle, SessionLaneTable};
pub use mcp_bridge::{load_mcp_servers, load_mcp_servers_for_profile};
pub use permission_gate::{permission_gate, PermissionGate};
pub use supervisor::{SessionSupervisor, TurnOutcome, TurnRequest};
