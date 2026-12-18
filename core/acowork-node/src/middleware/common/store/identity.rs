//! Persistence of the node identity (`{home}/identity.json`).
//!
//! S1: the data model ([`crate::model::identity`]) no longer touches the
//! filesystem. The inherent `path` / `load` / `load_or_create` / `save`
//! methods are defined here — same crate, so every existing
//! `NodeIdentity::load(..)` / `identity.save(..)` call site keeps
//! resolving unchanged.
//!
//! The identity must be finalized BEFORE the first MQTT CONNECT: the
//! LastWill topic (`acowork/nodes/{node_id}/status`) is part of the
//! CONNECT packet. `load_or_create` is idempotent — re-running it with
//! the same home reuses the persisted identity.

use std::path::{Path, PathBuf};

use chrono::Utc;
use uuid::Uuid;

use crate::model::error::{NodeError, Result};
use crate::model::identity::{EnrollmentState, NodeIdentity};

impl NodeIdentity {
    /// Path of the identity file inside a node home directory.
    pub fn path(home: &Path) -> PathBuf {
        home.join("identity.json")
    }

    /// Load the persisted identity, if the home directory has one.
    pub fn load(home: &Path) -> Result<Option<Self>> {
        let path = Self::path(home);
        if !path.exists() {
            return Ok(None);
        }
        let content = std::fs::read_to_string(&path)
            .map_err(|e| NodeError::Identity(format!("Failed to read '{}': {}", path.display(), e)))?;
        let identity: Self = serde_json::from_str(&content).map_err(|e| {
            NodeError::Identity(format!(
                "Failed to parse identity file '{}': {} — a pre-ADR-075 identity.json                  (machine_uid / slug node_id) is not migrated; delete the file and re-run                  so the Node mints a new UUID node_id and re-enrolls",
                path.display(),
                e
            ))
        })?;
        Self::validate(&identity)?;
        Ok(Some(identity))
    }

    /// Load the persisted identity or create + persist a new one.
    ///
    /// Idempotent: when identity.json already exists it is reused
    /// as-is (only `gateway_addr` is refreshed), so re-running
    /// `acowork-node start` / `enroll` never mints a new node_id.
    /// `--name` only takes effect at creation time; changing the name
    /// later is the `rename` command (ADR-075 D4 — it never changes
    /// node_id). ADR-113: no spawn-marker argument — the identity is
    /// identical no matter which process launched this node.
    pub fn load_or_create(
        home: &Path,
        explicit_name: Option<&str>,
        gateway_addr: Option<&str>,
    ) -> Result<Self> {
        if let Some(mut existing) = Self::load(home)? {
            if let Some(addr) = gateway_addr {
                existing.gateway_addr = Some(addr.to_string());
            }
            existing.save(home)?;
            return Ok(existing);
        }

        let node_name = match explicit_name {
            Some(name) => {
                if !acowork_core::node::node_name_is_valid(name) {
                    return Err(NodeError::Identity(format!(
                        "Invalid node name '{name}': must be 2-32 chars of [a-z0-9-], \
                         no consecutive '--', no leading/trailing hyphen, \
                         and must not be the reserved word 'local'"
                    )));
                }
                name.to_string()
            }
            None => acowork_core::node::node_name_from_hostname(&acowork_core::node::system_hostname()),
        };

        let mut identity = Self {
            node_id: Uuid::new_v4().to_string(),
            node_name,
            node_token: None,
            gateway_addr: gateway_addr.map(str::to_string),
            enrollment: EnrollmentState::Created,
            created_at: Utc::now(),
            enrolled_at: None,
            device_seed: None,
        };
        // ADR-134: mint the tunnel device key with the identity so a later
        // `--gateway-tunnel` start never races a missing seed.
        identity.ensure_device_seed();
        identity.save(home)?;
        tracing::info!(
            node_id = %identity.node_id,
            node_name = %identity.node_name,
            "Created new node identity"
        );
        Ok(identity)
    }

