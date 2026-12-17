//! Applying a published core bundle: the standalone Gateway / Node upgrade.
//!
//! The Desktop installs its own shell through the Tauri updater, which also
//! replaces the nine sidecars next to it. A machine that runs `acowork-gateway`
//! or `acowork-node` **without** the Desktop has no installer, so the release
//! publishes `acowork-core-<platform>.tar.gz` for exactly that case
//! (`dev/common/release_assets.mjs core`). This module turns that tarball into
//! an upgrade:
//!
//! 1. `verify_bundle` — the Ed25519 (minisign) signature against the key that
//!    signs every release, the same one `tauri.conf.json` pins for the shell.
//!    The signature is the *only* trust anchor: a mirror URL, an env override
//!    or a proxy can only ever replay bytes we published.
//! 2. `unpack` — extract next to the running binaries (same volume, so the
//!    swap is a rename) and replace them. On Windows a running `.exe` cannot
//!    be overwritten but *can* be renamed, so the old file moves aside to
//!    `<name>.old` and the new one takes its place.
//!
//! The running processes keep executing the old image until they restart;
//! nothing here kills or restarts anything. That is the caller's (or the
//! operator's) decision — a Gateway that exits on its own on a machine with no
//! supervisor is an outage, not an upgrade.

use std::path::{Path, PathBuf};

/// The release-owner minisign public key, verbatim from
/// `apps/acowork-desktop/src-tauri/tauri.conf.json` (`plugins.updater.pubkey`)
/// — that copy is base64-wrapped, exactly as `tauri_plugin_updater` stores it,
/// and `tests/update_bundle.rs` fails if the two ever disagree.
pub const UPDATE_PUBKEY: &str =
    "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDU4RDZBNDFBNTA1NjI1REQKUldUZEpWWlFHcVRXV0k4c05nY01qaUhtR3p4NWhnbU5pSGZvb21uMzVEeDhEbUJmS3BVT1ZCZGcK";

/// Where the release assets live. Overridable per call so a mirror — or a
/// local fixture server — can stand in; the signature check is unchanged.
pub const RELEASE_BASE: &str = "https://github.com/acowork/ACowork/releases/download";

/// Upper bound on a bundle download. The published tarball is ~80 MB; the cap
/// exists so a hostile or broken endpoint cannot fill the disk.
pub const MAX_BUNDLE_BYTES: u64 = 256 * 1024 * 1024;

/// The platform key `release_assets.mjs` names the bundle with
/// (`windows-x86_64`, `darwin-aarch64`, `linux-x86_64`). `None` on a platform
/// the release matrix does not build for — the caller must refuse rather than
/// guess a URL that would 404.
pub fn platform_key() -> Option<String> {
    let os = match std::env::consts::OS {
        "windows" => "windows",
        "macos" => "darwin",
        "linux" => "linux",
        _ => return None,
    };
    let arch = match std::env::consts::ARCH {
        "x86_64" => "x86_64",
        "aarch64" => "aarch64",
        _ => return None,
    };
    Some(format!("{os}-{arch}"))
}

/// `acowork-core-<platform>.tar.gz` — the asset name in the release.
pub fn bundle_asset(platform: &str) -> String {
    format!("acowork-core-{platform}.tar.gz")
}

/// Download URL for a version tag (`0.2.0` or `v0.2.0`) and an asset name.
pub fn asset_url(base: &str, version: &str, asset: &str) -> String {
    let tag = format!("v{}", version.trim().trim_start_matches(['v', 'V']));
    format!("{}/{tag}/{asset}", base.trim_end_matches('/'))
}

/// Verify `bytes` against a minisign signature produced by
/// `tauri signer sign` (a `.sig` file's content, verbatim).
///
/// Both the pubkey and the signature travel wrapped in one extra base64 layer —
/// that is what `tauri signer` writes and what `tauri_plugin_updater` unwraps
/// on its side, so the same key covers the shell and the core bundle.
pub fn verify_bundle(pubkey: &str, bytes: &[u8], signature: &str) -> Result<(), String> {
    use minisign_verify::{PublicKey, Signature};

    let key = PublicKey::decode(&unwrap_base64(pubkey, "pubkey")?)
        .map_err(|e| format!("update pubkey: {e}"))?;
    let sig = Signature::decode(&unwrap_base64(signature, "signature")?)
        .map_err(|e| format!("update signature: {e}"))?;
    // `allow_legacy` matches the shell updater: it only ever widens support to
    // signatures minisign itself still accepts.
    key.verify(bytes, &sig, true)
        .map_err(|e| format!("update signature rejected: {e}"))
}

