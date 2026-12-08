//! Node identity capability (ADR-075 D4) — rename this node.
//!
//! `node_name` is a display slug; `node_id` is a UUID routing key and
//! NEVER changes, so a rename touches no topic, no client id and no
//! installed inventory, and needs no daemon restart.
//!
//! The same capability is reached over HTTP (Gateway forwards an
//! ownership-checked `PATCH /api/nodes/{id}`) and from the offline CLI.

use async_trait::async_trait;
use thiserror::Error;

/// What a successful rename settled on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenameOutcome {
    pub node_name: String,
    /// False when the name was already current: nothing was persisted or
    /// published (ADR-075 D4 idempotence).
    pub changed: bool,
}

/// Why a rename was refused.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum RenameError {
    /// The slug fails `node_name_is_valid`. Maps to HTTP 400.
    #[error(
        "Invalid node name: must be 2-32 chars of [a-z0-9-], \
         no consecutive '--', no leading/trailing hyphen, \
         and must not be the reserved word 'local'"
    )]
    InvalidName,

    /// `identity.json` could not be written. The in-memory name is rolled
    /// back so the next heartbeat cannot resurrect a rejected name.
    /// Maps to HTTP 500.
    #[error("{0}")]
    PersistFailed(String),
}

#[async_trait]
pub trait NodeIdentityService: Send + Sync {
    /// Persist the new display name, then republish the retained node
    /// info so the Gateway converges immediately instead of on the next
    /// heartbeat. A failed republish is not a failed rename: the name is
    /// already durable.
    async fn rename(&self, new_name: &str) -> Result<RenameOutcome, RenameError>;
}
