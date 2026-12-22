//! Cloud embedding provider management (catalog + selection + vault keys).
//!
//! Independent from the LLM provider pipeline (`provider_api.rs`) and the
//! local ONNX embedding model pipeline (`embedding_api.rs`). This module
//! handles cloud embedding providers such as 字节火山方舟 / 阿里百炼 /
//! 硅基流动, all of which expose an OpenAI-compatible `/v1/embeddings`
//! endpoint.
//!
//! ## Architecture
//!
//! - **Catalog** (`assets/offline_embedding_providers.json`): read-only,
//!   bundled with the binary. Mirrors the structure of
//!   `offline_providers.json` for LLM providers but with embedding-specific
//!   fields (`dimensions`, `context_length`, `embedding_modalities`).
//!   Loaded once at startup into `ResourceCache.embedding_providers`.
//!
//! - **Active selection** (`data_dir/active_embedding_provider.json`):
//!   user-writable, persisted across restarts. Tracks which provider +
//!   model the user has chosen as the active cloud embedding target.
//!
//! - **API keys** (Vault): stored under `_embedding_{provider_id}` namespace,
//!   keeping them separate from LLM provider keys (`provider/{id}`) and
//!   search keys (`_search_{id}`).
//!
//! ## Endpoints
//!
//! The HTTP surface (`/api/embedding-providers/*`) lives in
//! `adapter/http/embedding_providers.rs`; this module is the data and
//! arbitration underneath it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::Value;

use crate::error::GatewayError;
use crate::http::routes::AppState;
use crate::vault::VaultFacade;
use acowork_core::protocol::{
    ActiveEmbeddingProvider, EmbeddingProviderCatalog, EmbeddingProviderDef,
    UserEmbeddingProviderList,
};

// ── Catalog loader (read-only, bundled with binary) ─────────────────────

/// Load the cloud embedding provider catalog from disk.
///
/// Search order (mirrors `models_api.rs::offline_providers`):
///   1. `$CARGO_MANIFEST_DIR/../../assets/offline_embedding_providers.json` (dev)
///   2. `{exe_dir}/offline_embedding_providers.json`                       (installer)
///   3. `{cwd}/offline_embedding_providers.json`                           (dev convenience)
///
/// Returns an empty catalog if no file is found anywhere — never panics,
/// so the Gateway can still boot even with a broken install.
pub fn load_embedding_provider_catalog() -> EmbeddingProviderCatalog {
    static CATALOG: OnceLock<EmbeddingProviderCatalog> = OnceLock::new();
    CATALOG
        .get_or_init(|| match load_catalog_from_disk() {
            Ok(cat) => {
                tracing::info!(
                    providers = cat.providers.len(),
                    "Loaded embedding provider catalog"
                );
                cat
            }
            Err(e) => {
                tracing::warn!(
                    error = %e,
                    "Failed to load embedding provider catalog, using empty"
                );
                EmbeddingProviderCatalog::default()
            }
        })
        .clone()
}

fn load_catalog_from_disk() -> Result<EmbeddingProviderCatalog, String> {
    for path in build_candidates() {
        if !path.exists() {
            continue;
        }
        let raw =
            std::fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))?;
        let value: Value =
            serde_json::from_str(&raw).map_err(|e| format!("parse {}: {e}", path.display()))?;
        return catalog_from_json(value);
    }
    Err("offline_embedding_providers.json not found in any candidate path".into())
}

fn build_candidates() -> Vec<PathBuf> {
    let mut candidates = Vec::new();

    // 1. Dev / test via cargo
    if let Ok(manifest_dir) = std::env::var("CARGO_MANIFEST_DIR") {
        let p = PathBuf::from(manifest_dir)
            .join("..")
            .join("..")
            .join("assets")
            .join("offline_embedding_providers.json");
        candidates.push(p);
    }

    // 2. Next to the executable (installer-provided)
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join("offline_embedding_providers.json"));
    }

    // 3. Current working directory (dev convenience)
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("offline_embedding_providers.json"));
    }

    candidates
}

