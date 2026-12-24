//! Node identity data model (ADR-075 / ADR-055 §6.12).
//!
//! Pure data + invariants: the routing key, the display name, the
//! enrollment state and the transitions on them. Persistence
//! (`identity.json` read/write) lives in
//! [`crate::middleware::common::store::identity`], which adds the
//! inherent `path` / `load_for` / `load_all` / `load_or_create` / `save`
//! methods.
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

/// The bucket key a Gateway's node identity is filed under (ADR-136): the
/// Gateway's machine id when known, its canonical `host:port` otherwise.
/// Shared with the Gateway and the Desktop so all three agree on the key.
pub use acowork_core::addr::{GW_ID_KEY_PREFIX, normalize_gateway_id};

pub fn bucket_key(gateway_id: Option<&str>, gateway_addr: &str) -> String {
    acowork_core::addr::gateway_bucket_key(gateway_id, gateway_addr)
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
    /// ADR-136: machine id of the Gateway this identity belongs to. Present
    /// ⇒ the bucket is keyed by [`bucket_key`] under `gw:{id}`, and
    /// `gateway_addr` is only the last address that reached it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway_id: Option<String>,
    /// Enrollment lifecycle state.
    #[serde(default = "default_enrollment_state")]
    pub enrollment: EnrollmentState,
    /// When this identity file was created.
    pub created_at: DateTime<Utc>,
    /// When this identity was last enrolled with a Gateway.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enrolled_at: Option<DateTime<Utc>>,
    /// ADR-134: Ed25519 device-key seed for the reverse tunnel (URL-safe
    /// base64, raw 32 bytes). Generated on first use; private key never
    /// leaves this machine. Absent on pre-ADR-134 identity files until
    /// [`Self::ensure_device_seed`] runs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub device_seed: Option<String>,
}

fn default_enrollment_state() -> EnrollmentState {
    EnrollmentState::Created
}

impl NodeIdentity {
    /// Bucket key this identity is filed under, or `None` when it knows
    /// neither a Gateway id nor an address. Delegates the `gw:` convention to
    /// [`bucket_key`] so the key is spelled in exactly one place.
    pub fn bucket_key(&self) -> Option<String> {
        let addr = self.gateway_addr.as_deref().map(str::trim).unwrap_or("");
        if normalize_gateway_id(self.gateway_id.as_deref()).is_none() && addr.is_empty() {
            return None;
        }
        Some(bucket_key(self.gateway_id.as_deref(), addr))
    }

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

    /// Ensure a device-key seed exists (ADR-134). Returns whether a new
    /// seed was minted (caller should persist).
    pub fn ensure_device_seed(&mut self) -> bool {
        if self.device_seed.is_some() {
            return false;
        }
        let seed = acowork_core::node_tunnel::generate_device_seed();
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
        self.device_seed = Some(B64.encode(seed));
        true
    }

    /// Load the Ed25519 signing key from [`Self::device_seed`].
    pub fn device_signing_key(&self) -> Result<ed25519_dalek::SigningKey> {
        use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
        let Some(seed_b64) = self.device_seed.as_deref() else {
            return Err(NodeError::Identity(
                "device_seed missing — call ensure_device_seed first".into(),
            ));
        };
        let seed: [u8; 32] = B64
            .decode(seed_b64)
            .map_err(|e| NodeError::Identity(format!("invalid device_seed: {e}")))?
            .try_into()
            .map_err(|v: Vec<u8>| {
                NodeError::Identity(format!("device_seed must be 32 bytes, got {}", v.len()))
            })?;
        Ok(ed25519_dalek::SigningKey::from_bytes(&seed))
    }

    /// ADR-134: URL-safe-base64 Ed25519 verifying key for `NodeEnroll.device_pubkey`.
    /// Returns `None` when no device seed has been minted yet.
    pub fn device_pubkey_b64(&self) -> Option<String> {
        let sk = self.device_signing_key().ok()?;
        Some(acowork_core::node_tunnel::encode_pubkey(&sk.verifying_key()))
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
            NodeIdentity::load_or_create(tmp.path(), Some("gpu-server"), "10.0.0.1:19875", None).unwrap();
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
