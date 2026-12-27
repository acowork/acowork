//! Transport drivers (EGP code surface).

pub mod account;
pub mod acp;
pub mod acp_stdio;
pub mod claude;
pub mod codex;
pub mod fake_acp;
pub mod jsonl_rpc;
pub mod jsonrpc_stdio;
pub mod pi;
pub mod registry;
pub mod resolve;
pub mod serve_fake_acp;
pub mod serve_fake_claude;
pub mod serve_fake_codex;
pub mod serve_fake_pi;
pub mod stub;
pub mod traits;

pub use account::{check_vendor_login, LoginState};
pub use claude::FAKE_CLAUDE_COMMAND;
pub use codex::FAKE_CODEX_COMMAND;
pub use fake_acp::FAKE_ACP_COMMAND;
pub use pi::FAKE_PI_COMMAND;
pub use registry::DriverRegistry;
pub use traits::{
    AcpStdioParts, InstallState, ProcessHandle, SessionRequest, SharedDriver, TransportDriver,
    VendorSession,
};