/// Parse the JSON catalog into the typed struct.
///
/// The JSON shape matches the existing offline_providers.json "outer map"
/// convention: top-level keys are provider ids.
fn catalog_from_json(value: Value) -> Result<EmbeddingProviderCatalog, String> {
    let obj = value
        .as_object()
        .ok_or_else(|| "root must be a JSON object".to_string())?;

    let mut providers = HashMap::new();
    for (id, raw) in obj {
        let def: EmbeddingProviderDef =
            serde_json::from_value(raw.clone()).map_err(|e| format!("provider '{id}': {e}"))?;
        // Cross-check: def.id must match the outer key
        if def.id != *id {
            return Err(format!(
                "provider outer key '{id}' does not match inner id '{}'",
                def.id
            ));
        }
        // Validate every model has dimensions > 0
        for (model_id, model) in &def.models {
            if model.dimensions == 0 {
                return Err(format!(
                    "provider '{id}' model '{model_id}': dimensions must be > 0"
                ));
            }
        }
        providers.insert(id.clone(), def);
    }

    Ok(EmbeddingProviderCatalog {
        version: 1,
        providers,
    })
}

// ── Active selection persistence ────────────────────────────────────────

fn active_selection_path(data_dir: &Path) -> PathBuf {
    data_dir.join("active_embedding_provider.json")
}

/// Load the active cloud embedding selection from disk.
/// Returns `None` when the file is absent (user has not picked a cloud
/// provider yet — Runtime continues to use the local ONNX service).
pub fn load_active_embedding_provider(data_dir: &Path) -> Option<ActiveEmbeddingProvider> {
    let path = active_selection_path(data_dir);
    match std::fs::read_to_string(&path) {
        Ok(raw) => match serde_json::from_str::<ActiveEmbeddingProvider>(&raw) {
            Ok(active) => Some(active),
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "Failed to parse active_embedding_provider.json, ignoring"
                );
                None
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            tracing::warn!(
                path = %path.display(),
                error = %e,
                "Failed to read active_embedding_provider.json, ignoring"
            );
            None
        }
    }
}

/// Persist the active selection to disk. Atomic write via temp + rename.
pub fn save_active_embedding_provider(
    data_dir: &Path,
    active: &ActiveEmbeddingProvider,
) -> Result<(), GatewayError> {
    std::fs::create_dir_all(data_dir).map_err(|e| {
        GatewayError::Config(format!(
            "Failed to create data dir '{}': {e}",
            data_dir.display()
        ))
    })?;
    let final_path = active_selection_path(data_dir);
    let tmp_path = final_path.with_extension("json.tmp");
    let json = serde_json::to_string_pretty(active).map_err(|e| {
        GatewayError::Config(format!(
            "Failed to serialise active embedding provider: {e}"
        ))
    })?;
    std::fs::write(&tmp_path, json).map_err(|e| {
        GatewayError::Config(format!("Failed to write '{}': {e}", tmp_path.display()))
    })?;
    std::fs::rename(&tmp_path, &final_path).map_err(|e| {
        GatewayError::Config(format!(
            "Failed to rename '{}' -> '{}': {e}",
            tmp_path.display(),
            final_path.display()
        ))
    })?;
    Ok(())
}

/// Clear the active selection by deleting the file. Idempotent.
pub fn clear_active_embedding_provider(data_dir: &Path) -> Result<(), GatewayError> {
    let path = active_selection_path(data_dir);
    if path.exists() {
        std::fs::remove_file(&path).map_err(|e| {
            GatewayError::Config(format!("Failed to delete '{}': {e}", path.display()))
        })?;
    }
    Ok(())
}

// ── User-added provider list ───────────────────────────────────────────
//
// User-added (custom) embedding providers are persisted separately from
// the bundled `offline_embedding_providers.json`. The offline file is
// immutable (read-only, shipped with the binary); the user list is the
// runtime-writable extension point. The list handler merges the two at
// request time — user entries with the same id win (so the user can
// override a bundled provider's `api` if it moves).

