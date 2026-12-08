//! Persistence of the node runtime snapshot (`{home}/state.json`).
//!
//! S1: the data model ([`crate::model::snapshot`]) no longer touches the
//! filesystem; this store owns the read/write and the best-effort
//! failure policy (a stale snapshot costs the CLI a stale view, never a
//! refused boot).

use std::path::Path;

use crate::model::snapshot::NodeRuntimeSnapshot;

/// Write the snapshot. Failures are logged, never propagated.
pub fn save(snapshot: &NodeRuntimeSnapshot, home: &Path) {
    let path = home.join("state.json");
    match serde_json::to_string_pretty(snapshot) {
        Ok(content) => {
            if let Err(e) = std::fs::write(&path, content) {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "Failed to persist node runtime snapshot"
                );
            }
        }
        Err(e) => tracing::warn!(error = %e, "Failed to serialize node runtime snapshot"),
    }
}

/// Read the snapshot a previous daemon run wrote, if any.
pub fn load(home: &Path) -> Option<NodeRuntimeSnapshot> {
    let path = home.join("state.json");
    let content = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&content).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_through_disk() {
        let tmp = tempfile::tempdir().unwrap();
        let snap = NodeRuntimeSnapshot {
            connected: true,
            boot_epoch: 7,
            ..NodeRuntimeSnapshot::default()
        };
        save(&snap, tmp.path());
        let loaded = load(tmp.path()).unwrap();
        assert!(loaded.connected);
        assert_eq!(loaded.boot_epoch, 7);
    }

    #[test]
    fn a_missing_file_is_none() {
        let tmp = tempfile::tempdir().unwrap();
        assert!(load(tmp.path()).is_none());
    }
}