    /// Persist the identity to `{home}/identity.json`.
    pub fn save(&self, home: &Path) -> Result<()> {
        std::fs::create_dir_all(home).map_err(|e| {
            NodeError::Identity(format!(
                "Failed to create node home '{}': {}",
                home.display(),
                e
            ))
        })?;
        let path = Self::path(home);
        let content = serde_json::to_string_pretty(self).map_err(|e| {
            NodeError::Identity(format!("Failed to serialize identity: {}", e))
        })?;
        std::fs::write(&path, content).map_err(|e| {
            NodeError::Identity(format!("Failed to write '{}': {}", path.display(), e))
        })
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_or_create_persists_and_is_idempotent() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();

        let first = NodeIdentity::load_or_create(
            home,
            Some("gpu-server"),
            Some("10.0.0.1:19875"),
        )
        .unwrap();
        assert_eq!(first.node_name, "gpu-server");
        assert_eq!(first.enrollment, EnrollmentState::Created);
        assert!(Uuid::parse_str(&first.node_id).is_ok(), "node_id must be a UUID");
        assert!(NodeIdentity::path(home).exists());

        // Re-run: same node_id (UUID), same node_name (idempotent).
        let second = NodeIdentity::load_or_create(home, Some("ignored-name"), None).unwrap();
        assert_eq!(second.node_id, first.node_id, "node_id must never change");
        assert_eq!(second.node_name, "gpu-server");

        // gateway_addr refresh still happens on re-run.
        let third = NodeIdentity::load_or_create(home, None, Some("10.0.0.2:19875")).unwrap();
        assert_eq!(third.gateway_addr.as_deref(), Some("10.0.0.2:19875"));
    }

    /// ADR-113: identity.json carries no "who spawned me" marker. A
    /// legacy file that still has one is tolerated (serde ignores unknown
    /// keys) and the field is never re-emitted.

    #[test]
    fn identity_does_not_persist_a_spawn_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let identity = NodeIdentity::load_or_create(home, None, None).unwrap();
        identity.save(home).unwrap();
        let raw = std::fs::read_to_string(NodeIdentity::path(home)).unwrap();
        assert!(!raw.contains("gateway_managed"), "identity.json: {raw}");

        let legacy = format!(
            "{},\n  \"gateway_managed\": true\n}}\n",
            raw.trim_end().trim_end_matches('}').trim_end()
        );
        std::fs::write(NodeIdentity::path(home), legacy).unwrap();
        let loaded = NodeIdentity::load(home)
            .unwrap()
            .expect("legacy identity must still load");
        assert_eq!(loaded.node_id, identity.node_id);
        // Loading a legacy file must not re-emit the retired field on the
        // next save — otherwise an upgrade silently reintroduces it.
        loaded.save(home).unwrap();
        let rewritten = std::fs::read_to_string(NodeIdentity::path(home)).unwrap();
        assert!(
            !rewritten.contains("gateway_managed"),
            "identity.json re-emitted a launcher field: {rewritten}"
        );
    }

    #[test]
    fn invalid_explicit_name_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let err =
            NodeIdentity::load_or_create(tmp.path(), Some("Bad_Name"), None).unwrap_err();
        assert!(err.to_string().contains("Invalid node name"));
        let err =
            NodeIdentity::load_or_create(tmp.path(), Some("local"), None).unwrap_err();
        assert!(
            err.to_string().contains("reserved"),
            "reserved word 'local' must be rejected: {err}"
        );
        assert!(!NodeIdentity::path(tmp.path()).exists());
    }

    #[test]
    fn default_name_derives_from_hostname_slug_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let identity = NodeIdentity::load_or_create(tmp.path(), None, None).unwrap();
        assert!(acowork_core::node::node_name_is_valid(&identity.node_name));
    }

    #[test]
    fn corrupted_identity_file_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(NodeIdentity::path(tmp.path()), "{ not json").unwrap();
        let err = NodeIdentity::load(tmp.path()).unwrap_err();
        assert!(err.to_string().contains("parse identity file"));
    }

    #[test]
    fn tampered_node_id_is_rejected_on_load() {
        let tmp = tempfile::tempdir().unwrap();
        let mut identity =
            NodeIdentity::load_or_create(tmp.path(), Some("gpu-server"), None).unwrap();
        identity.node_id = "INVALID-UUID".to_string();
        identity.save(tmp.path()).unwrap();
        let err = NodeIdentity::load(tmp.path()).unwrap_err();
        assert!(err.to_string().contains("not a valid UUID"));
    }

    #[test]
    fn tampered_node_name_is_rejected_on_load() {
        let tmp = tempfile::tempdir().unwrap();
        let mut identity =
            NodeIdentity::load_or_create(tmp.path(), Some("gpu-server"), None).unwrap();
        identity.node_name = "INVALID SLUG".to_string();
        identity.save(tmp.path()).unwrap();
        let err = NodeIdentity::load(tmp.path()).unwrap_err();
        assert!(err.to_string().contains("not a valid slug"));
    }

    #[test]
    fn round_trip_serialization() {
        let tmp = tempfile::tempdir().unwrap();
        let identity = NodeIdentity::load_or_create(
            tmp.path(),
            Some("gpu-server"),
            Some("a:1"),
        )
        .unwrap();
        let loaded = NodeIdentity::load(tmp.path()).unwrap().unwrap();
        assert_eq!(loaded.node_id, identity.node_id);
        assert_eq!(loaded.node_name, identity.node_name);
        assert_eq!(loaded.gateway_addr, Some("a:1".to_string()));
    }
}
