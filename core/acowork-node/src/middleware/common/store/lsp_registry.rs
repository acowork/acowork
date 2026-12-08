//! Persistence for `{node_home}/lsp_servers.json` (ADR-091 §5.4).
//!
//! The Node is the single writer of this file; the LSP relay only reads
//! it. Every write is `tmp + fsync + chmod 0600 + rename`, so a reader
//! never sees a half-written server list.

use std::path::Path;

use indexmap::IndexMap;

use acowork_core::lsp::{LSP_REGISTRY_VERSION, LspRegistryFile, LspRuntimeEntry};

use crate::model::lsp_registry::RegistryError;

pub fn read_runtime_file(home: &Path) -> Result<LspRegistryFile, String> {
    let path = home.join("lsp_servers.json");
    if !path.exists() {
        return Ok(LspRegistryFile::default());
    }
    let content = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&content).map_err(|e| format!("{}: {e}", path.display()))
}

/// `tmp + fsync + chmod 0600 + rename` (ADR-091 §5.4).
///
/// On Windows the 0600 arm is a no-op — the current-user ACL is already the
/// effective boundary for a file under `%USERPROFILE%`, and the install log
/// this file holds is truncated to the tail (see `truncate_output`), so the
/// residual risk is a token that survived in the last 4 KB. Warn instead of
/// pretending.
pub fn write_registry_file(
    path: &Path,
    servers: &IndexMap<String, LspRuntimeEntry>,
) -> Result<(), RegistryError> {
    let file = LspRegistryFile {
        version: LSP_REGISTRY_VERSION,
        servers: servers.clone(),
    };
    let json = serde_json::to_string_pretty(&file).map_err(|e| RegistryError::Io(e.to_string()))?;

    let parent = path
        .parent()
        .ok_or_else(|| RegistryError::Io(format!("{} has no parent dir", path.display())))?;
    std::fs::create_dir_all(parent).map_err(|e| RegistryError::Io(e.to_string()))?;

    // Single writer per file name: a fixed `*.tmp` is enough because every
    // write holds the registry write lock.
    let tmp = path.with_extension("json.tmp");
    let write_result = (|| -> Result<(), RegistryError> {
        let mut f = std::fs::File::create(&tmp).map_err(|e| RegistryError::Io(e.to_string()))?;
        std::io::Write::write_all(&mut f, json.as_bytes()).map_err(|e| RegistryError::Io(e.to_string()))?;
        f.sync_all().map_err(|e| RegistryError::Io(e.to_string()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600))
                .map_err(|e| RegistryError::Io(e.to_string()))?;
        }
        #[cfg(windows)]
        {
            tracing::debug!(
                path = %tmp.display(),
                "Windows has no 0600 equivalent here — relying on the per-user ACL"
            );
        }
        std::fs::rename(&tmp, path).map_err(|e| RegistryError::Io(e.to_string()))?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    write_result
}

