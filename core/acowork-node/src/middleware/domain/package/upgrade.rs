//! Package upgrade (migrated from gateway `package_manager/upgrade.rs`,
//! ADR-055 §6.20).
//!
//! Upgrade flow: verify new package → check signature consistency →
//! preserve `workspace/` → replace everything else.
//!
//! The instance directory has exactly two halves, and the split is the
//! whole point of the two-level layout (ADR-073):
//!
//! ```text
//! {install_dir}/{agent_id}/{instance_id}/
//!     manifest.toml assets/ prompts/ skills/   <- package content: REPLACED
//!     workspace/                               <- instance data:  PRESERVED
//! ```
//!
//! `workspace/` is the Runtime's work dir — sessions, the private SQLite
//! store, `config/agent_config.json` (the user's settings *and* the
//! instance's name), files, logs. It is the instance's only durable state
//! and must survive an upgrade. Avatar picks that merely tracked the old
//! package default (or point at a file the new package no longer ships)
//! are healed after install so the new manifest avatar is visible without
//! a Bot Setup re-select; genuine user overrides that still exist on disk
//! are left alone. Preserving a hardcoded pair of `data/` + `config/` (the
//! pre-`workspace/` layout) silently deleted all of it.

use super::clone::copy_dir_all;
use super::install::install_package;
use crate::middleware::common::path_guard::{has_parent_traversal, resolve_for_write, resolve_within};
use std::io::Read;
use std::path::Path;

use crate::model::error::{NodeError, Result};
use crate::state::NodeState;

/// Upgrade a .bot package (signature fingerprint consistency check required)
///
/// ADR-073: the target is located by instance identity (`instance_id`,
/// falling back to the package id for legacy commands); the upgrade
/// preserves the instance identity and re-installs under
/// `{install_dir}/{agent_id}/{instance_id}/`.
pub fn upgrade_package(
    instance_id: &str,
    agent_id: &str,
    new_package_path: &Path,
    install_dir: &Path,
    state: &NodeState,
    dev_mode: bool,
) -> Result<()> {
    // ADR-073: the install table is keyed by instance identity.
    let key = instance_id.to_string();

    // Check if agent is currently installed
    let old_info = state
        .installed_get(&key)
        .ok_or_else(|| NodeError::AgentNotFound(key.clone()))?
        .clone();

    // Check if agent is running
    if state.is_running(&key) {
        return Err(NodeError::AgentAlreadyRunning(key.clone()));
    }

    // Parse new manifest to check agent_id consistency
    let new_manifest = parse_manifest_from_zip(new_package_path)?;
    if new_manifest.agent_id != agent_id {
        return Err(NodeError::Package(format!(
            "Package agent_id '{}' does not match expected '{}'",
            new_manifest.agent_id, agent_id
        )));
    }

    // Preserve the instance data directory (the Runtime's work dir).
    //
    // This is the ONLY thing that survives an upgrade. Everything else in
    // the instance dir is package content and is replaced wholesale — that
    // is what "upgrade" means: new code/assets/prompts, same instance.
    let old_install_path = Path::new(&old_info.install_path);
    let workspace_dir = acowork_core::workspace::workspace_dir(old_install_path);

    // A user-uploaded avatar is a file in the replaced `assets/` tree while the
    // pick naming it lives in the preserved `agent_config.json` (ADR-017). Read
    // its bytes before the delete below takes the file with it — otherwise the
    // heal after install sees a missing path and reverts a custom avatar to the
    // package default.
    let staged_avatar = stage_picked_avatar(old_install_path, &workspace_dir, &old_info.manifest);

    // Remove old install directory (except the preserved workspace)
    if old_install_path.exists() {
        let temp_base =
            std::env::temp_dir().join(format!("acowork-upgrade-{}", key.replace('.', "-")));
        // A previous abort can leave the staging dir behind. Reusing it
        // makes `rename` fail with "already exists", and the copy fallback
        // would merge two workspace snapshots — always start from an empty
        // stage.
        let _ = std::fs::remove_dir_all(&temp_base);
        std::fs::create_dir_all(&temp_base).ok();

        let mut preserved = false;
        if workspace_dir.exists() {
            match move_dir(
                &workspace_dir,
                &temp_base.join(acowork_core::workspace::WORKSPACE_DIR),
            ) {
                Ok(()) => preserved = true,
                // Refusing to "upgrade" is the only safe answer here: the
                // next line deletes the directory that holds the user's
                // sessions and settings. Losing the package is recoverable,
                // losing `workspace/` is not. A cross-volume move is NOT such
                // a failure — `move_dir` has already absorbed it.
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&temp_base);
                    return Err(NodeError::Package(format!(
                        "Upgrade aborted: cannot preserve instance data at {}: {}",
                        workspace_dir.display(),
                        e
                    )));
                }
            }
        }

        // Remove old install dir
        std::fs::remove_dir_all(old_install_path)
            .map_err(|e| NodeError::Package(format!("Failed to remove old install: {}", e)))?;

        // Re-create and restore the preserved workspace (ADR-073 two-level layout)
        let new_install_path = install_dir.join(agent_id).join(&key);
        std::fs::create_dir_all(&new_install_path).ok();

        if preserved {
            let restored = temp_base.join(acowork_core::workspace::WORKSPACE_DIR);
            if let Err(e) = move_dir(
                &restored,
                &acowork_core::workspace::workspace_dir(&new_install_path),
            ) {
                // Same reasoning as above, one step later: the old tree is
                // already gone, so the preserved copy in `temp_base` is now
                // the only one. Report its location instead of leaving the
                // caller to guess where the data went.
                return Err(NodeError::Package(format!(
                    "Upgrade aborted: cannot restore instance data from {}: {}",
                    restored.display(),
                    e
                )));
            }
        }

        // Cleanup temp
        std::fs::remove_dir_all(&temp_base).ok();
    }

    // Remove from state temporarily
    state.remove_installed(&key);

    // Install new package (upgrade inherits dev_mode from caller context;
    // the instance identity is preserved across the upgrade).
    let new_info = install_package(new_package_path, install_dir, state, dev_mode, &key)?;

    // Put the user's avatar image back before the heal runs: the pick in
    // `agent_config.json` is only kept when the file it names resolves.
    let new_install_path = Path::new(&new_info.install_path);
    restore_picked_avatar(new_install_path, staged_avatar);

    // Avatar picks live in the preserved `agent_config.json` and outrank the
    // package default (ADR-017). When the user was following the *old*
    // package default — or the picked file vanished with the replaced
    // `assets/` tree — clear those fields so the new manifest wins. A genuine
    // user override that still exists on disk is left alone. Must run before
    // the caller republishes inventory: `read_identity` re-reads this file.
    heal_avatar_config_after_upgrade(new_install_path, &old_info.manifest, &new_info.manifest);

    tracing::info!(
        "Upgraded agent instance: {} ({} from v{} to v{})",
        key,
        agent_id,
        old_info.version,
        new_info.version
    );
    Ok(())
}

