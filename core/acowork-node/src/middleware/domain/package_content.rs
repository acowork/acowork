//! [`PackageContentService`] over the packages this node owns
//! (ADR-009 §5, §V-R).
//!
//! Every path a caller supplies goes through the canonicalizing guards in
//! [`crate::middleware::common::path_guard`] before it is read or written:
//! these routes serve bytes off the machine's disk, so a regression there
//! is a file-disclosure bug, not a bad request.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use acowork_core::avatar::has_avatar_extension;
use async_trait::async_trait;

use crate::middleware::common::inventory::InventoryRepublish;
use crate::middleware::common::path_guard::{resolve_for_write, resolve_within};
use crate::model::agent::InstalledAgent;
use crate::model::package_assets::{
    avatar_sort_key, clearable, compare_avatar_assets, image_content_type, is_avatar_asset,
    is_plausible_builtin_avatar_id,
};
use crate::service::package_content::{
    AssetDeleted, AssetFreshness, AssetImage, AssetWritten, AvatarAssetEntry, AvatarAssets,
    AvatarPatch, AvatarUpdate, IdentityRefreshed, MAX_UPLOAD_BYTES, PackageContentService,
    PackageError,
};
use crate::state::SharedNodeState;

/// The node's package-content capability.
pub struct NodePackageContentService {
    node: SharedNodeState,
    republish: Arc<dyn InventoryRepublish>,
}

impl NodePackageContentService {
    pub fn new(node: SharedNodeState, republish: Arc<dyn InventoryRepublish>) -> Self {
        Self { node, republish }
    }

    /// Look up the installed instance, cloning it out so the state lock is
    /// released before any filesystem work.
    async fn installed(&self, instance_id: &str) -> Result<InstalledAgent, PackageError> {
        let node = self.node.read().await;
        node.installed_agents
            .get(instance_id)
            .cloned()
            .ok_or_else(|| PackageError::NotInstalled(instance_id.to_string()))
    }

    fn package_dir(info: &InstalledAgent) -> PathBuf {
        PathBuf::from(&info.install_path)
    }

    /// Read an image inside the package. Every failure to read is a 404:
    /// the caller cannot distinguish "no such file" from "not an image".
    fn read_image(
        dir: &Path,
        relative: &str,
        freshness: AssetFreshness,
    ) -> Result<AssetImage, PackageError> {
        let canonical = resolve_within(dir, relative).map_err(PackageError::InvalidPath)?;
        match std::fs::read(&canonical) {
            Ok(bytes) => Ok(AssetImage {
                bytes,
                content_type: image_content_type(&canonical),
                freshness,
            }),
            Err(e) => {
                tracing::warn!(path = %canonical.display(), error = %e, "avatar asset read failed");
                Err(PackageError::NotFound(format!("Failed to read avatar: {e}")))
            }
        }
    }

    fn require_image_extension(relative: &str) -> Result<(), PackageError> {
        if has_avatar_extension(relative) { Ok(()) } else { Err(PackageError::InvalidExtension) }
    }
}

#[async_trait]
impl PackageContentService for NodePackageContentService {
    async fn packaged_avatar(&self, instance_id: &str) -> Result<AssetImage, PackageError> {
        let info = self.installed(instance_id).await?;
        let dir = Self::package_dir(&info);

        // Re-read the manifest per request: the install-table snapshot
        // would hide a publish-flow rewrite until the next restart.
        let declared = std::fs::read_to_string(dir.join("manifest.toml"))
            .ok()
            .and_then(|raw| acowork_core::AgentManifest::from_toml(&raw).ok())
            .and_then(|manifest| manifest.avatar)
            .filter(|a| !a.trim().is_empty())
            .ok_or(PackageError::NoPackagedAvatar)?;

        Self::read_image(&dir, &declared, AssetFreshness::Immutable)
    }

    async fn asset(&self, instance_id: &str, relative: &str) -> Result<AssetImage, PackageError> {
        let info = self.installed(instance_id).await?;
        Self::require_image_extension(relative)?;
        Self::read_image(&Self::package_dir(&info), relative, AssetFreshness::Revalidatable)
    }

    async fn list_avatar_assets(&self, instance_id: &str) -> Result<AvatarAssets, PackageError> {
        let info = self.installed(instance_id).await?;
        let dir = Self::package_dir(&info);

        let mut entries: Vec<(String, Option<u32>)> = Vec::new();
        if let Ok(read_dir) = std::fs::read_dir(dir.join("assets")) {
            for entry in read_dir.flatten() {
                let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                    continue;
                };
                if !is_avatar_asset(&name) {
                    continue;
                }
                entries.push((format!("assets/{name}"), avatar_sort_key(&name)));
            }
        }
        entries.sort_by(|a, b| compare_avatar_assets(a.1, b.1));

