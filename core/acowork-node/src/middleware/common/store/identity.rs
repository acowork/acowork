//! Persistence of the node identity (`{home}/identity.json`).
//!
//! S1: the data model ([`crate::model::identity`]) no longer touches the
//! filesystem. The inherent `path` / `load_for` / `load_all` /
//! `load_or_create` / `save` methods are defined here.
//!
//! # Gateway-keyed buckets (v2)
//!
//! A machine dials more than one Gateway over its life (local, LAN, relay),
//! and each Gateway issues its own `node_id` / `node_token` / device seed.
//! A single flat identity used to let the last-enrolled Gateway overwrite
//! the others — after which switching back left the Node presenting a
//! token the current Gateway had never issued. The file is therefore a
//! container keyed by the normalized Gateway address:
//!
//! ```json
//! { "version": 2, "identities": { "127.0.0.1:19875": { ... } } }
//! ```
//!
//! The key is [`acowork_core::addr::canonical_gateway_key`] — loopback
//! spellings (`localhost`, `::1`, `127.x.x.x`) collapse to `127.0.0.1`.
//! A legacy flat identity file is still read: it lands in the bucket named
//! by its own `gateway_addr`, or — when that field is absent — is adopted
//! by the first Gateway that asks for an identity. The next save rewrites
//! the file as v2.
//!
//! The identity must be finalized BEFORE the first MQTT CONNECT: the
//! LastWill topic (`acowork/nodes/{node_id}/status`) is part of the
//! CONNECT packet. `load_or_create` is idempotent per Gateway — re-running
//! it with the same home and Gateway reuses the persisted bucket.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use chrono::Utc;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::model::error::{NodeError, Result};
use crate::model::identity::{EnrollmentState, NodeIdentity};

const IDENTITY_FILE_VERSION: u32 = 2;

/// Per-process counter keeping concurrent temp-file writes distinct.
static TMP_WRITE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// On-disk v2 container: identities keyed by canonical Gateway address.
#[derive(Debug, Serialize, Deserialize)]
struct IdentityFile {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    identities: BTreeMap<String, NodeIdentity>,
}

/// In-memory view of `identity.json` — v2 buckets plus an unkeyed legacy
/// identity waiting to be adopted.
#[derive(Debug, Default)]
struct Store {
    identities: BTreeMap<String, NodeIdentity>,
    unkeyed: Option<NodeIdentity>,
}

fn canonical_key(raw: &str) -> String {
    // ADR-136: `gw:{id}` keys are opaque — canonicalizing them as an address
    // would append a default port to an id that is not a host.
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.starts_with(crate::model::identity::GW_ID_KEY_PREFIX) {
        return trimmed;
    }
    acowork_core::addr::canonical_gateway_key(raw, acowork_core::defaults::GATEWAY_MQTT_PORT)
}

fn parse_error(path: &Path, e: impl std::fmt::Display) -> NodeError {
    NodeError::Identity(format!(
        "Failed to parse identity file '{}': {} — a pre-ADR-075 identity.json \
         (machine_uid / slug node_id) is not migrated; delete the file and re-run \
         so the Node mints a new UUID node_id and re-enrolls",
        path.display(),
        e
    ))
}

impl Store {
    /// Read `{home}/identity.json` into buckets. `Ok(None)` when absent.
    ///
    /// Accepts both the v2 container and a legacy flat `NodeIdentity`
    /// (told apart by shape: only a flat file has a top-level `node_id`).
    fn read(home: &Path) -> Result<Option<Self>> {
        let path = NodeIdentity::path(home);
        if !path.exists() {
            return Ok(None);
        }
        let content = std::fs::read_to_string(&path)
            .map_err(|e| NodeError::Identity(format!("Failed to read '{}': {}", path.display(), e)))?;
        let parsed: serde_json::Value =
            serde_json::from_str(&content).map_err(|e| parse_error(&path, e))?;
        let mut store = Store::default();

        let is_container = parsed.get("identities").is_some_and(|v| v.is_object())
            && parsed.get("node_id").is_none();
        if is_container {
            let file: IdentityFile =
                serde_json::from_value(parsed).map_err(|e| parse_error(&path, e))?;
            for (raw_key, mut identity) in file.identities {
                identity.validate()?;
                let key = canonical_key(&raw_key);
                if let Some(id) = key.strip_prefix(crate::model::identity::GW_ID_KEY_PREFIX) {
                    // A `gw:{id}` bucket is named by the Gateway id; its
                    // `gateway_addr` is only the last address that reached it.
                    identity.gateway_id = Some(id.to_string());
                } else {
                    // Legacy address-keyed bucket: the key IS the address.
                    identity.gateway_addr = Some(key.clone());
                }
                store.identities.insert(key, identity);
            }
            return Ok(Some(store));
        }

        let mut identity: NodeIdentity =
            serde_json::from_value(parsed).map_err(|e| parse_error(&path, e))?;
        identity.validate()?;
        match identity
            .gateway_addr
            .as_deref()
            .map(str::trim)
            .filter(|addr| !addr.is_empty())
        {
            Some(addr) => {
                let key = canonical_key(addr);
                identity.gateway_addr = Some(key.clone());
                store.identities.insert(key, identity);
            }
            None => store.unkeyed = Some(identity),
        }
        Ok(Some(store))
    }