fn unwrap_base64(wrapped: &str, what: &str) -> Result<String, String> {
    use base64::{engine::general_purpose::STANDARD, Engine};

    let raw = STANDARD
        .decode(wrapped.trim())
        .map_err(|e| format!("update {what} is not base64: {e}"))?;
    String::from_utf8(raw).map_err(|e| format!("update {what}: {e}"))
}

/// Unpack a `tar.gz` bundle over `install_dir`, returning the replaced names.
///
/// The staging directory lives *inside* `install_dir` so every move is a rename
/// on one volume — a cross-device copy would leave an install dir with a new
/// binary and an old one at the same time if it failed in the middle.
pub fn unpack(bundle: &[u8], install_dir: &Path) -> Result<Vec<String>, String> {
    // A binary inside a macOS `.app` belongs to the Desktop bundle: replacing
    // its files one by one breaks the signature the whole bundle is sealed
    // with, and the shell updater is the only thing that can re-seal it.
    if install_dir
        .to_string_lossy()
        .replace('\\', "/")
        .contains(".app/Contents")
    {
        return Err(
            "this executable lives inside an app bundle — update through the desktop app"
                .to_string(),
        );
    }
    let staging = install_dir.join(".acowork-update");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("update staging: {e}"))?;

    let result = (|| -> Result<Vec<String>, String> {
        let decoder = flate2::read::GzDecoder::new(bundle);
        tar::Archive::new(decoder)
            .unpack(&staging)
            .map_err(|e| format!("update bundle: {e}"))?;

        let mut replaced = Vec::new();
        for entry in std::fs::read_dir(&staging).map_err(|e| format!("update staging: {e}"))? {
            let entry = entry.map_err(|e| format!("update staging: {e}"))?;
            let name = entry.file_name();
            if !entry.path().is_file() {
                continue;
            }
            let target = install_dir.join(&name);
            // A previous upgrade's leftovers: the old image of a binary that
            // was running when it got swapped. Windows keeps it locked until
            // that process exits, so a failed remove is expected and ignored.
            let old = install_dir.join(format!("{}.old", name.to_string_lossy()));
            let _ = std::fs::remove_file(&old);
            if target.exists() {
                std::fs::rename(&target, &old).map_err(|e| format!("update swap {name:?}: {e}"))?;
            }
            std::fs::rename(entry.path(), &target).map_err(|e| format!("update swap {name:?}: {e}"))?;
            replaced.push(name.to_string_lossy().into_owned());
        }
        if replaced.is_empty() {
            return Err("update bundle contained no files".to_string());
        }
        Ok(replaced)
    })();

    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// Verify, then unpack over `install_dir` — the whole apply step.
pub fn apply(
    pubkey: &str,
    bundle: &[u8],
    signature: &str,
    install_dir: &Path,
) -> Result<Vec<String>, String> {
    verify_bundle(pubkey, bundle, signature)?;
    unpack(bundle, install_dir)
}

/// Directory holding the running executable — the install dir a bundle unpacks
/// over. `None` when the OS cannot name it, which is a reason to refuse an
/// upgrade rather than to guess a directory.
pub fn install_dir() -> Option<PathBuf> {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_version_tag_is_normalised_once() {
        let url = asset_url(RELEASE_BASE, "0.2.0", "acowork-core-linux-x86_64.tar.gz");
        assert!(url.ends_with("/releases/download/v0.2.0/acowork-core-linux-x86_64.tar.gz"));
        assert_eq!(asset_url("http://x/", "v1.2.3", "a"), "http://x/v1.2.3/a");
    }

    #[test]
    fn this_build_platform_is_a_release_platform() {
        let key = platform_key().expect("supported OS/arch");
        assert!(matches!(
            key.as_str(),
            "windows-x86_64" | "darwin-aarch64" | "darwin-x86_64" | "linux-x86_64" | "linux-aarch64"
        ));
        assert_eq!(bundle_asset(&key), format!("acowork-core-{key}.tar.gz"));
    }

    #[test]
    fn garbage_signatures_are_rejected_not_ignored() {
        assert!(verify_bundle(UPDATE_PUBKEY, b"bytes", "not a signature").is_err());
    }
}
