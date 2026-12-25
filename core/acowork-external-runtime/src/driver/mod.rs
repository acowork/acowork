//! Transport drivers (EGP code surface).

pub mod account;
pub mod acp;
pub mod acp_stdio;
pub mod fake_acp;
pub mod jsonrpc_stdio;
pub mod registry;
pub mod resolve;
pub mod serve_fake_acp;
pub mod stub;
pub mod traits;

pub use account::{check_vendor_login, LoginState};
pub use fake_acp::FAKE_ACP_COMMAND;
pub use registry::DriverRegistry;
pub use traits::{
    AcpStdioParts, InstallState, ProcessHandle, SessionRequest, SharedDriver, TransportDriver,
    VendorSession,
};