    /// Persist all buckets as a v2 container.
    fn write(&self, home: &Path) -> Result<()> {
        std::fs::create_dir_all(home).map_err(|e| {
            NodeError::Identity(format!(
                "Failed to create node home '{}': {}",
                home.display(),
                e
            ))
        })?;
        let path = NodeIdentity::path(home);
        let file = IdentityFile {
            version: IDENTITY_FILE_VERSION,
            identities: self.identities.clone(),
        };
        let content = serde_json::to_string_pretty(&file)
            .map_err(|e| NodeError::Identity(format!("Failed to serialize identity: {}", e)))?;
        // Write a sibling temp file and rename over the target: readers
        // (Desktop probe, CLI, the next daemon) must never observe a
        // truncated identity.json, and a crash mid-write must not lose the
        // other Gateway buckets.
        let tmp = path.with_file_name(format!(
            "identity.json.tmp.{}.{}",
            std::process::id(),
            TMP_WRITE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        if let Err(e) = std::fs::write(&tmp, &content) {
            let _ = std::fs::remove_file(&tmp);
            return Err(NodeError::Identity(format!(
                "Failed to write '{}': {}",
                tmp.display(),
                e
            )));
        }
        std::fs::rename(&tmp, &path).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            NodeError::Identity(format!("Failed to write '{}': {}", path.display(), e))
        })
    }
}

impl NodeIdentity {
    /// Path of the identity file inside a node home directory.
    pub fn path(home: &Path) -> PathBuf {
        home.join("identity.json")
    }

    /// Load the identity bucket for `key` — a Gateway machine-id key
    /// (`gw:{id}`, ADR-136) or a legacy Gateway address (canonicalized, so any
    /// spelling of the same address finds one bucket). A legacy flat identity
    /// without its own `gateway_addr` is adopted by the first caller.
    pub fn load_for(home: &Path, key: &str) -> Result<Option<Self>> {
        let Some(store) = Store::read(home)? else {
            return Ok(None);
        };
        let key = canonical_key(key);
        if key.is_empty() {
            return Ok(None);
        }
        let stamp = |mut identity: NodeIdentity| {
            match key.strip_prefix(crate::model::identity::GW_ID_KEY_PREFIX) {
                Some(id) => identity.gateway_id = Some(id.to_string()),
                None => identity.gateway_addr = Some(key.clone()),
            }
            identity
        };
        if let Some(identity) = store.identities.get(&key) {
            return Ok(Some(stamp(identity.clone())));
        }
        // ADR-136: a caller that has no Gateway id (a manual `acowork-node
        // start --gateway`, a supervisor unit, `node status`) only knows the
        // address. A `gw:{id}` bucket still records the last address it
        // dialled, so an exact single match IS that Gateway — reuse it
        // instead of minting a second node. More than one match is ambiguous
        // and is not guessed at.
        if !key.starts_with(crate::model::identity::GW_ID_KEY_PREFIX) {
            let mut matches = store
                .identities
                .values()
                .filter(|i| i.gateway_addr.as_deref().map(canonical_key) == Some(key.clone()));
            if let Some(found) = matches.next()
                && matches.next().is_none()
            {
                return Ok(Some(stamp(found.clone())));
            }
        }
        Ok(store.unkeyed.map(stamp))
    }

    /// The identity to report when the caller only knows a hint: the bucket
    /// named by `key` when it exists, else the only persisted bucket.
    pub fn load_for_or_only(home: &Path, key: Option<&str>) -> Result<Option<Self>> {
        if let Some(key) = key
            && let Some(found) = Self::load_for(home, key)?
        {
            return Ok(Some(found));
        }
        let all = Self::load_all(home)?;
        Ok(if all.len() == 1 {
            all.into_values().next()
        } else {
            None
        })
    }