fn user_provider_list_path(data_dir: &Path) -> PathBuf {
    data_dir.join("user_embedding_providers.json")
}

/// Load the user-added provider list from disk. Returns an empty list
/// (not an error) when the file is missing — this is the common case
/// before the user adds any custom provider.
pub fn load_user_embedding_providers(data_dir: &Path) -> UserEmbeddingProviderList {
    let path = user_provider_list_path(data_dir);
    match std::fs::read_to_string(&path) {
        Ok(raw) => match serde_json::from_str::<UserEmbeddingProviderList>(&raw) {
            Ok(list) => list,
            Err(e) => {
                tracing::warn!(
                    path = %path.display(),
                    error = %e,
                    "Failed to parse user_embedding_providers.json, ignoring"
                );
                UserEmbeddingProviderList::default()
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => UserEmbeddingProviderList::default(),
        Err(e) => {
            tracing::warn!(
                path = %path.display(),
                error = %e,
                "Failed to read user_embedding_providers.json, ignoring"
            );
            UserEmbeddingProviderList::default()
        }
    }
}

/// Persist the user-added provider list to disk (atomic via tmp+rename).
pub fn save_user_embedding_providers(
    data_dir: &Path,
    list: &UserEmbeddingProviderList,
) -> Result<(), GatewayError> {
    std::fs::create_dir_all(data_dir).map_err(|e| {
        GatewayError::Config(format!(
            "Failed to create data dir '{}': {e}",
            data_dir.display()
        ))
    })?;
    let final_path = user_provider_list_path(data_dir);
    let tmp_path = final_path.with_extension("json.tmp");
    let json = serde_json::to_string_pretty(list).map_err(|e| {
        GatewayError::Config(format!("Failed to serialise user embedding providers: {e}"))
    })?;
    std::fs::write(&tmp_path, json).map_err(|e| {
        GatewayError::Config(format!("Failed to write '{}': {e}", tmp_path.display()))
    })?;
    std::fs::rename(&tmp_path, &final_path).map_err(|e| {
        GatewayError::Config(format!(
            "Failed to rename '{}' -> '{}': {e}",
            tmp_path.display(),
            final_path.display()
        ))
    })?;
    Ok(())
}

/// Merge the offline catalog with the user-added list.
///
/// Order:
/// 1. All offline entries are inserted first (`def.custom = false`).
/// 2. User entries overwrite same-id offline entries (user wins,
///    `def.custom = true`). This lets the user override a bundled
///    provider's `api` when it moves.
/// 3. New user entries are appended.
pub fn merged_embedding_catalog(
    data_dir: &Path,
) -> std::collections::HashMap<String, EmbeddingProviderDef> {
    let offline = load_embedding_provider_catalog();
    let user = load_user_embedding_providers(data_dir);

    let mut out: std::collections::HashMap<String, EmbeddingProviderDef> =
        std::collections::HashMap::with_capacity(offline.providers.len() + user.providers.len());
    for (id, mut def) in offline.providers {
        def.custom = false;
        out.insert(id, def);
    }
    for entry in user.providers {
        let def = EmbeddingProviderDef {
            id: entry.id.clone(),
            name: entry.name,
            api: entry.api,
            protocol: "openai-compatible".to_string(),
            env: Vec::new(),
            doc: None,
            models: entry.models,
            custom: true,
        };
        out.insert(entry.id, def);
    }
    out
}

// ── Effective embedding: the one arbiter ────────────────────────────────
//
// Two things can serve embeddings — the local ONNX sidecar and a cloud
// provider the user selected. Both exist at once by design (the sidecar
// stays warm so switching back is instant), but exactly ONE of them is in
// force, and this module is the only place that decides which. Everything
// outside (MQTT `acowork/global/embedding_models`, `GET /api/embedding-models`)
// publishes the result of [`resolve_effective_embedding`] verbatim, and every
// consumer (Runtime / memory / doc) reads it without arbitrating again.
//
// The rule is a total function of the persisted cloud selection:
//
//   cloud selection present  → cloud, or UNAVAILABLE (missing key / provider
//                              left the catalog) — never a silent swap to local
//   no cloud selection       → local sidecar, or UNAVAILABLE when it is not
//                              serving a model
//
// "Selected but broken" is therefore a state the user can see and fix,
// instead of one that quietly serves from the other backend.

/// Which side of the selection produced an [`EffectiveEmbedding`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmbeddingSource {
    Local,
    Cloud,
}

impl EmbeddingSource {
    /// Wire / JSON spelling. Mirrors [`EmbeddingSource`] in
    /// `acowork.mqtt.v1` and the desktop's `EffectiveEmbedding.source`.
    pub fn as_str(&self) -> &'static str {
        match self {
            EmbeddingSource::Local => "local",
            EmbeddingSource::Cloud => "cloud",
        }
    }
}