        Ok(AvatarAssets {
            instance_id: info.instance_id,
            agent_id: info.agent_id,
            assets: entries
                .into_iter()
                .map(|(relative_path, _)| AvatarAssetEntry { relative_path })
                .collect(),
        })
    }

    async fn set_manifest_avatar(
        &self,
        instance_id: &str,
        patch: AvatarPatch,
    ) -> Result<AvatarUpdate, PackageError> {
        let info = self.installed(instance_id).await?;
        let manifest_path = Self::package_dir(&info).join("manifest.toml");

        let raw = std::fs::read_to_string(&manifest_path)
            .map_err(|e| PackageError::NotFound(format!("manifest.toml not readable: {e}")))?;
        let mut manifest = acowork_core::AgentManifest::from_toml(&raw).map_err(|e| {
            PackageError::Internal(format!("Failed to parse existing manifest.toml: {e}"))
        })?;

        if let Some(value) = clearable(&patch.avatar) {
            manifest.avatar = value;
        }
        if let Some(value) = clearable(&patch.builtin_avatar) {
            if let Some(v) = value.as_deref()
                && !is_plausible_builtin_avatar_id(v)
            {
                return Err(PackageError::InvalidBuiltinAvatar(v.to_string()));
            }
            manifest.builtin_avatar = value;
        }

        let toml = manifest
            .to_toml()
            .map_err(|e| PackageError::Internal(format!("Failed to serialize manifest: {e}")))?;
        std::fs::write(&manifest_path, toml)
            .map_err(|e| PackageError::Internal(format!("Failed to write manifest.toml: {e}")))?;

        // The retained inventory carries the manifest, so a rewrite must
        // refresh it. Best effort: the file write already succeeded, and a
        // failed republish is healed by the next one.
        if let Err(e) = self.republish.republish(instance_id).await {
            tracing::warn!(instance_id = %instance_id, error = %e, "Failed to republish installed info");
        }

        Ok(AvatarUpdate {
            message: "Manifest avatar updated",
            instance_id: info.instance_id,
            agent_id: info.agent_id,
            avatar: manifest.avatar,
            builtin_avatar: manifest.builtin_avatar,
        })
    }

    async fn refresh_identity(&self, instance_id: &str) -> Result<IdentityRefreshed, PackageError> {
        let info = self.installed(instance_id).await?;
        self.republish
            .republish(instance_id)
            .await
            .map_err(PackageError::RepublishFailed)?;
        Ok(IdentityRefreshed {
            message: "Identity republished",
            instance_id: info.instance_id,
        })
    }

    async fn write_asset(
        &self,
        instance_id: &str,
        relative: &str,
        bytes: Vec<u8>,
    ) -> Result<AssetWritten, PackageError> {
        let info = self.installed(instance_id).await?;
        let relative = relative.trim();
        if relative.is_empty() {
            return Err(PackageError::MissingPath);
        }
        // This capability exists for avatar images only; a new use case gets
        // its own operation with its own validation.
        Self::require_image_extension(relative)?;
        if bytes.is_empty() {
            return Err(PackageError::EmptyUpload);
        }
        if bytes.len() > MAX_UPLOAD_BYTES {
            return Err(PackageError::UploadTooLarge);
        }
        let target = resolve_for_write(&Self::package_dir(&info), relative)
            .map_err(PackageError::InvalidPath)?;
        std::fs::write(&target, &bytes).map_err(|e| {
            PackageError::Internal(format!("Failed to write '{}': {e}", target.display()))
        })?;

        Ok(AssetWritten {
            message: "File uploaded",
            instance_id: info.instance_id,
            agent_id: info.agent_id,
            path: relative.to_string(),
            size: bytes.len(),
        })
    }

    async fn delete_asset(
        &self,
        instance_id: &str,
        relative: &str,
    ) -> Result<AssetDeleted, PackageError> {
        let info = self.installed(instance_id).await?;
        Self::require_image_extension(relative)?;
        let target = resolve_within(&Self::package_dir(&info), relative)
            .map_err(PackageError::InvalidPath)?;
        std::fs::remove_file(&target)
            .map_err(|e| PackageError::NotFound(format!("Failed to delete avatar file: {e}")))?;
        Ok(AssetDeleted {
            message: "Avatar file deleted",
            instance_id: info.instance_id,
            agent_id: info.agent_id,
            path: relative.to_string(),
        })
    }
}