    /// Return every persisted bucket keyed by its bucket key.
    pub fn load_all(home: &Path) -> Result<BTreeMap<String, Self>> {
        Ok(Store::read(home)?
            .map(|store| store.identities)
            .unwrap_or_default())
    }

    /// Load this Gateway's identity or create + persist a new one.
    ///
    /// Idempotent per Gateway: an existing bucket is reused as-is, so
    /// re-running `acowork-node start` / `enroll` against the same Gateway
    /// never mints a new node_id, and a different Gateway gets its own
    /// bucket without touching the others. `--name` only takes effect at
    /// creation time; changing the name later is the `rename` command
    /// (ADR-075 D4 — it never changes node_id). ADR-113: no spawn-marker
    /// argument — the identity is identical no matter which process
    /// launched this node.
    pub fn load_or_create(
        home: &Path,
        explicit_name: Option<&str>,
        gateway_addr: &str,
        gateway_id: Option<&str>,
    ) -> Result<Self> {
        let addr_key = canonical_key(gateway_addr);
        if addr_key.is_empty() {
            return Err(NodeError::Identity(
                "Gateway address must not be empty".to_string(),
            ));
        }
        let key = crate::model::identity::bucket_key(gateway_id, gateway_addr);
        let gateway_id = crate::model::identity::normalize_gateway_id(gateway_id);
        if let Some(mut existing) = Self::load_for(home, &key)? {
            existing.gateway_addr = Some(addr_key);
            // An id-less caller found the bucket through its address: keep the
            // id it carries, never demote it back to an address bucket.
            if gateway_id.is_some() {
                existing.gateway_id = gateway_id;
            }
            existing.save(home)?;
            return Ok(existing);
        }

        // ADR-136 migration: a pre-id build filed this machine's identity
        // under the Gateway's address (one bucket per address, so the same
        // Gateway reached by relay and then by LAN looked like two machines).
        // The bucket this machine actually dialled is the same Gateway — keep
        // its node_id and enrollment and re-file it under the id.
        // ponytail: only the bucket of the address dialled NOW is claimed; the
        // Gateway's other legacy address buckets stay as offline node rows
        // until someone deletes them. Upgrade path: intersect `load_all` with
        // the Gateway's node list and merge the bucket that carries the bots.
        if let Some(id) = gateway_id.clone()
            && let Some(mut adopted) = Self::load_for(home, &addr_key)?
            // Only an address-keyed bucket may be re-filed. A bucket that
            // already carries another Gateway's id is that Gateway's — a
            // replaced Gateway at the same address is a different machine.
            && adopted.gateway_id.is_none()
        {
            adopted.gateway_id = Some(id.clone());
            adopted.gateway_addr = Some(addr_key.clone());
            let new_key = adopted.bucket_key().expect("gateway_id just set");
            let mut store = Store::read(home)?.unwrap_or_default();
            store.identities.remove(&addr_key);
            store.unkeyed = None;
            store.identities.insert(new_key, adopted.clone());
            store.write(home)?;
            tracing::info!(
                node_id = %adopted.node_id,
                gw_id = %id,
                "Adopted the address-keyed node identity under the Gateway id"
            );
            return Ok(adopted);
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
            gateway_addr: Some(addr_key),
            gateway_id,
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
            gateway_addr = ?identity.gateway_addr,
            gateway_id = ?identity.gateway_id,
            "Created new node identity"
        );
        Ok(identity)
    }

