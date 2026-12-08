//! Service layer — the node's business interfaces (design:
//! `acowork-node四层架构重构方案` §2).
//!
//! One module per capability. Each declares the **trait** its callers
//! depend on, the DTOs that cross the boundary and the typed error the
//! operation can produce — and nothing else. No axum, no MQTT, no
//! filesystem: an adapter (HTTP / MQTT / CLI) translates a protocol
//! request into a call here, and a `middleware::domain` implementation
//! supplies the behaviour.
//!
//! This mirrors the Runtime's `usecases` layer (ADR-040): adapters depend
//! on the abstraction, so the same capability can be reached from the
//! node HTTP listener and from a control-plane command without a second
//! copy of the rules.

pub mod node_admin;
pub mod node_control;
pub mod node_identity;
pub mod package_content;
pub mod lsp;
pub mod shell;
pub mod storage;
pub mod agent_lifecycle;
pub mod fs_browse;

pub use fs_browse::{BrowseRequest, FsBrowseError, FsBrowseService};
pub use lsp::{LspError, LspService};
pub use package_content::{PackageContentService, PackageError};
pub use node_identity::{NodeIdentityService, RenameError, RenameOutcome};
pub use storage::{StorageError, StorageService};