/// Read the avatar image the user picked out of the instance dir that is about
/// to be replaced, so [`restore_picked_avatar`] can put it back.
///
/// Only a genuine user pick is staged: a config value equal to the old package
/// default is not the user's choice and must keep following the new manifest
/// (that is the heal's job). Anything unreadable — no config, no such file, a
/// traversal path — yields `None`, leaving the pre-existing "missing asset →
/// clear the pick" behavior intact.
fn stage_picked_avatar(
    old_install_path: &Path,
    workspace_dir: &Path,
    old_manifest: &acowork_core::AgentManifest,
) -> Option<(String, Vec<u8>)> {
    let config_path = workspace_dir.join("config").join("agent_config.json");
    let raw = std::fs::read_to_string(&config_path).ok()?;
    let value: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let picked = json_nonempty_str(value.get("avatar"))?.to_string();
    if nonempty_opt(old_manifest.avatar.as_deref()) == Some(picked.as_str()) {
        return None;
    }
    let bytes = std::fs::read(resolve_within(old_install_path, &picked).ok()?).ok()?;
    Some((picked, bytes))
}

/// Write a staged user avatar into the freshly installed package tree, so the
/// pick that survived in `agent_config.json` still resolves to an image.
///
/// Best-effort: a failure is logged and the heal then clears the pick, which is
/// the old (degraded but valid) outcome — never a failed upgrade.
// ponytail: only the ONE picked file is carried across, not the other images
// the user may have uploaded earlier — those still vanish with `assets/`. If
// the picker should keep showing old uploads after an upgrade, the uploads have
// to stop living in the replaced half (move them under `workspace/`) instead of
// staging more files here.
fn restore_picked_avatar(install_path: &Path, staged: Option<(String, Vec<u8>)>) {
    let Some((relative, bytes)) = staged else {
        return;
    };
    let written = resolve_for_write(install_path, &relative)
        .and_then(|target| std::fs::write(&target, &bytes).map_err(|e| e.to_string()));
    match written {
        Ok(()) => tracing::info!(path = %relative, "Preserved user avatar file across upgrade"),
        Err(e) => tracing::warn!(
            path = %relative,
            error = %e,
            "Upgrade could not restore the user avatar file"
        ),
    }
}

/// Clear stale avatar picks in the preserved `agent_config.json` so a package
/// avatar change is visible after upgrade without a Bot Setup re-select.
///
/// Best-effort: a missing or unreadable config is a no-op (nothing to heal).
/// A write failure is logged and does not fail the upgrade — the package
/// content is already installed.
fn heal_avatar_config_after_upgrade(
    install_path: &Path,
    old_manifest: &acowork_core::AgentManifest,
    new_manifest: &acowork_core::AgentManifest,
) {
    let config_path = acowork_core::workspace::workspace_dir(install_path)
        .join("config")
        .join("agent_config.json");
    let raw = match std::fs::read_to_string(&config_path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            tracing::warn!(
                path = %config_path.display(),
                error = %e,
                "Upgrade avatar heal skipped: cannot read agent_config.json"
            );
            return;
        }
    };
    let mut value: serde_json::Value = match serde_json::from_str(&raw) {
        Ok(value) => value,
        Err(e) => {
            tracing::warn!(
                path = %config_path.display(),
                error = %e,
                "Upgrade avatar heal skipped: agent_config.json is not valid JSON"
            );
            return;
        }
    };
    let obj = match value.as_object_mut() {
        Some(obj) => obj,
        None => {
            tracing::warn!(
                path = %config_path.display(),
                "Upgrade avatar heal skipped: agent_config.json root is not an object"
            );
            return;
        }
    };

    // Owned copies so we can mutate `obj` without fighting borrows from
    // `obj.get(...)`.
    let config_avatar = json_nonempty_str(obj.get("avatar")).map(str::to_owned);
    let config_builtin = json_nonempty_str(obj.get("builtin_avatar")).map(str::to_owned);
    let old_avatar = nonempty_opt(old_manifest.avatar.as_deref());
    let old_builtin = nonempty_opt(old_manifest.builtin_avatar.as_deref());

    let mut dirty = false;

    // Following the old package default custom path → drop the pick so the
    // new manifest default becomes effective.
    if let (Some(picked), Some(old)) = (config_avatar.as_deref(), old_avatar)
        && picked == old
    {
        obj.remove("avatar");
        dirty = true;
    }

    // Following the old package default builtin → same.
    if let (Some(picked), Some(old)) = (config_builtin.as_deref(), old_builtin)
        && picked == old
    {
        obj.remove("builtin_avatar");
        dirty = true;
    }

    // Stale custom path that no longer exists under the replaced package
    // tree (rename / extension change / wiped upload) → clear so resolve
    // falls through to the new manifest instead of a 404 → built-in fallback.
    let remaining_avatar = json_nonempty_str(obj.get("avatar")).map(str::to_owned);
    if let Some(picked) = remaining_avatar.as_deref()
        && !avatar_asset_exists(install_path, picked)
    {
        obj.remove("avatar");
        dirty = true;
    }

    if !dirty {
        return;
    }

    let serialized = match serde_json::to_string_pretty(&value) {
        Ok(s) => s,
        Err(e) => {
            tracing::warn!(
                path = %config_path.display(),
                error = %e,
                "Upgrade avatar heal skipped: cannot serialize agent_config.json"
            );
            return;
        }
    };
    let tmp_path = config_path.with_extension("json.tmp");
    if let Err(e) = std::fs::write(&tmp_path, &serialized) {
        tracing::warn!(
            path = %tmp_path.display(),
            error = %e,
            "Upgrade avatar heal skipped: cannot write temp agent_config.json"
        );
        return;
    }
    if let Err(e) = std::fs::rename(&tmp_path, &config_path) {
        let _ = std::fs::remove_file(&tmp_path);
        tracing::warn!(
            path = %config_path.display(),
            error = %e,
            "Upgrade avatar heal skipped: cannot replace agent_config.json"
        );
        return;
    }
    tracing::info!(
        path = %config_path.display(),
        new_avatar = ?new_manifest.avatar,
        new_builtin = ?new_manifest.builtin_avatar,
        "Healed avatar picks after package upgrade"
    );
}