    /// Persist this identity into its Gateway bucket in
    /// `{home}/identity.json`, leaving other Gateways' buckets intact.
    pub fn save(&self, home: &Path) -> Result<()> {
        let key = self.bucket_key().ok_or_else(|| {
            NodeError::Identity(
                "Cannot save identity without a Gateway id or address — identity buckets are keyed by Gateway"
                    .to_string(),
            )
        })?;
        let mut store = Store::read(home)?.unwrap_or_default();
        let mut identity = self.clone();
        match key.strip_prefix(crate::model::identity::GW_ID_KEY_PREFIX) {
            Some(id) => identity.gateway_id = Some(id.to_string()),
            None => identity.gateway_addr = Some(key.clone()),
        }
        store.unkeyed = None;
        store.identities.insert(key, identity);
        store.write(home)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GW_A: &str = "10.0.0.1:19875";
    const GW_B: &str = "10.0.0.2:19875";

    fn write_legacy(home: &Path, value: serde_json::Value) {
        std::fs::write(
            NodeIdentity::path(home),
            serde_json::to_string_pretty(&value).unwrap(),
        )
        .unwrap();
    }

    fn legacy_identity(
        node_id: &str,
        gateway_addr: Option<&str>,
        token: Option<&str>,
    ) -> serde_json::Value {
        serde_json::json!({
            "node_id": node_id,
            "node_name": "gpu-server",
            "node_token": token,
            "gateway_addr": gateway_addr,
            "enrollment": "enrolled",
            "created_at": "2026-01-01T00:00:00Z",
        })
    }

    #[test]
    fn load_or_create_persists_and_is_idempotent_per_gateway() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();

        let first = NodeIdentity::load_or_create(home, Some("gpu-server"), GW_A, None).unwrap();
        assert_eq!(first.node_name, "gpu-server");
        assert_eq!(first.enrollment, EnrollmentState::Created);
        assert!(Uuid::parse_str(&first.node_id).is_ok(), "node_id must be a UUID");
        assert_eq!(first.gateway_addr.as_deref(), Some(GW_A));
        assert!(NodeIdentity::path(home).exists());

        // Re-run for the same gateway: same node_id, same node_name.
        let second = NodeIdentity::load_or_create(home, Some("ignored-name"), GW_A, None).unwrap();
        assert_eq!(second.node_id, first.node_id, "node_id must never change");
        assert_eq!(second.node_name, "gpu-server");

        // A different gateway gets its own bucket instead of overwriting.
        let other = NodeIdentity::load_or_create(home, Some("other-bucket"), GW_B, None).unwrap();
        assert_ne!(other.node_id, first.node_id);
        assert_eq!(other.node_name, "other-bucket");
        assert_eq!(other.gateway_addr.as_deref(), Some(GW_B));
        assert_ne!(other.device_seed, first.device_seed);

        // The first gateway's bucket survived the second gateway's save.
        let again = NodeIdentity::load_for(home, GW_A).unwrap().unwrap();
        assert_eq!(again.node_id, first.node_id);
        assert_eq!(again.node_name, "gpu-server");
        assert_eq!(again.gateway_addr.as_deref(), Some(GW_A));
    }

    #[test]
    fn address_bucket_is_rekeyed_to_the_gateway_id() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        const GW_ID: &str = "293471cd-37e3-41bd-b8c9-73305eb8dde3";

        // Pre-ADR-136: the machine's identity lives under the address it
        // dialled.
        let mut legacy = NodeIdentity::load_or_create(home, Some("box"), GW_A, None).unwrap();
        legacy.mark_enrolled(GW_A);
        legacy.set_node_token(Some("tok".to_string()));
        legacy.save(home).unwrap();

        // Same machine, same Gateway, now identified by its id: the bucket is
        // re-filed, NOT a second node.
        let adopted = NodeIdentity::load_or_create(home, Some("ignored"), GW_A, Some(GW_ID)).unwrap();
        assert_eq!(adopted.node_id, legacy.node_id);
        assert_eq!(adopted.node_token.as_deref(), Some("tok"));
        assert_eq!(adopted.gateway_id.as_deref(), Some(GW_ID));

        // Any other address of the same Gateway lands in that same bucket, and
        // no fresh node_id is minted.
        let relay = NodeIdentity::load_or_create(
            home,
            None,
            "293471cd-37e3-41bd-b8c9-73305eb8dde3.relay.acowork.cn:19875",
            Some(GW_ID),
        )
        .unwrap();
        assert_eq!(relay.node_id, legacy.node_id);