/// The resolved embedding backend — everything a consumer needs to POST
/// `/embeddings`.
#[derive(Debug, Clone)]
pub struct EffectiveEmbedding {
    pub source: EmbeddingSource,
    /// OpenAI-compatible base URL without the `/embeddings` suffix.
    pub base_url: String,
    /// Model id for the request body (`""` = the endpoint's default, which
    /// is what the local ONNX sidecar expects).
    pub model_id: String,
    /// Vector width the backend emits (0 = unknown).
    pub dimension: usize,
    /// Decrypted API key; empty for the local sidecar.
    pub api_key: String,
    /// Cloud provider id; `None` for the local sidecar.
    pub provider_id: Option<String>,
}

impl EffectiveEmbedding {
    /// Identity of the backend without its credential — what a consumer
    /// compares to notice that vectors it stored were built by someone else.
    pub fn fingerprint(&self) -> String {
        format!(
            "{}|{}|{}|{}",
            self.source.as_str(),
            self.base_url,
            self.model_id,
            self.dimension
        )
    }
}

/// Outcome of [`resolve_effective_embedding`].
#[derive(Debug, Clone)]
pub enum EffectiveEmbeddingResolution {
    Ready(EffectiveEmbedding),
    /// Nothing is in force. The reason is user-visible ("API key missing"),
    /// not an internal detail, so it rides along to the desktop.
    Unavailable(String),
}

/// The local ONNX sidecar as the Gateway sees it.
#[derive(Debug, Clone)]
pub struct LocalEmbedSidecar {
    /// `http://{advertise_host}:{port}/v1`
    pub endpoint: String,
    pub model_id: String,
    pub dimension: usize,
}

/// Decide which embedding backend is in force. The single arbiter — see the
/// block comment above for the rule.
pub fn resolve_effective_embedding(
    data_dir: &Path,
    vault: &VaultFacade,
    local: Option<LocalEmbedSidecar>,
) -> EffectiveEmbeddingResolution {
    if let Some(active) = load_active_embedding_provider(data_dir) {
        let catalog = merged_embedding_catalog(data_dir);
        let Some(provider) = catalog.get(&active.provider_id) else {
            return EffectiveEmbeddingResolution::Unavailable(format!(
                "Cloud embedding provider '{}' is no longer in the catalog",
                active.provider_id
            ));
        };
        let Some(model) = provider.models.get(&active.model_id) else {
            return EffectiveEmbeddingResolution::Unavailable(format!(
                "Model '{}' is no longer offered by cloud embedding provider '{}'",
                active.model_id, active.provider_id
            ));
        };
        let api_key = match vault.get_embedding_key(&active.provider_id) {
            Ok(k) if !k.is_empty() => k,
            Ok(_) => {
                return EffectiveEmbeddingResolution::Unavailable(format!(
                    "No API key stored for cloud embedding provider '{}'",
                    active.provider_id
                ));
            }
            Err(e) => {
                return EffectiveEmbeddingResolution::Unavailable(format!(
                    "API key for cloud embedding provider '{}' cannot be read: {e}",
                    active.provider_id
                ));
            }
        };
        return EffectiveEmbeddingResolution::Ready(EffectiveEmbedding {
            source: EmbeddingSource::Cloud,
            base_url: provider.api.clone(),
            model_id: active.model_id,
            dimension: model.dimensions as usize,
            api_key,
            provider_id: Some(active.provider_id),
        });
    }

    match local {
        Some(local) => EffectiveEmbeddingResolution::Ready(EffectiveEmbedding {
            source: EmbeddingSource::Local,
            base_url: local.endpoint,
            model_id: local.model_id,
            dimension: local.dimension,
            api_key: String::new(),
            provider_id: None,
        }),
        None => EffectiveEmbeddingResolution::Unavailable(
            "No embedding backend selected and the local embedding service is not serving a model"
                .to_string(),
        ),
    }
}

