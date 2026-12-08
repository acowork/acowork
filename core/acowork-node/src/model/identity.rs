//! Node identity data model (ADR-075 / ADR-055 §6.12).
//!
//! Pure data + invariants: the routing key, the display name, the
//! enrollment state and the transitions on them. Persistence
//! (`identity.json` read/write) lives in
//! [`crate::middleware::common::store::identity`], which adds the
//! inherent `path` / `load` / `load_or_create` / `save` methods.
//!
//! ADR-113: identity carries NO "who started me" marker. Old
//! identity.json files may still contain such a field — serde ignores
//! unknown keys.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::error::{NodeError, Result};

/// Enrollment lifecycle of the node identity (ADR-055 §6.12).
///
/// Phase 2a: enrollment is token-free — `Enrolled` simply means the
/// identity has been persisted and the daemon has published its
/// identity to the Gateway. Phase 5a upgrades the state machine with
/// enrollment-token validation and Gateway-issued node tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnrollmentState {
    /// identity.json exists but the node has never connected to a
    /// Gateway.
    Created,
    /// The node has published its identity (info retained topic) to
    /// the Gateway at least once.
    Enrolled,
}

/// Persisted node identity (`{home}/identity.json`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NodeIdentity {
    /// Stable routing key (UUID v4, ADR-075 D1). Used in every topic
    /// and client_id. Never changes for the life of the identity file.
    pub node_id: String,
    /// Display name (slug, ADR-075 D2). Renameable via
    /// `acowork-node rename`; never a routing key.
    pub node_name: String,
    /// Gateway-issued long-term node token (Phase 5a; `None` until
    /// the Gateway signs one).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_token: Option<String>,
    /// Last known Gateway address (`host:port` of the MQTT broker).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway_addr: Option<String>,
    /// Enrollment lifecycle state.
    #[serde(default = "default_enrollment_state")]
    pub enrollment: EnrollmentState,
    /// When this identity file was created.
    pub created_at: DateTime<Utc>,
    /// When this identity was last enrolled with a Gateway.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enrolled_at: Option<DateTime<Utc>>,
}

fn default_enrollment_state() -> EnrollmentState {
    EnrollmentState::Created
}

impl NodeIdentity {
    /// Mark the identity as enrolled with a Gateway (idempotent).
    pub fn mark_enrolled(&mut self, gateway_addr: &str) {
        if self.enrollment != EnrollmentState::Enrolled
            || self.enrolled_at.is_none()
            || self.gateway_addr.as_deref() != Some(gateway_addr)
        {
            self.enrollment = EnrollmentState::Enrolled;
            self.enrolled_at = Some(Utc::now());
            self.gateway_addr = Some(gateway_addr.to_string());
        }
    }

    /// Store a Gateway-issued node token (Phase 5a).
    #[allow(dead_code)]
    pub fn set_node_token(&mut self, token: Option<String>) {
        self.node_token = token;
    }

    pub(crate) fn validate(&self) -> Result<()> {
        if Uuid::parse_str(&self.node_id).is_err() {
            return Err(NodeError::Identity(format!(
                "Persisted node_id '{}' is not a valid UUID — refusing to use it",
                self.node_id
            )));
        }
        if !acowork_core::node::node_name_is_valid(&self.node_name) {
            return Err(NodeError::Identity(format!(
                "Persisted node_name '{}' is not a valid slug — refusing to use it",
                self.node_name
            )));
        }
        Ok(())
    }
}


/// Validate a rename target (ADR-075 D2/D4): a valid `node_name` slug
/// (which already rejects the reserved word `"local"` and consecutive
/// `--`), different from the current name. `node_id` is never touched.
pub fn validate_rename_target(old_name: &str, new_name: &str) -> Result<()> {
    if !acowork_core::node::node_name_is_valid(new_name) {
        return Err(NodeError::Identity(format!(
            "Invalid node name '{new_name}': must be 2-32 chars of [a-z0-9-], \
             no consecutive '--', no leading/trailing hyphen, and must not \
             be the reserved word 'local'"
        )));
    }
    if new_name == old_name {
        return Err(NodeError::Identity(format!(
            "Node is already named '{old_name}'"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mark_enrolled_is_idempotent_but_stamps_first_time() {
        let tmp = tempfile::tempdir().unwrap();
        let mut identity =
            NodeIdentity::load_or_create(tmp.path(), Some("gpu-server"), None).unwrap();
        assert!(identity.enrolled_at.is_none());

        identity.mark_enrolled("10.0.0.1:19875");
        assert_eq!(identity.enrollment, EnrollmentState::Enrolled);
        let first = identity.enrolled_at.unwrap();

        identity.mark_enrolled("10.0.0.1:19875");
        assert_eq!(identity.enrolled_at, Some(first), "timestamp must be stable");
    }

    #[test]
    fn rename_target_valid_slugs_are_accepted() {
        assert!(validate_rename_target("gpu-server", "gpu-2").is_ok());
        assert!(validate_rename_target("gpu-server", "gpu-server-2").is_ok());
    }

    #[test]
    fn rename_target_invalid_slug_is_rejected() {
        assert!(validate_rename_target("gpu-server", "Bad_Name").is_err());
        assert!(validate_rename_target("gpu-server", "-lead").is_err());
        assert!(validate_rename_target("gpu-server", "a").is_err());
        // "local" is the Gateway-direct agent placeholder — reserved
        // (ADR-075 D2).
        assert!(validate_rename_target("gpu-server", "local").is_err());
        // Consecutive hyphens are not a valid slug.
        assert!(validate_rename_target("gpu-server", "a--b").is_err());
    }

    #[test]
    fn rename_target_same_name_is_rejected() {
        let err = validate_rename_target("gpu-server", "gpu-server").unwrap_err();
        assert!(err.to_string().contains("already named"));
    }
}
