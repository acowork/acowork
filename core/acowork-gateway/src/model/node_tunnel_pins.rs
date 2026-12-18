//! TOFU pin table for node-tunnel device pubkeys (ADR-134 §5.2).
//!
//! The pin is the Gateway's memory of "which Ed25519 key belongs to this
//! `node_id`". It is written **first** at enroll (the enroll payload carries
//! `device_pubkey`), and the tunnel handshake only ever *checks* it; a node
//! that has never enrolled pins on its first Hello (TOFU), which is the
//! outbound-only first-connect path.
//!
//! Persisted as `{data_dir}/node_tunnel_pins.json`. Everything here is data +
//! invariants + the one durability rule that matters: the in-memory table is
//! only updated after the file write succeeded.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use parking_lot::Mutex;
use serde::{Deserialize, Serialize};

/// Reason string shared with the control protocol for "wrong key".
pub use acowork_core::node_tunnel::proto::REASON_PUBKEY_MISMATCH;

#[derive(Debug, Serialize, Deserialize, Default)]
struct PinFile {
    version: u32,
    /// node_id → URL-safe-base64 Ed25519 pubkey
    pins: HashMap<String, String>,
}

/// Shared TOFU pin store.
#[derive(Clone)]
pub struct NodeTunnelPinStore {
    path: PathBuf,
    inner: Arc<Mutex<HashMap<String, String>>>,
}

impl NodeTunnelPinStore {
    /// Load from `path`, or start empty if the file is missing.
    pub fn load_or_empty(path: impl Into<PathBuf>) -> Result<Self, String> {
        let path = path.into();
        let pins = if path.exists() {
            let text = std::fs::read_to_string(&path)
                .map_err(|e| format!("reading node-tunnel pins '{}': {e}", path.display()))?;
            let file: PinFile = serde_json::from_str(&text)
                .map_err(|e| format!("parsing node-tunnel pins '{}': {e}", path.display()))?;
            if file.version != 1 {
                return Err(format!(
                    "unsupported node-tunnel pin file version {} in {}",
                    file.version,
                    path.display()
                ));
            }
            file.pins
        } else {
            HashMap::new()
        };
        Ok(Self {
            path,
            inner: Arc::new(Mutex::new(pins)),
        })
    }

    /// Look up a pinned pubkey, if any.
    pub fn get(&self, node_id: &str) -> Option<String> {
        self.inner.lock().get(node_id).cloned()
    }

    /// TOFU: if unpinned, store `pubkey`; if pinned, require equality.
    ///
    /// Returns `Ok(true)` when a new pin was written, `Ok(false)` when the
    /// existing pin matched, `Err` on mismatch or IO failure.
    ///
    /// The check, the file write and the in-memory publish all happen under
    /// one lock: two concurrent first-hellos cannot both believe they pinned,
    /// and a pin that failed to persist is not enforced in memory.
    pub fn tofu_pin(&self, node_id: &str, pubkey: &str) -> Result<bool, String> {
        let mut map = self.inner.lock();
        match map.get(node_id) {
            Some(existing) if existing == pubkey => Ok(false),
            Some(_) => Err(REASON_PUBKEY_MISMATCH.into()),
            None => {
                let mut next = map.clone();
                next.insert(node_id.to_string(), pubkey.to_string());
                self.persist_map(&next)?;
                *map = next;
                Ok(true)
            }
        }
    }

    /// Forget a pin (ops / re-enroll).
    pub fn clear(&self, node_id: &str) -> Result<(), String> {
        let mut map = self.inner.lock();
        if map.contains_key(node_id) {
            let mut next = map.clone();
            next.remove(node_id);
            self.persist_map(&next)?;
            *map = next;
        }
        Ok(())
    }

    fn persist_map(&self, pins: &HashMap<String, String>) -> Result<(), String> {
        let file = PinFile {
            version: 1,
            pins: pins.clone(),
        };
        let text = serde_json::to_string_pretty(&file).map_err(|e| e.to_string())?;
        atomic_write(&self.path, text.as_bytes())
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("mkdir for node-tunnel pins: {e}"))?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, bytes)
        .map_err(|e| format!("writing node-tunnel pins tmp: {e}"))?;
    std::fs::rename(&tmp, path)
        .map_err(|e| format!("renaming node-tunnel pins: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tofu_then_mismatch() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pins.json");
        let store = NodeTunnelPinStore::load_or_empty(&path).unwrap();
        assert!(store.tofu_pin("n1", "pk-a").unwrap());
        assert!(!store.tofu_pin("n1", "pk-a").unwrap());
        assert!(store.tofu_pin("n1", "pk-b").is_err());
        // Survives reload.
        let store2 = NodeTunnelPinStore::load_or_empty(&path).unwrap();
        assert_eq!(store2.get("n1").as_deref(), Some("pk-a"));
    }

    #[test]
    fn clear_forgets_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pins.json");
        let store = NodeTunnelPinStore::load_or_empty(&path).unwrap();
        store.tofu_pin("n1", "pk-a").unwrap();
        store.clear("n1").unwrap();
        assert!(store.get("n1").is_none());
        let reloaded = NodeTunnelPinStore::load_or_empty(&path).unwrap();
        assert!(reloaded.get("n1").is_none());
        // A cleared pin may be re-pinned with a different key.
        assert!(store.tofu_pin("n1", "pk-b").unwrap());
    }
}