/// Tell the world the embedding picture changed.
///
/// Every write path that can move [`EffectiveEmbedding`] — selecting a local
/// model, selecting a cloud provider, storing or deleting a provider key,
/// deleting a provider — must end here. Miss one and the consumers keep
/// serving the previous backend until something else happens to republish.
pub(crate) async fn republish_embedding_resources(state: &AppState) {
    if let Some(sig) = state.mqtt_signal.as_ref() {
        sig.republish_resources();
    } else if let Some(trigger) = state.mqtt_publisher_trigger.as_ref() {
        trigger.trigger();
    } else {
        tracing::debug!(
            "no MQTT publisher wired; consumers pick up the new embedding selection \
             on their next retained-topic refresh"
        );
    }
}

pub(crate) fn preview_api_key(key: &str) -> String {
    if key.len() > 6 {
        format!("{}...{}", &key[..3], &key[key.len() - 3..])
    } else {
        "***".to_string()
    }
}

pub(crate) fn truncate(s: &str, max: usize) -> String {
    if s.len() <= max {
        s.to_string()
    } else {
        format!("{}…", &s[..max])
    }
}

// ── Tests ───────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use acowork_core::protocol::{EmbeddingProviderModelDef, UserEmbeddingProviderEntry};

    #[test]
    fn catalog_from_json_accepts_valid_payload() {
        let json = serde_json::json!({
            "volcengine": {
                "id": "volcengine",
                "name": "字节火山方舟",
                "api": "https://ark.cn-beijing.volces.com/api/v3",
                "protocol": "openai-compatible",
                "env": ["ARK_API_KEY"],
                "models": {
                    "doubao-embedding": {
                        "id": "doubao-embedding",
                        "name": "Doubao Embedding",
                        "dimensions": 1024,
                        "context_length": 4096,
                        "embedding_modalities": ["text"]
                    }
                }
            }
        });
        let cat = catalog_from_json(json).expect("parse");
        assert_eq!(cat.providers.len(), 1);
        let p = &cat.providers["volcengine"];
        assert_eq!(p.api, "https://ark.cn-beijing.volces.com/api/v3");
        assert_eq!(p.protocol, "openai-compatible");
        assert_eq!(p.models.len(), 1);
        assert_eq!(p.models["doubao-embedding"].dimensions, 1024);
    }

    #[test]
    fn catalog_from_json_rejects_zero_dimensions() {
        let json = serde_json::json!({
            "p": {
                "id": "p",
                "name": "P",
                "api": "https://example.com/v1",
                "models": {
                    "m": {
                        "id": "m",
                        "name": "M",
                        "dimensions": 0
                    }
                }
            }
        });
        assert!(catalog_from_json(json).is_err());
    }

    #[test]
    fn catalog_from_json_rejects_id_mismatch() {
        let json = serde_json::json!({
            "outer": {
                "id": "inner",
                "name": "X",
                "api": "https://x/v1",
                "models": {
                    "m": {"id": "m", "name": "M", "dimensions": 1}
                }
            }
        });
        assert!(catalog_from_json(json).is_err());
    }

    #[test]
    fn preview_api_key_masks_short_keys() {
        assert_eq!(preview_api_key(""), "***");
        assert_eq!(preview_api_key("abc"), "***");
        assert_eq!(preview_api_key("abcdef"), "***");
        assert_eq!(preview_api_key("abcdefghijk"), "abc...ijk");
    }

    /// The whole point of the single arbiter: a cloud selection wins outright
    /// over a warm local sidecar, and a cloud selection that cannot work is
    /// UNAVAILABLE — never a silent swap to the local model (that silent swap
    /// is what made the settings page claim one backend while another served).
    #[test]
    fn cloud_selection_wins_and_a_broken_one_never_falls_back_to_local() {
        let dir = crate::test_support::unique_temp_dir("effective-embedding");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let data_dir = dir.as_path();
        let local = Some(LocalEmbedSidecar {
            endpoint: "http://127.0.0.1:18080/v1".to_string(),
            model_id: "bge-m3".to_string(),
            dimension: 1024,
        });

        // No cloud selection → the local sidecar is in force.
        let vault_dir = dir.join("vault");
        let mut vault = VaultFacade::new(vault_dir.to_string_lossy().as_ref());
        vault.unlock("pw").unwrap();
        let effective = expect_ready(resolve_effective_embedding(data_dir, &vault, local.clone()));
        assert_eq!(effective.source, EmbeddingSource::Local);
        assert_eq!(effective.model_id, "bge-m3");

        // A cloud provider the user added, with one model.
        let mut models = HashMap::new();
        models.insert(
            "text-embedding-v4".to_string(),
            EmbeddingProviderModelDef {
                id: "text-embedding-v4".to_string(),
                name: "v4".to_string(),
                dimensions: 1536,
                context_length: None,
                embedding_modalities: Vec::new(),
            },
        );
        save_user_embedding_providers(
            data_dir,
            &UserEmbeddingProviderList {
                version: 1,
                providers: vec![UserEmbeddingProviderEntry {
                    id: "custom-loostone".to_string(),
                    name: "loostone".to_string(),
                    api: "http://192.168.5.46:18000/v1".to_string(),
                    models,
                }],
            },
        )
        .unwrap();
        save_active_embedding_provider(
            data_dir,
            &ActiveEmbeddingProvider {
                provider_id: "custom-loostone".to_string(),
                model_id: "text-embedding-v4".to_string(),
                selected_at: "2026-01-01T00:00:00Z".to_string(),
            },
        )
        .unwrap();

        // Selected but keyless: refused, NOT served from the local sidecar.
        assert!(matches!(
            resolve_effective_embedding(data_dir, &vault, local.clone()),
            EffectiveEmbeddingResolution::Unavailable(_)
        ));

        // With the key stored, the cloud model is what is in force — including
        // the model id and width the consumers must send, taken from the
        // catalog rather than from a hand-maintained copy.
        vault
            .store_embedding_key("custom-loostone", "sk-test")
            .unwrap();
        let effective = expect_ready(resolve_effective_embedding(data_dir, &vault, local.clone()));
        assert_eq!(effective.source, EmbeddingSource::Cloud);
        assert_eq!(effective.provider_id.as_deref(), Some("custom-loostone"));
        assert_eq!(effective.model_id, "text-embedding-v4");
        assert_eq!(effective.dimension, 1536);
        assert_eq!(effective.base_url, "http://192.168.5.46:18000/v1");
        assert_eq!(effective.api_key, "sk-test");

        // Clearing the cloud selection hands the job back to the local one.
        clear_active_embedding_provider(data_dir).unwrap();
        let effective = expect_ready(resolve_effective_embedding(data_dir, &vault, local));
        assert_eq!(effective.source, EmbeddingSource::Local);

        let _ = std::fs::remove_dir_all(&dir);
    }

    fn expect_ready(res: EffectiveEmbeddingResolution) -> EffectiveEmbedding {
        match res {
            EffectiveEmbeddingResolution::Ready(e) => e,
            EffectiveEmbeddingResolution::Unavailable(reason) => panic!("unavailable: {reason}"),
        }
    }
}
