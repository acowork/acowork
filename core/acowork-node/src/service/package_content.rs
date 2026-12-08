//! Package content capability (ADR-009 §5, §V-R).
//!
//! The node is the package manager and the only process up in **both**
//! agent states, so it serves the avatar bytes the Desktop renders and the
//! publish wizard's package-content writes. Scope is narrow by design:
//! `manifest.avatar` / `manifest.builtin_avatar` and `assets/avatar*`.
//!
//! The instance's own pick in `workspace/config/agent_config.json` is
//! deliberately NOT written here — that file belongs to the Runtime.

use async_trait::async_trait;
use serde::Serialize;
use thiserror::Error;

/// Upload cap for a package image — avatars are small; anything larger is
/// a misuse, not a package.
pub const MAX_UPLOAD_BYTES: usize = 10 * 1024 * 1024;

/// How long a caller may cache an asset. The packaged avatar is immutable
/// (its path is content-addressed by the publish flow); a user file can be
/// rewritten in place, so it may only be cached briefly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssetFreshness {
    Immutable,
    Revalidatable,
}

/// One image read out of a package.
#[derive(Debug, Clone)]
pub struct AssetImage {
    pub bytes: Vec<u8>,
    pub content_type: &'static str,
    pub freshness: AssetFreshness,
}

/// The package's custom avatar images, with both identities (ADR-073:
/// the route's `{id}` is the instance id, `agent_id` is the package id).
#[derive(Debug, Serialize)]
pub struct AvatarAssets {
    pub instance_id: String,
    pub agent_id: String,
    pub assets: Vec<AvatarAssetEntry>,
}

/// A single avatar asset inside the package.
#[derive(Debug, Clone, Serialize)]
pub struct AvatarAssetEntry {
    pub relative_path: String,
}

/// A manifest avatar patch. `None` = field absent = leave unchanged;
/// `Some("")` = clear.
#[derive(Debug, Default, Clone)]
pub struct AvatarPatch {
    pub avatar: Option<String>,
    pub builtin_avatar: Option<String>,
}

/// What the manifest holds after a patch.
#[derive(Debug, Serialize)]
pub struct AvatarUpdate {
    pub message: &'static str,
    pub instance_id: String,
    pub agent_id: String,
    pub avatar: Option<String>,
    pub builtin_avatar: Option<String>,
}

/// Confirmation of an identity republish.
#[derive(Debug, Serialize)]
pub struct IdentityRefreshed {
    pub message: &'static str,
    pub instance_id: String,
}

/// Confirmation of an asset write.
#[derive(Debug, Serialize)]
pub struct AssetWritten {
    pub message: &'static str,
    pub instance_id: String,
    pub agent_id: String,
    pub path: String,
    pub size: usize,
}

/// Confirmation of an asset delete.
#[derive(Debug, Serialize)]
pub struct AssetDeleted {
    pub message: &'static str,
    pub instance_id: String,
    pub agent_id: String,
    pub path: String,
}

/// Why a package-content operation was refused. The adapter maps each
/// variant to a status; the messages are already user-facing.
#[derive(Debug, Error)]
pub enum PackageError {
    /// This node does not host the instance (ADR-073 key). 404.
    #[error("agent not installed on this node")]
    NotInstalled(String),

    /// The manifest declares no packaged avatar. 404.
    #[error("Agent has no packaged avatar")]
    NoPackagedAvatar,

    /// The requested path is not an allowed image extension. 400.
    #[error("invalid file extension")]
    InvalidExtension,

    /// A path guard refused the target (absolute, escaping, missing). 400.
    #[error("{0}")]
    InvalidPath(String),

    /// The upload carried no `path`. 400.
    #[error("Missing 'path' query parameter")]
    MissingPath,

    /// The uploaded file was zero bytes. 400.
    #[error("Uploaded file is empty")]
    EmptyUpload,

    /// The upload exceeded [`MAX_UPLOAD_BYTES`]. 400.
    #[error("uploaded file exceeds the limit")]
    UploadTooLarge,

    /// `builtin_avatar` is neither `icon-NN` nor 1..=99. 400.
    #[error("Invalid builtin_avatar value '{0}': expected 'icon-NN' or numeric 1-99")]
    InvalidBuiltinAvatar(String),

    /// A read/delete target that is not there. 404.
    #[error("{0}")]
    NotFound(String),

    /// The node could not parse, serialize or write its own file. 500.
    #[error("{0}")]
    Internal(String),

    /// The inventory republish failed — the caller must NOT be told the
    /// sidebar will show the new name. 502.
    #[error("{0}")]
    RepublishFailed(String),
}

#[async_trait]
pub trait PackageContentService: Send + Sync {
    /// The **packaged** avatar, re-read from disk per request so a
    /// publish-flow manifest rewrite is visible immediately.
    async fn packaged_avatar(&self, instance_id: &str) -> Result<AssetImage, PackageError>;

    /// One package image by relative path — works whether or not the agent
    /// is running.
    async fn asset(&self, instance_id: &str, relative: &str) -> Result<AssetImage, PackageError>;

    /// The package's custom avatar images, in picker order.
    async fn list_avatar_assets(&self, instance_id: &str) -> Result<AvatarAssets, PackageError>;

    /// Bake the wizard's avatar selection into `manifest.toml`, then refresh
    /// the retained inventory (best effort — the write already succeeded).
    async fn set_manifest_avatar(
        &self,
        instance_id: &str,
        patch: AvatarPatch,
    ) -> Result<AvatarUpdate, PackageError>;

    /// Rebuild and republish the instance's identity inventory (ADR-124
    /// §4.1). A failed publish is an error, never a success.
    async fn refresh_identity(&self, instance_id: &str) -> Result<IdentityRefreshed, PackageError>;

    /// Write one image into the package.
    async fn write_asset(
        &self,
        instance_id: &str,
        relative: &str,
        bytes: Vec<u8>,
    ) -> Result<AssetWritten, PackageError>;

    /// Remove one image from the package. The user's preference is not this
    /// capability's business — it belongs to the Runtime.
    async fn delete_asset(
        &self,
        instance_id: &str,
        relative: &str,
    ) -> Result<AssetDeleted, PackageError>;
}