fn json_nonempty_str(value: Option<&serde_json::Value>) -> Option<&str> {
    value
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn nonempty_opt(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

/// True when `{install_path}/{relative}` resolves to an existing file inside
/// the package directory. Traversal / absolute paths count as missing so a
/// poisoned pick is cleared rather than trusted.
fn avatar_asset_exists(install_path: &Path, relative: &str) -> bool {
    if has_parent_traversal(relative) {
        return false;
    }
    resolve_within(install_path, relative).is_ok()
}

/// Move a directory tree, falling back to copy + delete when the move
/// cannot cross a volume boundary.
///
/// `workspace/` is staged in `temp_dir()`, and `TEMP` regularly sits on a
/// different volume than the install directory on Windows (a relocated
/// `%TEMP%`, a profile on another disk — a normal configuration, not an
/// error). `std::fs::rename` does not fall back by itself there: it fails
/// with `ERROR_NOT_SAME_DEVICE` (`os error 17`), which used to abort every
/// upgrade on such a machine at the "preserve instance data" step.
/// Copy + delete is the documented semantics of a cross-volume move.
///
/// The delete of `src` after a successful copy is best-effort: both
/// callers discard the source immediately afterwards, and turning the
/// leftover into a hard error would throw away the copy that now holds the
/// only complete workspace.
///
/// Windows also reports a blocked rename as `ERROR_ACCESS_DENIED` (5) or
/// `ERROR_SHARING_VIOLATION` (32) while a just-killed process (or an
/// antivirus scan) is still releasing its directory handle; the short retry
/// loop absorbs that teardown window.
fn move_dir(src: &Path, dst: &Path) -> Result<()> {
    let mut attempt = 0u32;
    loop {
        match std::fs::rename(src, dst) {
            Ok(()) => return Ok(()),
            Err(e) if is_cross_device(&e) => {
                copy_dir_all(src, dst)?;
                if let Err(e) = std::fs::remove_dir_all(src) {
                    tracing::warn!(
                        path = %src.display(),
                        error = %e,
                        "Staged a cross-volume copy but could not remove the source; the caller's own cleanup will retry"
                    );
                }
                return Ok(());
            }
            Err(e) if is_transient_move_lock(&e) && attempt < MOVE_LOCK_RETRY_ATTEMPTS => {
                if attempt == 0 {
                    tracing::warn!(
                        from = %src.display(),
                        to = %dst.display(),
                        error = %e,
                        "rename blocked by an open handle; retrying"
                    );
                }
                attempt += 1;
                std::thread::sleep(MOVE_LOCK_RETRY_DELAY);
            }
            Err(e) => {
                return Err(NodeError::Package(format!(
                    "Failed to move '{}' to '{}': {}",
                    src.display(),
                    dst.display(),
                    e
                )));
            }
        }
    }
}

/// Windows: a just-stopped Runtime or an antivirus scan can hold a directory
/// handle for a short window. Retrying for ~2 s absorbs that teardown race;
/// a persistent holder still fails with the original error.
const MOVE_LOCK_RETRY_ATTEMPTS: u32 = 20;
const MOVE_LOCK_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(100);

/// Is this rename failure a transient Windows lock that may clear when the
/// holding process finishes exiting?
fn is_transient_move_lock(e: &std::io::Error) -> bool {
    #[cfg(windows)]
    {
        // ERROR_ACCESS_DENIED / ERROR_SHARING_VIOLATION.
        matches!(e.raw_os_error(), Some(5) | Some(32))
    }
    #[cfg(not(windows))]
    {
        let _ = e;
        false
    }
}

/// Is this rename failure the "different volume" case?
///
/// `CrossesDevices` is what std maps the platform codes to (17 on Windows,
/// 18 on Unix); the raw-code check keeps the fallback alive on filesystems
/// or toolchains that surface the code under another kind.
fn is_cross_device(e: &std::io::Error) -> bool {
    if e.kind() == std::io::ErrorKind::CrossesDevices {
        return true;
    }
    #[cfg(windows)]
    if e.raw_os_error() == Some(17) {
        return true;
    }
    #[cfg(unix)]
    if e.raw_os_error() == Some(18) {
        return true;
    }
    false
}

/// Parse manifest from ZIP without full extraction
fn parse_manifest_from_zip(package_path: &Path) -> Result<acowork_core::AgentManifest> {
    let file = std::fs::File::open(package_path)
        .map_err(|e| NodeError::Package(format!("Failed to open package: {}", e)))?;
    let mut archive = zip::ZipArchive::new(file)
        .map_err(|e| NodeError::Package(format!("Failed to read ZIP: {}", e)))?;

    let mut manifest_file = archive
        .by_name("manifest.toml")
        .map_err(|e| NodeError::Package(format!("manifest.toml not found: {}", e)))?;

    let mut manifest_str = String::new();
    manifest_file
        .read_to_string(&mut manifest_str)
        .map_err(|e| NodeError::Package(format!("Failed to read manifest.toml: {}", e)))?;

    acowork_core::AgentManifest::from_toml(&manifest_str)
        .map_err(|e| NodeError::Package(format!("Invalid manifest.toml: {}", e)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::agent::InstalledAgent;
    use std::io::Write;
    use std::path::PathBuf;

    fn create_test_zip(dir: &Path, agent_id: &str, version: &str) -> PathBuf {
        create_test_zip_with_avatar(dir, agent_id, version, None, &[])
    }

    fn create_test_zip_with_avatar(
        dir: &Path,
        agent_id: &str,
        version: &str,
        avatar: Option<&str>,
        assets: &[(&str, &[u8])],
    ) -> PathBuf {
        let zip_path = dir.join(format!("{}-{}.bot", agent_id.replace('.', "-"), version));
        let zip_file = std::fs::File::create(&zip_path).unwrap();
        let mut zip = zip::ZipWriter::new(zip_file);
        let options = zip::write::SimpleFileOptions::default();

        let avatar_line = avatar
            .map(|path| format!("\n            avatar = \"{path}\""))
            .unwrap_or_default();
        let manifest = format!(
            r#"
            agent_id = "{agent_id}"
            version = "{version}"
            name = "Test Agent"
            description = "Test"
            author = "test"
            runtime_version = "0.1.0"{avatar_line}
            [llm]
            provider = "openai"
            model = "gpt-4"
        "#
        );

        zip.start_file("manifest.toml", options).unwrap();
        zip.write_all(manifest.as_bytes()).unwrap();
        for (relative, bytes) in assets {
            zip.start_file(*relative, options).unwrap();
            zip.write_all(bytes).unwrap();
        }
        zip.finish().unwrap();
        zip_path
    }

    fn seeded_installed(
        instance_dir: &Path,
        instance_id: &str,
        version: &str,
        avatar: Option<&str>,
        builtin_avatar: Option<&str>,
    ) -> InstalledAgent {
        let avatar_line = avatar
            .map(|path| format!("\n                avatar = \"{path}\""))
            .unwrap_or_default();
        let builtin_line = builtin_avatar
            .map(|id| format!("\n                builtin_avatar = \"{id}\""))
            .unwrap_or_default();
        InstalledAgent {
            instance_id: instance_id.to_string(),
            agent_id: "com.test.weather".to_string(),
            version: version.to_string(),
            name: "Weather".to_string(),
            install_path: instance_dir.to_string_lossy().to_string(),
            manifest: acowork_core::AgentManifest::from_toml(&format!(
                r#"
                agent_id = "com.test.weather"
                version = "{version}"
                name = "Weather"
                description = "Test"
                author = "test"
                runtime_version = "0.1.0"{avatar_line}{builtin_line}
                [llm]
                provider = "openai"
                model = "gpt-4"
            "#
            ))
            .unwrap(),
        }
    }

    /// Install v1 with a populated workspace under `root`, upgrade to v2,
    /// and assert the instance data survived while the old package content
    /// did not.
    ///
    /// `instance_id` must be unique per test: `upgrade_package` stages the
    /// preserved workspace in `temp_dir()/acowork-upgrade-{instance_id}`, so
    /// tests running in parallel would race on a shared id.
    fn assert_upgrade_preserves_workspace(root: &Path, instance_id: &str) {
        std::fs::create_dir_all(root).unwrap();
        let install_dir = root.join("installed");

        let instance_dir = install_dir.join("com.test.weather").join(instance_id);
        let workspace = acowork_core::workspace::workspace_dir(&instance_dir);
        std::fs::create_dir_all(workspace.join("config")).unwrap();
        std::fs::create_dir_all(workspace.join("conversations")).unwrap();
        // Two kinds of instance data: the user's settings file and a
        // session log. A regression that deletes `workspace/` takes both.
        std::fs::write(
            workspace.join("config").join("agent_config.json"),
            r#"{"name":"Weather.West","temperature":0.7}"#,
        )
        .unwrap();
        std::fs::write(workspace.join("conversations").join("s1.jsonl"), "{}\n").unwrap();
        // Package content of the OLD version, which the upgrade must replace.
        std::fs::create_dir_all(instance_dir.join("prompts")).unwrap();
        std::fs::write(instance_dir.join("prompts").join("old_only.md"), "v1").unwrap();

        let state = NodeState::new(16);
        state.add_installed(InstalledAgent {
            instance_id: instance_id.to_string(),
            agent_id: "com.test.weather".to_string(),
            version: "1.0.0".to_string(),
            name: "Weather".to_string(),
            install_path: instance_dir.to_string_lossy().to_string(),
            manifest: acowork_core::AgentManifest::from_toml(
                r#"
                agent_id = "com.test.weather"
                version = "1.0.0"
                name = "Weather"
                description = "Test"
                author = "test"
                runtime_version = "0.1.0"
                [llm]
                provider = "openai"
                model = "gpt-4"
            "#,
            )
            .unwrap(),
        });

        let zip_path = create_test_zip(root, "com.test.weather", "2.0.0");
        upgrade_package(
            instance_id,
            "com.test.weather",
            &zip_path,
            &install_dir,
            &state,
            true,
        )
        .expect("upgrade should succeed");

        let new_instance_dir = install_dir.join("com.test.weather").join(instance_id);
        let new_workspace = acowork_core::workspace::workspace_dir(&new_instance_dir);

        assert_eq!(
            std::fs::read_to_string(new_workspace.join("config").join("agent_config.json")).unwrap(),
            r#"{"name":"Weather.West","temperature":0.7}"#,
            "instance settings (including the agent name) must survive an upgrade"
        );
        assert!(
            new_workspace.join("conversations").join("s1.jsonl").exists(),
            "sessions must survive an upgrade"
        );
        assert!(
            !new_instance_dir.join("prompts").join("old_only.md").exists(),
            "package content must be replaced by the new version"
        );
        assert!(
            std::fs::read_to_string(new_instance_dir.join("manifest.toml"))
                .unwrap()
                .contains("2.0.0"),
            "manifest.toml must come from the new package"
        );
    }

    #[test]
    fn upgrade_preserves_instance_workspace() {
        let temp_dir = std::env::temp_dir().join(format!(
            "acowork-test-upgrade-workspace-{}",
            std::process::id()
        ));
        assert_upgrade_preserves_workspace(&temp_dir, "inst-weather");
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    /// The configuration behind `os error 17`: `TEMP` on one volume, the
    /// install tree on another. Staging `workspace/` must fall back to
    /// copy + delete instead of aborting the upgrade.
    ///
    /// Skipped when the machine has only one volume (most CI runners): the
    /// guarded behavior — `rename` refusing with `CrossesDevices` — cannot
    /// be produced there, and a same-volume run would prove nothing.
    #[test]
    fn upgrade_preserves_workspace_across_volumes() {
        let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))
        else {
            return;
        };
        let home = PathBuf::from(home);
        if !home.is_dir() {
            return;
        }

        // Probe whether `temp_dir()` and the home directory straddle two
        // volumes by renaming a scratch dir between them.
        let probe_name = format!("acowork-volume-probe-{}", std::process::id());
        let probe = std::env::temp_dir().join(&probe_name);
        let moved = home.join(&probe_name);
        std::fs::create_dir_all(&probe).unwrap();
        let cross_volume = matches!(
            std::fs::rename(&probe, &moved),
            Err(ref e) if is_cross_device(e)
        );
        let _ = std::fs::remove_dir_all(&probe);
        let _ = std::fs::remove_dir_all(&moved);
        if !cross_volume {
            return;
        }

        let root = home.join(format!(
            "acowork-test-upgrade-across-volumes-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&root);
        assert_upgrade_preserves_workspace(&root, "inst-weather-cross-volume");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn move_dir_moves_a_tree() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-test-move-dir-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("src");
        let dst = dir.join("dst");
        std::fs::create_dir_all(src.join("nested")).unwrap();
        std::fs::write(src.join("nested").join("note.txt"), "body").unwrap();

        move_dir(&src, &dst).expect("same-volume move must succeed");

        assert!(!src.exists(), "the source tree must be gone after the move");
        assert_eq!(
            std::fs::read_to_string(dst.join("nested").join("note.txt")).unwrap(),
            "body"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Windows: renaming a directory fails with a sharing violation (os
    /// error 32) while another process has it as its current directory —
    /// the exact state a reparented shell-job survivor leaves behind. The
    /// retry loop must ride out a short-lived holder instead of aborting
    /// the upgrade.
    #[cfg(windows)]
    #[test]
    fn move_dir_waits_out_a_short_lived_cwd_holder() {
        use std::process::{Command, Stdio};

        let dir =
            std::env::temp_dir().join(format!("acowork-test-move-dir-cwd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let src = dir.join("src");
        let dst = dir.join("dst");
        std::fs::create_dir_all(src.join("nested")).unwrap();
        std::fs::write(src.join("nested").join("note.txt"), "body").unwrap();

        // Hold `src` as the child's cwd briefly, then let it exit.
        let mut holder = Command::new("powershell")
            .args(["-NoProfile", "-Command", "Start-Sleep -Milliseconds 400"])
            .current_dir(&src)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn cwd holder");
        std::thread::sleep(std::time::Duration::from_millis(100));

        let moved = move_dir(&src, &dst);
        let _ = holder.wait();
        moved.expect("move_dir must retry past a short-lived cwd holder");
        assert!(!src.exists());
        assert_eq!(
            std::fs::read_to_string(dst.join("nested").join("note.txt")).unwrap(),
            "body"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Windows maps a blocked rename to os error 5 / 32; those are the only
    /// codes the retry loop is allowed to swallow.
    #[cfg(windows)]
    #[test]
    fn transient_move_lock_only_matches_windows_sharing_errors() {
        assert!(is_transient_move_lock(&std::io::Error::from_raw_os_error(5)));
        assert!(is_transient_move_lock(&std::io::Error::from_raw_os_error(32)));
        assert!(!is_transient_move_lock(&std::io::Error::from_raw_os_error(2)));
        assert!(!is_transient_move_lock(&std::io::Error::from_raw_os_error(17)));
    }

    /// Build a package zip that ships one skill with a recognisable body, so a
    /// test can tell the shipped revision from the instance-layer copy.
    fn create_test_zip_with_shipped_skill(
        dir: &Path,
        agent_id: &str,
        version: &str,
        skill: &str,
        body: &str,
    ) -> PathBuf {
        let zip_path = dir.join(format!(
            "{}-{}-skill.zip",
            agent_id.replace('.', "-"),
            version
        ));
        let zip_file = std::fs::File::create(&zip_path).unwrap();
        let mut zip = zip::ZipWriter::new(zip_file);
        let options = zip::write::SimpleFileOptions::default();

        let manifest = format!(
            r#"
            agent_id = "{agent_id}"
            version = "{version}"
            name = "Test Agent"
            description = "Test"
            author = "test"
            runtime_version = "0.1.0"
            [llm]
            provider = "openai"
            model = "gpt-4"
        "#
        );
        zip.start_file("manifest.toml", options).unwrap();
        zip.write_all(manifest.as_bytes()).unwrap();
        zip.start_file(format!("skills/{skill}/SKILL.md"), options)
            .unwrap();
        zip.write_all(
            format!("---\nname: {skill}\ndescription: shipped\n---\n\n{body}\n").as_bytes(),
        )
        .unwrap();
        zip.finish().unwrap();
        zip_path
    }

    /// A packaged skill keeps following the package: the upgrade delivers the
    /// new shipped revision, and the instance layer — an override of the *same
    /// name* — is neither touched nor merged into the package copy.
    #[test]
    fn upgrade_updates_the_packaged_skill_without_touching_the_instance_override() {
        use crate::middleware::domain::package::skills::{agent_skills_dir, install_skill_package};

        let temp_dir = std::env::temp_dir().join(format!(
            "acowork-test-upgrade-both-layers-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let install_dir = temp_dir.join("installed");

        let v1 = create_test_zip_with_shipped_skill(
            &temp_dir,
            "com.test.weather",
            "1.0.0",
            "shared-skill",
            "SHIPPED-V1",
        );
        let state = NodeState::new(16);
        // Test-unique instance id — see the note in
        // `upgrade_keeps_imported_instance_skill`.
        let instance_id = "inst-weather-both-layers";
        let installed = install_package(&v1, &install_dir, &state, true, instance_id)
            .expect("install should succeed");

        // The agent overrides that same skill in its own layer.
        let skills_dir = agent_skills_dir(&installed.install_path);
        install_skill_package(
            &create_skill_zip(&temp_dir, "shared-skill"),
            &skills_dir,
        )
        .expect("skill import should succeed");

        let v2 = create_test_zip_with_shipped_skill(
            &temp_dir,
            "com.test.weather",
            "2.0.0",
            "shared-skill",
            "SHIPPED-V2",
        );
        upgrade_package(
            instance_id,
            "com.test.weather",
            &v2,
            &install_dir,
            &state,
            true,
        )
        .expect("upgrade should succeed");

        let upgraded = state
            .installed_get(instance_id)
            .expect("instance is installed after the upgrade")
            .clone();
        let upgraded_dir = PathBuf::from(&upgraded.install_path);

        // Package layer: the new shipped revision landed.
        let packaged = std::fs::read_to_string(
            upgraded_dir.join("skills").join("shared-skill").join("SKILL.md"),
        )
        .expect("the package layer still ships the skill");
        assert!(
            packaged.contains("SHIPPED-V2") && !packaged.contains("SHIPPED-V1"),
            "a packaged skill must follow the package across an upgrade, got: {packaged}"
        );

        // Instance layer: untouched — the override is read-time precedence, not
        // a copy, so nothing about the merge needs to migrate.
        let instance_copy = std::fs::read_to_string(
            agent_skills_dir(&upgraded.install_path)
                .join("shared-skill")
                .join("SKILL.md"),
        )
        .expect("the instance override survives the upgrade");
        assert!(
            !instance_copy.contains("SHIPPED-V2"),
            "the upgrade must not overwrite the instance layer, got: {instance_copy}"
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    /// Build a one-skill zip the way a user's `POST /skills/import` body looks:
    /// `SKILL.md` at the archive root plus one asset file.
    fn create_skill_zip(dir: &Path, name: &str) -> PathBuf {
        let zip_path = dir.join(format!("{name}.zip"));
        let zip_file = std::fs::File::create(&zip_path).unwrap();
        let mut zip = zip::ZipWriter::new(zip_file);
        let options = zip::write::SimpleFileOptions::default();

        zip.start_file("SKILL.md", options).unwrap();
        zip.write_all(
            format!(
                "---\nname: {name}\ndescription: imported by the user\nauthor: agent\n---\n\nStep one.\n"
            )
            .as_bytes(),
        )
        .unwrap();
        zip.start_file("assets/note.md", options).unwrap();
        zip.write_all(b"asset").unwrap();
        zip.finish().unwrap();
        zip_path
    }

    /// ADR-124 D5 — the regression this whole slice exists for: a skill
    /// imported through the zip-import path must still be there after a
    /// package upgrade.
    ///
    /// Reproduces the real chain: Gateway `POST /skills/import` → Node
    /// `skills_import` → [`install_skill_package`] with the directory from
    /// [`agent_skills_dir`], i.e. the instance layer. Before the landing-point
    /// change that directory was `{install_path}/skills` — package content —
    /// which the upgrade branch below deletes wholesale.
    #[test]
    fn upgrade_keeps_imported_instance_skill() {
        use crate::middleware::domain::package::skills::{agent_skills_dir, install_skill_package, load_skills_from_dir};

        let temp_dir = std::env::temp_dir().join(format!(
            "acowork-test-upgrade-skill-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let install_dir = temp_dir.join("installed");

        // 1. Install the shipped package (v1).
        let v1_zip = create_test_zip(&temp_dir, "com.test.weather", "1.0.0");
        let state = NodeState::new(16);
        // A test-unique instance id: `upgrade_package` stages the preserved
        // workspace in `temp_dir()/acowork-upgrade-{instance_id}`, so parallel
        // tests sharing an id would race on that directory.
        let instance_id = "inst-weather-skill-import";
        let installed = install_package(&v1_zip, &install_dir, &state, true, instance_id)
            .expect("install should succeed");
        let instance_dir = PathBuf::from(&installed.install_path);
        assert_eq!(instance_dir, install_dir.join("com.test.weather").join(instance_id));

        // 2. Import a skill exactly where the node control plane puts it
        //    (`agent_skills_dir` is the single landing-point definition).
        let skills_dir = agent_skills_dir(&installed.install_path);
        let skill_name = install_skill_package(&create_skill_zip(&temp_dir, "imported-skill"), &skills_dir)
            .expect("skill import should succeed");
        assert_eq!(skill_name, "imported-skill");
        assert!(load_skills_from_dir(&skills_dir).contains_key("imported-skill"));

        // 3. Upgrade to v2 — package content is replaced, instance data kept.
        let v2_zip = create_test_zip(&temp_dir, "com.test.weather", "2.0.0");
        upgrade_package(
            instance_id,
            "com.test.weather",
            &v2_zip,
            &install_dir,
            &state,
            true,
        )
        .expect("upgrade should succeed");

        // 4. The imported skill is still there, read back through the same
        //    landing-point definition the import used.
        let upgraded = state
            .installed_get(instance_id)
            .expect("instance is installed after the upgrade")
            .clone();
        let upgraded_dir = PathBuf::from(&upgraded.install_path);
        let upgraded_skills_dir = agent_skills_dir(&upgraded.install_path);
        let skills = load_skills_from_dir(&upgraded_skills_dir);
        assert!(
            skills.contains_key("imported-skill"),
            "a user-imported skill must survive a package upgrade (looked in {})",
            upgraded_skills_dir.display()
        );
        assert!(
            upgraded_skills_dir
                .join("imported-skill")
                .join("assets")
                .join("note.md")
                .exists(),
            "the skill's whole directory, not just SKILL.md, must survive"
        );

        // 5. And it did not land in the package layer, where the upgrade
        //    would have deleted it.
        assert!(
            !upgraded_dir.join("skills").join("imported-skill").exists(),
            "imports must never be written into the package's read-only skills/"
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn test_upgrade_not_installed() {
        let state = NodeState::new(16);
        let result = upgrade_package(
            "",
            "com.test.unknown",
            Path::new("/tmp/nonexistent.bot"),
            Path::new("/tmp/installed"),
            &state,
            true,
        );
        assert!(result.is_err());
    }

    #[test]
    fn test_upgrade_agent_id_mismatch() {
        let temp_dir = std::env::temp_dir().join(format!(
            "acowork-test-upgrade-mismatch-{}",
            std::process::id()
        ));
        std::fs::create_dir_all(&temp_dir).unwrap();

        // Create a package with different agent_id
        let zip_path = create_test_zip(&temp_dir, "com.test.other", "2.0.0");

        // Add old agent to state
        let state = NodeState::new(16);
        let manifest = acowork_core::AgentManifest::from_toml(
            r#"
            agent_id = "com.test.weather"
            version = "1.0.0"
            name = "Weather"
            description = "Test"
            author = "test"
            runtime_version = "0.1.0"
            [llm]
            provider = "openai"
            model = "gpt-4"
        "#,
        )
        .unwrap();
        state.add_installed(InstalledAgent {
            instance_id: "inst-weather".to_string(),
            agent_id: "com.test.weather".to_string(),
            version: "1.0.0".to_string(),
            name: "Weather".to_string(),
            install_path: temp_dir
                .join("installed")
                .join("com.test.weather")
                .join("inst-weather")
                .to_string_lossy()
                .to_string(),
            manifest,
        });

        let result = upgrade_package(
            "inst-weather",
            "com.test.weather",
            &zip_path,
            &temp_dir.join("installed"),
            &state,
            true,
        );
        assert!(result.is_err());

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    /// Config avatar matching the old package default is cleared so the new
    /// package's manifest avatar becomes effective after upgrade.
    #[test]
    fn upgrade_heals_avatar_that_tracked_old_package_default() {
        let temp_dir = std::env::temp_dir().join(format!(
            "acowork-test-upgrade-avatar-default-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let install_dir = temp_dir.join("installed");
        let instance_id = "inst-weather-avatar-default";
        let instance_dir = install_dir.join("com.test.weather").join(instance_id);

        let workspace = acowork_core::workspace::workspace_dir(&instance_dir);
        std::fs::create_dir_all(workspace.join("config")).unwrap();
        std::fs::create_dir_all(instance_dir.join("assets")).unwrap();
        std::fs::write(instance_dir.join("assets").join("avatar.png"), b"old").unwrap();
        std::fs::write(
            workspace.join("config").join("agent_config.json"),
            r#"{"name":"Weather.West","avatar":"assets/avatar.png","temperature":0.7}"#,
        )
        .unwrap();

        let state = NodeState::new(16);
        state.add_installed(seeded_installed(
            &instance_dir,
            instance_id,
            "1.0.0",
            Some("assets/avatar.png"),
            None,
        ));

        let zip_path = create_test_zip_with_avatar(
            &temp_dir,
            "com.test.weather",
            "2.0.0",
            Some("assets/avatar.jpg"),
            &[("assets/avatar.jpg", b"new")],
        );
        upgrade_package(
            instance_id,
            "com.test.weather",
            &zip_path,
            &install_dir,
            &state,
            true,
        )
        .expect("upgrade should succeed");

        let healed = std::fs::read_to_string(
            acowork_core::workspace::workspace_dir(
                install_dir.join("com.test.weather").join(instance_id),
            )
            .join("config")
            .join("agent_config.json"),
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&healed).unwrap();
        assert!(
            value.get("avatar").and_then(|v| v.as_str()).is_none(),
            "tracking the old package default must clear avatar so the new manifest wins, got {healed}"
        );
        assert_eq!(value["name"], "Weather.West");
        assert_eq!(value["temperature"], 0.7);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    /// A user-uploaded avatar lives in the replaced `assets/` tree while the
    /// pick naming it lives in the preserved `agent_config.json`. Both must
    /// survive an upgrade — before this, the file went with the directory and
    /// the heal reverted the custom avatar to the package default.
    #[test]
    fn upgrade_preserves_user_uploaded_avatar_file_and_pick() {
        let temp_dir = std::env::temp_dir().join(format!(
            "acowork-test-upgrade-avatar-upload-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let install_dir = temp_dir.join("installed");
        let instance_id = "inst-weather-avatar-missing";
        let instance_dir = install_dir.join("com.test.weather").join(instance_id);

        let workspace = acowork_core::workspace::workspace_dir(&instance_dir);
        std::fs::create_dir_all(workspace.join("config")).unwrap();
        std::fs::create_dir_all(instance_dir.join("assets")).unwrap();
        std::fs::write(instance_dir.join("assets").join("avatar.png"), b"pkg").unwrap();
        std::fs::write(instance_dir.join("assets").join("avatar-02.png"), b"user").unwrap();
        std::fs::write(
            workspace.join("config").join("agent_config.json"),
            r#"{"name":"Weather.West","avatar":"assets/avatar-02.png"}"#,
        )
        .unwrap();

        let state = NodeState::new(16);
        state.add_installed(seeded_installed(
            &instance_dir,
            instance_id,
            "1.0.0",
            Some("assets/avatar.png"),
            None,
        ));

        // The new package ships only its own default: nothing of the user's
        // upload is in the zip, so the file has to be carried across by the
        // upgrade itself.
        let zip_path = create_test_zip_with_avatar(
            &temp_dir,
            "com.test.weather",
            "2.0.0",
            Some("assets/avatar.jpg"),
            &[("assets/avatar.jpg", b"new")],
        );
        upgrade_package(
            instance_id,
            "com.test.weather",
            &zip_path,
            &install_dir,
            &state,
            true,
        )
        .expect("upgrade should succeed");

        let upgraded_dir = install_dir.join("com.test.weather").join(instance_id);
        let healed = std::fs::read_to_string(
            acowork_core::workspace::workspace_dir(&upgraded_dir)
                .join("config")
                .join("agent_config.json"),
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&healed).unwrap();
        assert_eq!(
            value.get("avatar").and_then(|v| v.as_str()),
            Some("assets/avatar-02.png"),
            "a genuine user pick must survive the upgrade, got {healed}"
        );
        assert_eq!(
            std::fs::read(upgraded_dir.join("assets").join("avatar-02.png")).unwrap(),
            b"user",
            "the uploaded avatar file must be carried across the package swap"
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    /// A pick naming a file that is not on disk at all (deleted by hand, a
    /// poisoned config) is still cleared so the new manifest default wins.
    #[test]
    fn upgrade_heals_avatar_pick_whose_file_is_missing() {
        let temp_dir = std::env::temp_dir().join(format!(
            "acowork-test-upgrade-avatar-absent-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let install_dir = temp_dir.join("installed");
        let instance_id = "inst-weather-avatar-absent";
        let instance_dir = install_dir.join("com.test.weather").join(instance_id);

        let workspace = acowork_core::workspace::workspace_dir(&instance_dir);
        std::fs::create_dir_all(workspace.join("config")).unwrap();
        std::fs::write(
            workspace.join("config").join("agent_config.json"),
            r#"{"name":"Weather.West","avatar":"assets/gone.png"}"#,
        )
        .unwrap();

        let state = NodeState::new(16);
        state.add_installed(seeded_installed(
            &instance_dir,
            instance_id,
            "1.0.0",
            None,
            None,
        ));

        let zip_path = create_test_zip_with_avatar(
            &temp_dir,
            "com.test.weather",
            "2.0.0",
            Some("assets/avatar.jpg"),
            &[("assets/avatar.jpg", b"new")],
        );
        upgrade_package(
            instance_id,
            "com.test.weather",
            &zip_path,
            &install_dir,
            &state,
            true,
        )
        .expect("upgrade should succeed");

        let healed = std::fs::read_to_string(
            acowork_core::workspace::workspace_dir(
                install_dir.join("com.test.weather").join(instance_id),
            )
            .join("config")
            .join("agent_config.json"),
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&healed).unwrap();
        assert!(
            value.get("avatar").and_then(|v| v.as_str()).is_none(),
            "a pick with no file behind it must be cleared, got {healed}"
        );

        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    /// A user pick that still exists in the new package is preserved.
    #[test]
    fn upgrade_preserves_user_avatar_pick_that_still_exists() {
        let temp_dir = std::env::temp_dir().join(format!(
            "acowork-test-upgrade-avatar-keep-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&temp_dir);
        std::fs::create_dir_all(&temp_dir).unwrap();
        let install_dir = temp_dir.join("installed");
        let instance_id = "inst-weather-avatar-keep";
        let instance_dir = install_dir.join("com.test.weather").join(instance_id);

        let workspace = acowork_core::workspace::workspace_dir(&instance_dir);
        std::fs::create_dir_all(workspace.join("config")).unwrap();
        std::fs::create_dir_all(instance_dir.join("assets")).unwrap();
        std::fs::write(instance_dir.join("assets").join("avatar.png"), b"pkg").unwrap();
        std::fs::write(instance_dir.join("assets").join("avatar-02.png"), b"user").unwrap();
        std::fs::write(
            workspace.join("config").join("agent_config.json"),
            r#"{"name":"Weather.West","avatar":"assets/avatar-02.png","temperature":0.5}"#,
        )
        .unwrap();

        let state = NodeState::new(16);
        state.add_installed(seeded_installed(
            &instance_dir,
            instance_id,
            "1.0.0",
            Some("assets/avatar.png"),
            None,
        ));

        let zip_path = create_test_zip_with_avatar(
            &temp_dir,
            "com.test.weather",
            "2.0.0",
            Some("assets/avatar.jpg"),
            &[
                ("assets/avatar.jpg", b"new-default"),
                ("assets/avatar-02.png", b"user-kept"),
            ],
        );
        upgrade_package(
            instance_id,
            "com.test.weather",
            &zip_path,
            &install_dir,
            &state,
            true,
        )
        .expect("upgrade should succeed");

        let healed = std::fs::read_to_string(
            acowork_core::workspace::workspace_dir(
                install_dir.join("com.test.weather").join(instance_id),
            )
            .join("config")
            .join("agent_config.json"),
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&healed).unwrap();
        assert_eq!(
            value["avatar"], "assets/avatar-02.png",
            "a user pick that still exists must survive the upgrade"
        );
        assert_eq!(value["temperature"], 0.5);

        let _ = std::fs::remove_dir_all(&temp_dir);
    }
}
