//! Domain middleware — one implementation module per service.
//!
//! This is the sub-layer that actually realises a capability: it reads and
//! writes the data model, calls [`super::common`] for the reusable parts
//! (persistence, loopback clients, gates) and implements the trait the
//! service layer declares. It never sees a protocol type.

pub mod agent_lifecycle;
pub mod fs_browse;
pub mod install_exec;
pub mod lsp;
pub mod lsp_converge;
pub mod lsp_registry;
pub mod memory_migration;
pub mod node_admin;
pub mod node_control;
pub mod node_enrollment;
pub mod node_identity;
pub mod package;
pub mod package_content;
pub mod runtime_directory;
pub mod self_update;
pub mod shell;
pub mod sidecar;
pub mod storage;