        let all = NodeIdentity::load_all(home).unwrap();
        assert_eq!(all.keys().collect::<Vec<_>>(), vec![&format!("gw:{GW_ID}")]);
    }

    #[test]
    fn address_only_caller_reuses_the_gateway_id_bucket() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        const GW_ID: &str = "293471cd-37e3-41bd-b8c9-73305eb8dde3";
        let first = NodeIdentity::load_or_create(home, Some("box"), GW_A, Some(GW_ID)).unwrap();
        // A launcher that does not know the id (manual `acowork-node start
        // --gateway`, or a supervisor unit) must still find that bucket.
        let again = NodeIdentity::load_or_create(home, None, GW_A, None).unwrap();
        assert_eq!(again.node_id, first.node_id);
        assert_eq!(NodeIdentity::load_all(home).unwrap().len(), 1);
    }

    #[test]
    fn buckets_are_isolated_per_gateway() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();

        let mut a = NodeIdentity::load_or_create(home, Some("node-a"), GW_A, None).unwrap();
        a.mark_enrolled(GW_A);
        a.set_node_token(Some("token-a".to_string()));
        a.save(home).unwrap();

        let mut b = NodeIdentity::load_or_create(home, Some("node-b"), GW_B, None).unwrap();
        b.mark_enrolled(GW_B);
        b.set_node_token(Some("token-b".to_string()));
        b.save(home).unwrap();

        let a2 = NodeIdentity::load_for(home, GW_A).unwrap().unwrap();
        let b2 = NodeIdentity::load_for(home, GW_B).unwrap().unwrap();
        assert_eq!(a2.node_token.as_deref(), Some("token-a"));
        assert_eq!(b2.node_token.as_deref(), Some("token-b"));
        assert_eq!(a2.enrollment, EnrollmentState::Enrolled);
        assert_eq!(b2.enrollment, EnrollmentState::Enrolled);
        assert_ne!(a2.node_id, b2.node_id);
        assert_ne!(a2.device_seed, b2.device_seed);

        let all = NodeIdentity::load_all(home).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[GW_A].node_id, a.node_id);
        assert_eq!(all[GW_B].node_id, b.node_id);

        // The container is v2 and keyed by canonical gateway address.
        let raw = std::fs::read_to_string(NodeIdentity::path(home)).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed["version"], 2);
        assert_eq!(parsed["identities"][GW_A]["node_token"], "token-a");
    }

    #[test]
    fn loopback_aliases_share_one_bucket() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let created =
            NodeIdentity::load_or_create(home, Some("local-box"), "localhost:19875", None).unwrap();
        assert_eq!(created.gateway_addr.as_deref(), Some("127.0.0.1:19875"));
        for spelling in ["127.0.0.1:19875", "[::1]:19875", "LOCALHOST:19875"] {
            let loaded = NodeIdentity::load_for(home, spelling).unwrap().unwrap();
            assert_eq!(loaded.node_id, created.node_id, "spelling {spelling}");
        }
        assert!(NodeIdentity::load_for(home, "127.0.0.1:29875").unwrap().is_none());
    }

    #[test]
    fn legacy_flat_identity_migrates_to_its_gateway_bucket() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        write_legacy(
            home,
            legacy_identity(
                "0f0e0d0c-0b0a-4009-8007-060504030201",
                Some("localhost:19875"),
                Some("legacy-token"),
            ),
        );

        // A loopback spelling of the stored gateway finds the legacy bucket.
        let loaded = NodeIdentity::load_for(home, "127.0.0.1:19875").unwrap().unwrap();
        assert_eq!(loaded.node_token.as_deref(), Some("legacy-token"));
        assert_eq!(loaded.gateway_addr.as_deref(), Some("127.0.0.1:19875"));
        assert!(NodeIdentity::load_for(home, GW_B).unwrap().is_none());

        // Saving another gateway rewrites the file as v2 and keeps the bucket.
        let other = NodeIdentity::load_or_create(home, Some("other-bucket"), GW_B, None).unwrap();
        let raw = std::fs::read_to_string(NodeIdentity::path(home)).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(parsed["version"], 2);
        assert_eq!(
            parsed["identities"]["127.0.0.1:19875"]["node_token"],
            "legacy-token"
        );
        assert!(parsed["identities"][GW_B].is_object());
        assert_ne!(other.node_id, "0f0e0d0c-0b0a-4009-8007-060504030201");
    }

    #[test]
    fn legacy_flat_identity_without_gateway_is_adopted_by_first_gateway() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        write_legacy(
            home,
            legacy_identity(
                "0f0e0d0c-0b0a-4009-8007-060504030201",
                None,
                Some("legacy-token"),
            ),
        );

        let adopted = NodeIdentity::load_for(home, GW_A).unwrap().unwrap();
        assert_eq!(adopted.gateway_addr.as_deref(), Some(GW_A));
        assert_eq!(adopted.node_token.as_deref(), Some("legacy-token"));
        adopted.save(home).unwrap();

        // Once persisted the identity belongs to GW_A only.
        assert!(NodeIdentity::load_for(home, GW_B).unwrap().is_none());
        assert_eq!(
            NodeIdentity::load_for(home, GW_A).unwrap().unwrap().node_id,
            "0f0e0d0c-0b0a-4009-8007-060504030201"
        );
    }

    #[test]
    fn save_without_gateway_addr_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let mut identity = NodeIdentity {
            node_id: Uuid::new_v4().to_string(),
            node_name: "gpu-server".to_string(),
            node_token: None,
            gateway_addr: None,
            gateway_id: None,
            enrollment: EnrollmentState::Created,
            created_at: Utc::now(),
            enrolled_at: None,
            device_seed: None,
        };
        let err = identity.save(tmp.path()).unwrap_err();
        assert!(err.to_string().contains("Gateway id or address"));
        identity.gateway_addr = Some("  ".to_string());
        assert!(identity.save(tmp.path()).is_err());
        // A Gateway id alone is enough to file the bucket.
        identity.gateway_id = Some("293471cd-37e3-41bd-b8c9-73305eb8dde3".to_string());
        identity.save(tmp.path()).unwrap();
        assert!(NodeIdentity::load_all(tmp.path()).unwrap().contains_key(
            "gw:293471cd-37e3-41bd-b8c9-73305eb8dde3"
        ));
    }

    /// ADR-113: identity.json carries no "who spawned me" marker. A
    /// legacy file that still has one is tolerated (serde ignores unknown
    /// keys) and the field is never re-emitted.

    #[test]
    fn identity_does_not_persist_a_spawn_marker() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let identity = NodeIdentity::load_or_create(home, None, "127.0.0.1:19875", None).unwrap();
        identity.save(home).unwrap();
        let raw = std::fs::read_to_string(NodeIdentity::path(home)).unwrap();
        assert!(!raw.contains("gateway_managed"), "identity.json: {raw}");

        let legacy = serde_json::json!({
            "node_id": identity.node_id,
            "node_name": identity.node_name,
            "gateway_addr": "127.0.0.1:19875",
            "enrollment": "created",
            "created_at": identity.created_at,
            "gateway_managed": true,
        });
        write_legacy(home, legacy);
        let loaded = NodeIdentity::load_for(home, "127.0.0.1:19875")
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
        let err = NodeIdentity::load_or_create(tmp.path(), Some("Bad_Name"), GW_A, None).unwrap_err();
        assert!(err.to_string().contains("Invalid node name"));
        let err = NodeIdentity::load_or_create(tmp.path(), Some("local"), GW_A, None).unwrap_err();
        assert!(
            err.to_string().contains("reserved"),
            "reserved word 'local' must be rejected: {err}"
        );
        assert!(!NodeIdentity::path(tmp.path()).exists());
    }

    #[test]
    fn default_name_derives_from_hostname_slug_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let identity = NodeIdentity::load_or_create(tmp.path(), None, GW_A, None).unwrap();
        assert!(acowork_core::node::node_name_is_valid(&identity.node_name));
    }

    #[test]
    fn corrupted_identity_file_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(NodeIdentity::path(tmp.path()), "{ not json").unwrap();
        let err = NodeIdentity::load_for(tmp.path(), GW_A).unwrap_err();
        assert!(err.to_string().contains("parse identity file"));
    }

    #[test]
    fn tampered_node_id_is_rejected_on_load() {
        let tmp = tempfile::tempdir().unwrap();
        let mut identity =
            NodeIdentity::load_or_create(tmp.path(), Some("gpu-server"), GW_A, None).unwrap();
        identity.node_id = "INVALID-UUID".to_string();
        identity.save(tmp.path()).unwrap();
        let err = NodeIdentity::load_for(tmp.path(), GW_A).unwrap_err();
        assert!(err.to_string().contains("not a valid UUID"));
    }

    #[test]
    fn tampered_node_name_is_rejected_on_load() {
        let tmp = tempfile::tempdir().unwrap();
        let mut identity =
            NodeIdentity::load_or_create(tmp.path(), Some("gpu-server"), GW_A, None).unwrap();
        identity.node_name = "INVALID SLUG".to_string();
        identity.save(tmp.path()).unwrap();
        let err = NodeIdentity::load_for(tmp.path(), GW_A).unwrap_err();
        assert!(err.to_string().contains("not a valid slug"));
    }

    #[test]
    fn round_trip_serialization() {
        let tmp = tempfile::tempdir().unwrap();
        let identity =
            NodeIdentity::load_or_create(tmp.path(), Some("gpu-server"), "a:1", None).unwrap();
        let loaded = NodeIdentity::load_for(tmp.path(), "a:1").unwrap().unwrap();
        assert_eq!(loaded.node_id, identity.node_id);
        assert_eq!(loaded.node_name, identity.node_name);
        assert_eq!(loaded.gateway_addr, Some("a:1".to_string()));
    }
}
