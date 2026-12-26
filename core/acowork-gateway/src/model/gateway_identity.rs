//! The Gateway's machine identity (design doc 24 §7.3, ADR-136).
//!
//! Machine-scoped device credential: a random UUID v4 gw-id plus an Ed25519
//! seed, minted unconditionally on first use and pinned by the relay
//! thereafter (TOFU). The gw-id names the Gateway itself — clients key their
//! per-Gateway state (the Node identity bucket) by it, so loopback / LAN /
//! relay addresses of one Gateway are one Gateway; the relay tunnel is just
//! one consumer of the credential.
//!
//! Persisted as a plain `0600` JSON file next to the Gateway config —
//! deliberately NOT in the password-locked vault: the tunnel must be up
//! before any remote user can authenticate (login/refresh requests
//! themselves travel through the tunnel), so the credential cannot
//! depend on a vault unlock that only a local user can perform. Same
//! trust model as the Node Agent's `identity.json` (ADR-075): a
//! machine-scoped secret whose compromise affects exactly one device's
//! tunnel, not any user account.

use std::path::Path;

use acowork_core::relay::proto::{generate_device_seed, is_valid_gw_id};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};

/// On-disk shape (versioned for forward migrations).
#[derive(Debug, Serialize, Deserialize)]
struct RelayIdentityFile {
    version: u32,
    gw_id: String,
    /// Ed25519 seed, URL-safe base64 (raw 32 bytes).
    seed: String,
}

/// Path of the machine-scoped device identity file.
pub fn identity_path() -> std::path::PathBuf {
    crate::model::config::GatewayConfig::project_config_dir().join("relay_identity.json")
}

static MACHINE_GW_ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// This Gateway's machine id.
///
/// It names the Gateway, not the path a client took to reach it: loopback,
/// LAN and relay addresses of one Gateway all resolve to the same value, so
/// clients key their per-Gateway state (the Node identity bucket) by it
/// instead of by `host:port`. Minted on first call and persisted in
/// `relay_identity.json` whether or not the relay tunnel is ever enabled —
/// the file is the device identity, the tunnel is just one consumer.
/// Empty string when the file cannot be read or created.
pub fn machine_gw_id() -> &'static str {
    MACHINE_GW_ID.get_or_init(|| match RelayIdentity::load_or_create(&identity_path()) {
        Ok(identity) => identity.gw_id,
        Err(e) => {
            tracing::warn!(error = %e, "cannot load or mint the Gateway machine id");
            String::new()
        }
    })
}

/// The loaded (or freshly minted) device identity.
pub struct RelayIdentity {
    pub gw_id: String,
    key: SigningKey,
}

static PROCESS_EPOCH: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// This Gateway process's epoch — the same value `BootstrapState.instance_id`
/// carries, fresh on every Gateway start (ADR-059 §5.1).
///
/// One value, two readers: the bootstrap orchestrator stamps it on its
/// snapshot, and [`stamp_envelope`] stamps it on every outgoing
/// `DataEnvelope` so a consumer can tell a Gateway *restart* (new epoch, same
/// `gw_id`) from a *different Gateway* (new `gw_id`).
pub fn process_epoch() -> &'static str {
    PROCESS_EPOCH.get_or_init(|| uuid::Uuid::new_v4().to_string())
}

/// Stamp this Gateway's identity onto an outgoing `DataEnvelope`.
///
/// Both fields the consumer keys its cache generations on: `gateway_id`
/// (stable, ADR-136) and `epoch` (per process). Applied at the two envelope
/// construction chokepoints — the MQTT publisher and the HTTP
/// `/api/global-resources` projection — so both delivery channels carry it.
pub fn stamp_envelope(envelope: &mut acowork_core::mqtt_proto::DataEnvelope) {
    envelope.gateway_id = machine_gw_id().to_string();
    envelope.epoch = process_epoch().to_string();
}

impl RelayIdentity {
    /// Load the identity from `path`, creating it on first use.
    ///
    /// Creation is idempotent under concurrent callers being unlikely
    /// (the enable API is serialized by the RelayClient's supervision
    /// lock); the atomic tmp+rename write means a torn state can never
    /// be observed — readers see either the old file or the new one.
    pub fn load_or_create(path: &Path) -> Result<Self, String> {
        if path.exists() {
            return Self::load(path);
        }
        Self::create(path)
    }

    fn load(path: &Path) -> Result<Self, String> {
        let text = std::fs::read_to_string(path)
            .map_err(|e| format!("reading relay identity '{}': {e}", path.display()))?;
        let file: RelayIdentityFile = serde_json::from_str(&text)
            .map_err(|e| format!("parsing relay identity '{}': {e}", path.display()))?;
        if file.version != 1 {
            return Err(format!(
                "unsupported relay identity version {} in {}",
                file.version,
                path.display()
            ));
        }
        if !is_valid_gw_id(&file.gw_id) {
            return Err(format!(
                "invalid gw_id in relay identity '{}'",
                path.display()
            ));
        }
        let seed: [u8; 32] = B64
            .decode(&file.seed)
            .map_err(|e| format!("invalid seed in relay identity '{}': {e}", path.display()))?
            .try_into()
            .map_err(|v: Vec<u8>| {
                format!("relay identity seed must be 32 bytes, got {}", v.len())
            })?;
        Ok(Self {
            gw_id: file.gw_id,
            key: SigningKey::from_bytes(&seed),
        })
    }

    fn create(path: &Path) -> Result<Self, String> {
        let seed = generate_device_seed();
        let gw_id = uuid::Uuid::new_v4().to_string();
        let file = RelayIdentityFile {
            version: 1,
            gw_id: gw_id.clone(),
            seed: B64.encode(seed),
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("creating relay identity dir: {e}"))?;
        }
        let tmp = path.with_extension("json.tmp");
        let text =
            serde_json::to_string_pretty(&file).map_err(|e| format!("encoding identity: {e}"))?;
        std::fs::write(&tmp, text).map_err(|e| format!("writing relay identity: {e}"))?;
        // Restrict BEFORE publishing: renaming first would leave a window
        // where the private key sits at the umask default (typically
        // world-readable) until a post-rename chmod lands.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, path).map_err(|e| format!("publishing relay identity: {e}"))?;
        tracing::info!(gw_id = %gw_id, path = %path.display(), "minted relay device identity");
        Ok(Self {
            gw_id,
            key: SigningKey::from_bytes(&seed),
        })
    }

    /// The device signing key (proofs for the relay challenge-response,
    /// §5.4). Never leaves the Gateway process.
    pub fn signing_key(&self) -> &SigningKey {
        &self.key
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn load_or_create_is_stable_across_reloads() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("relay_identity.json");

        let first = RelayIdentity::load_or_create(&path).unwrap();
        assert!(is_valid_gw_id(&first.gw_id));

        // Reload yields the SAME identity (same key, same gw_id).
        let second = RelayIdentity::load_or_create(&path).unwrap();
        assert_eq!(first.gw_id, second.gw_id);
        assert_eq!(
            first.signing_key().verifying_key(),
            second.signing_key().verifying_key()
        );

        // 0600 on Unix.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn corrupted_identity_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("relay_identity.json");
        std::fs::write(&path, "{\"version\": 2}").unwrap();
        assert!(RelayIdentity::load_or_create(&path).is_err());
    }
}
