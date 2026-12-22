//! HTTP surface for cloud embedding providers (catalog, selection, vault keys).
//!
//! Split out of `middleware/common/embedding_providers.rs`: these handlers are
//! adapter work — the catalog, the selection record and the arbiter they call
//! stay in the service layer. Living here is also what lets a cloud verdict
//! release the local ONNX session without `middleware/common` reaching into
//! `middleware/domain`.

use std::path::{Path, PathBuf};

use axum::{
    Json, Router,
    extract::{Path as AxumPath, State},
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::http::routes::{ApiError, AppState};
use crate::service::embedding_providers::*;
use crate::service::vault::VaultFacade;
use acowork_core::protocol::{
    ActiveEmbeddingProvider, EmbeddingProviderModelDef, UserEmbeddingProviderEntry,
};

// ── REST types ──────────────────────────────────────────────────────────

/// GET /api/embedding-providers response.
#[derive(Debug, Serialize)]
pub struct EmbeddingProvidersResponse {
    /// All known cloud embedding providers (catalog)
    pub providers: Vec<EmbeddingProviderView>,
    /// Currently-active cloud selection, if any.
    /// `None` means Runtime uses the local ONNX service.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<ActiveEmbeddingProviderView>,
}

/// Per-provider view in the list endpoint.
#[derive(Debug, Serialize)]
pub struct EmbeddingProviderView {
    pub id: String,
    pub name: String,
    pub api: String,
    pub protocol: String,
    pub env: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    pub models: Vec<EmbeddingProviderModelView>,
    /// Masked preview of the stored API key, or `None` if no key configured.
    /// Use the explicit endpoints below to write / delete the key.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_preview: Option<String>,
    /// Whether an API key is currently stored in Vault.
    pub has_api_key: bool,
    /// True for user-added providers (persisted in `user_embedding_providers.json`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub custom: bool,
}

#[derive(Debug, Serialize)]
pub struct EmbeddingProviderModelView {
    pub id: String,
    pub name: String,
    pub dimensions: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_length: Option<u32>,
    pub embedding_modalities: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct ActiveEmbeddingProviderView {
    pub provider_id: String,
    pub model_id: String,
    pub dimension: u32,
    pub base_url: String,
    pub has_api_key: bool,
    pub selected_at: String,
}

impl ActiveEmbeddingProviderView {
    /// Project the persisted record for the API. `dimension` / `base_url` /
    /// `has_api_key` are resolved from the catalog and the Vault here — the
    /// record itself stores only the user's choice (see
    /// [`ActiveEmbeddingProvider`]). A selection whose provider or model has
    /// left the catalog projects as empty strings rather than erroring: the
    /// resolver is what reports it as unavailable.
    fn project(active: ActiveEmbeddingProvider, data_dir: &Path, vault: &VaultFacade) -> Self {
        let catalog = merged_embedding_catalog(data_dir);
        let provider = catalog.get(&active.provider_id);
        let model = provider.and_then(|p| p.models.get(&active.model_id));
        Self {
            dimension: model.map(|m| m.dimensions).unwrap_or(0),
            base_url: provider.map(|p| p.api.clone()).unwrap_or_default(),
            has_api_key: vault.has_embedding_key(&active.provider_id),
            provider_id: active.provider_id,
            model_id: active.model_id,
            selected_at: active.selected_at,
        }
    }
}

#[derive(Debug, Deserialize)]
pub struct SelectEmbeddingModelRequest {
    /// Model id within the provider (must match a model in the catalog)
    pub model_id: String,
}

#[derive(Debug, Serialize)]
pub struct SelectEmbeddingModelResponse {
    pub provider_id: String,
    pub model_id: String,
    pub dimension: u32,
    pub base_url: String,
    pub has_api_key: bool,
    pub status: String,
    pub message: String,
}

#[derive(Debug, Deserialize)]
pub struct SetEmbeddingKeyRequest {
    /// API key to encrypt and store in Vault
    pub api_key: String,
}

#[derive(Debug, Serialize)]
pub struct EmbeddingKeyResponse {
    pub provider_id: String,
    pub has_api_key: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_preview: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct EmbeddingTestResponse {
    pub provider_id: String,
    pub model_id: String,
    pub ok: bool,
    pub dimension: Option<u32>,
    pub message: String,
}

/// POST /api/embedding-providers — add a user-defined cloud embedding provider.
///
/// Persists to `data_dir/user_embedding_providers.json`. The `id` MUST be
/// unique and MUST NOT collide with a bundled catalog id (use PUT on
/// `/api/embedding-providers/{id}/api-key` for bundled providers).
#[derive(Debug, Deserialize)]
pub struct AddEmbeddingProviderRequest {
    /// Stable provider id (e.g. "custom-my-proxy").
    pub id: String,
    /// Human-readable display name.
    pub name: String,
    /// OpenAI-compatible base URL (e.g. "https://api.example.com/v1").
    pub api: String,
    /// Models offered by this provider, keyed by model id. Each model
    /// MUST have `dimensions > 0`. The map key MUST match each model's
    /// inner `id` field (enforced in the handler).
    pub models: std::collections::HashMap<String, EmbeddingProviderModelDef>,
    /// Optional API key to store in Vault at the same time. If absent
    /// or empty, the user must POST to `/api/embedding-providers/{id}/api-key`
    /// later before this provider can be used.
    #[serde(default)]
    pub api_key: Option<String>,
}

/// PUT /api/embedding-providers/{id} — update a user-added cloud embedding provider.
///
/// All fields are optional; only the ones present in the request body
/// are applied. Refuses to update a bundled (offline) provider — those
/// are read-only.
#[derive(Debug, Deserialize)]
pub struct UpdateEmbeddingProviderRequest {
    /// New display name.
    #[serde(default)]
    pub name: Option<String>,
    /// New OpenAI-compatible base URL.
    #[serde(default)]
    pub api: Option<String>,
    /// New model set (replaces the entire set if present).
    #[serde(default)]
    pub models: Option<std::collections::HashMap<String, EmbeddingProviderModelDef>>,
}

/// Generic response for add / update / delete embedding provider.
#[derive(Debug, Serialize)]
pub struct EmbeddingProviderResponse {
    pub id: String,
    pub name: String,
    pub api: String,
    pub custom: bool,
    pub models: Vec<String>,
    pub message: String,
}

// ── Router ──────────────────────────────────────────────────────────────

/// Build the `/api/embedding-providers/*` router.
pub fn embedding_providers_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/embedding-providers",
            get(list_embedding_providers).post(add_embedding_provider),
        )
        .route(
            "/api/embedding-providers/{id}",
            put(update_embedding_provider).delete(delete_embedding_provider),
        )
        .route(
            "/api/embedding-providers/{id}/select",
            post(select_embedding_model),
        )
        .route(
            "/api/embedding-providers/{id}/api-key",
            post(set_embedding_api_key).delete(delete_embedding_api_key),
        )
        .route(
            "/api/embedding-providers/{id}/test",
            post(test_embedding_provider),
        )
}

// ── Handlers ────────────────────────────────────────────────────────────

/// GET /api/embedding-providers
///
/// Returns the full catalog (offline + user-merged) plus the active
/// selection (if any). Vault keys are reported only as masked previews.
pub async fn list_embedding_providers(State(state): State<AppState>) -> impl IntoResponse {
    let gw = state.gateway_state.read().await;
    let data_dir = gw
        .config
        .as_ref()
        .map(|c| c.data_dir.clone())
        .unwrap_or_default();

    let active_view = load_active_embedding_provider(Path::new(&data_dir))
        .map(|a| ActiveEmbeddingProviderView::project(a, Path::new(&data_dir), &gw.vault));

    let catalog = merged_embedding_catalog(Path::new(&data_dir));
    let providers: Vec<EmbeddingProviderView> = catalog
        .values()
        .map(|def| {
            let has_api_key = gw.vault.has_embedding_key(&def.id);
            let key_preview = if has_api_key {
                gw.vault.list_embedding_keys().ok().and_then(|keys| {
                    keys.iter()
                        .find(|k| k.provider == def.id)
                        .map(|k| k.key_preview.clone())
                })
            } else {
                None
            };
            EmbeddingProviderView {
                id: def.id.clone(),
                name: def.name.clone(),
                api: def.api.clone(),
                protocol: def.protocol.clone(),
                env: def.env.clone(),
                doc: def.doc.clone(),
                models: def
                    .models
                    .values()
                    .map(|m| EmbeddingProviderModelView {
                        id: m.id.clone(),
                        name: m.name.clone(),
                        dimensions: m.dimensions,
                        context_length: m.context_length,
                        embedding_modalities: m.embedding_modalities.clone(),
                    })
                    .collect(),
                key_preview,
                has_api_key,
                custom: def.custom,
            }
        })
        .collect();
    drop(gw);

    Json(EmbeddingProvidersResponse {
        providers,
        active: active_view,
    })
}

/// POST /api/embedding-providers/{id}/select
///
/// Validates the provider + model exist in the catalog AND that an API key
/// is already stored, then persists the selection. The key check is a
/// boundary invariant, not a convenience: a selection persisted without a
/// key would read as "cloud is in force" while nothing can serve from it —
/// the impossible state that used to be papered over by silently falling
/// back to the local sidecar inside every consumer.
pub async fn select_embedding_model(
    State(state): State<AppState>,
    AxumPath((id,)): AxumPath<(String,)>,
    Json(req): Json<SelectEmbeddingModelRequest>,
) -> Response {
    let gw = state.gateway_state.read().await;
    let data_dir = match gw.config.as_ref() {
        Some(c) => c.data_dir.clone(),
        None => {
            return ApiError::internal("Gateway config not initialized").into_response();
        }
    };
    let has_api_key = gw.vault.has_embedding_key(&id);
    drop(gw);

    let catalog = merged_embedding_catalog(Path::new(&data_dir));
    let provider = match catalog.get(&id) {
        Some(p) => p,
        None => {
            return ApiError::not_found(&format!("Unknown embedding provider '{id}'"))
                .into_response();
        }
    };
    let model = match provider.models.get(&req.model_id) {
        Some(m) => m,
        None => {
            return ApiError::not_found(&format!(
                "Unknown model '{}' for provider '{id}'",
                req.model_id
            ))
            .into_response();
        }
    };

    if !has_api_key {
        return ApiError::bad_request(&format!(
            "No API key stored for embedding provider '{id}'. \
             POST /api/embedding-providers/{id}/api-key before selecting it."
        ))
        .into_response();
    }

    let active = ActiveEmbeddingProvider {
        provider_id: id.clone(),
        model_id: req.model_id.clone(),
        selected_at: Utc::now().to_rfc3339(),
    };

    if let Err(e) = save_active_embedding_provider(std::path::Path::new(&data_dir), &active) {
        return ApiError::internal(&format!("Failed to persist active embedding provider: {e}"))
            .into_response();
    }

    push_embedding_selection(&state).await;

    Json(SelectEmbeddingModelResponse {
        provider_id: id,
        model_id: req.model_id,
        dimension: model.dimensions,
        base_url: provider.api.clone(),
        has_api_key,
        status: "selected".into(),
        message: format!(
            "Selected cloud embedding model. Note: the embedding service will pick up the \
             new provider on its next config refresh; existing memory stores with a different \
             dimension ({model_dim}) will need migration via /api/embedding-models/start-migration.",
            model_dim = model.dimensions
        ),
    })
    .into_response()
}

/// POST /api/embedding-providers/{id}/api-key
///
/// Encrypts and stores the API key in Vault under `_embedding_{id}`. A cloud
/// selection that was waiting for exactly this key becomes usable, so the
/// effective embedding changes here too — hence the republish.
pub async fn set_embedding_api_key(
    State(state): State<AppState>,
    AxumPath((id,)): AxumPath<(String,)>,
    Json(req): Json<SetEmbeddingKeyRequest>,
) -> Response {
    let gw = state.gateway_state.read().await;
    let data_dir = match gw.config.as_ref() {
        Some(c) => c.data_dir.clone(),
        None => return ApiError::internal("Gateway config not initialized").into_response(),
    };
    drop(gw);

    let catalog = merged_embedding_catalog(Path::new(&data_dir));
    if !catalog.contains_key(&id) {
        return ApiError::not_found(&format!("Unknown embedding provider '{id}'")).into_response();
    }
    if req.api_key.trim().is_empty() {
        return ApiError::bad_request("api_key must not be empty").into_response();
    }

    let mut gw = state.gateway_state.write().await;
    if let Err(e) = gw.vault.store_embedding_key(&id, &req.api_key) {
        return ApiError::internal(&format!("Failed to store embedding key: {e}")).into_response();
    }

    drop(gw);

    push_embedding_selection(&state).await;

    let preview = preview_api_key(&req.api_key);
    Json(EmbeddingKeyResponse {
        provider_id: id,
        has_api_key: true,
        key_preview: Some(preview),
    })
    .into_response()
}

/// DELETE /api/embedding-providers/{id}/api-key
pub async fn delete_embedding_api_key(
    State(state): State<AppState>,
    AxumPath((id,)): AxumPath<(String,)>,
) -> Response {
    let mut gw = state.gateway_state.write().await;
    if let Err(e) = gw.vault.remove_embedding_key(&id) {
        return ApiError::internal(&format!("Failed to remove embedding key: {e}")).into_response();
    }

    drop(gw);

    // The selection is deliberately left in place: deleting a key is
    // credential maintenance, not "switch back to local". The resolver now
    // reports the selection as unavailable and the desktop shows the missing
    // key until a new one is stored.
    push_embedding_selection(&state).await;

    Json(EmbeddingKeyResponse {
        provider_id: id,
        has_api_key: false,
        key_preview: None,
    })
    .into_response()
}

/// POST /api/embedding-providers/{id}/test
///
/// Sends a single short embedding request to verify connectivity +
/// credentials + dimension. Does NOT mutate any persisted state.
pub async fn test_embedding_provider(
    State(state): State<AppState>,
    AxumPath((id,)): AxumPath<(String,)>,
) -> Response {
    let gw = state.gateway_state.read().await;
    let data_dir = match gw.config.as_ref() {
        Some(c) => PathBuf::from(&c.data_dir),
        None => {
            return ApiError::internal("Gateway config not initialized").into_response();
        }
    };
    let api_key = gw.vault.get_embedding_key(&id).ok();
    drop(gw);

    let catalog = merged_embedding_catalog(&data_dir);
    let provider = match catalog.get(&id) {
        Some(p) => p,
        None => {
            return ApiError::not_found(&format!("Unknown embedding provider '{id}'"))
                .into_response();
        }
    };

    // Determine which model to test against:
    //   - if there is an active selection matching this provider, use that model
    //   - otherwise, use the first model in the catalog
    let (model_id, expected_dim) = match load_active_embedding_provider(&data_dir) {
        Some(active) if active.provider_id == id => match provider.models.get(&active.model_id) {
            Some(m) => (m.id.clone(), m.dimensions),
            None => {
                return ApiError::bad_request(&format!(
                    "Selected model '{}' is no longer offered by provider '{id}'",
                    active.model_id
                ))
                .into_response();
            }
        },
        _ => {
            let first = match provider.models.values().next() {
                Some(m) => m,
                None => {
                    return ApiError::internal(&format!("Provider '{id}' has no models"))
                        .into_response();
                }
            };
            (first.id.clone(), first.dimensions)
        }
    };

    let key = match api_key {
        Some(k) => k,
        None => {
            return ApiError::bad_request(&format!(
                "No API key configured for embedding provider '{id}'. \
                 POST one via /api/embedding-providers/{id}/api-key first."
            ))
            .into_response();
        }
    };

    let url = format!("{}/embeddings", provider.api.trim_end_matches('/'));
    let body = serde_json::json!({
        "model": model_id,
        "input": "ping",
    });

    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(15))
        .build()
    {
        Ok(c) => c,
        Err(e) => {
            return ApiError::internal(&format!("Failed to build HTTP client: {e}"))
                .into_response();
        }
    };

    let resp = match client.post(&url).bearer_auth(&key).json(&body).send().await {
        Ok(r) => r,
        Err(e) => {
            return ApiError::internal(&format!("Request to {url} failed: {e}")).into_response();
        }
    };

    let status = resp.status();
    let text = match resp.text().await {
        Ok(t) => t,
        Err(e) => {
            return ApiError::internal(&format!("Failed to read response body: {e}"))
                .into_response();
        }
    };

    if !status.is_success() {
        return Json(EmbeddingTestResponse {
            provider_id: id,
            model_id,
            ok: false,
            dimension: None,
            message: format!("HTTP {}: {}", status.as_u16(), truncate(&text, 200)),
        })
        .into_response();
    }

    let parsed: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            return ApiError::internal(&format!("Invalid JSON response: {e}")).into_response();
        }
    };

    // Extract dimension from response: data[0].embedding.length
    let dim = parsed
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|arr| arr.first())
        .and_then(|first| first.get("embedding"))
        .and_then(|e| e.as_array())
        .map(|arr| arr.len() as u32);

    let dim_matches = dim == Some(expected_dim);
    Json(EmbeddingTestResponse {
        provider_id: id,
        model_id,
        ok: dim_matches,
        dimension: dim,
        message: if dim_matches {
            format!(
                "OK — returned {dim} dims as expected.",
                dim = dim.unwrap_or(0)
            )
        } else {
            format!(
                "Dimension mismatch: expected {expected_dim}, got {actual:?}",
                actual = dim
            )
        },
    })
    .into_response()
}

// ── User-defined provider CRUD ─────────────────────────────────────────

/// POST /api/embedding-providers — add a user-defined cloud embedding provider.
///
/// The request body MUST satisfy:
/// - `id` non-empty AND unique (no clash with bundled catalog entries
///   or already-saved user entries)
/// - `name` non-empty
/// - `api` non-empty AND `http(s)://`-prefixed
/// - `models` non-empty, every model `dimensions > 0`, and each map key
///   matches the inner `id` field
/// - `api_key` (optional) — if present and non-empty, stored in Vault
///
/// On success: persists the user list, optionally writes the Vault key,
/// and triggers MQTT republish so the broker picks up the new provider.
pub async fn add_embedding_provider(
    State(state): State<AppState>,
    Json(req): Json<AddEmbeddingProviderRequest>,
) -> Response {
    // ── Field validation ─────────────────────────────────────────────
    if req.id.trim().is_empty() {
        return ApiError::bad_request("id must not be empty").into_response();
    }
    if req.name.trim().is_empty() {
        return ApiError::bad_request("name must not be empty").into_response();
    }
    if req.api.trim().is_empty()
        || !(req.api.starts_with("http://") || req.api.starts_with("https://"))
    {
        return ApiError::bad_request("api must be a non-empty http(s) URL").into_response();
    }
    if req.models.is_empty() {
        return ApiError::bad_request("models must contain at least one entry").into_response();
    }
    for (map_key, model) in &req.models {
        if model.id != *map_key {
            return ApiError::bad_request(&format!(
                "model map key '{map_key}' does not match inner id '{}'",
                model.id
            ))
            .into_response();
        }
        if model.dimensions == 0 {
            return ApiError::bad_request(&format!("model '{map_key}' must have dimensions > 0"))
                .into_response();
        }
    }

    let gw = state.gateway_state.read().await;
    let data_dir = match gw.config.as_ref() {
        Some(c) => c.data_dir.clone(),
        None => return ApiError::internal("Gateway config not initialized").into_response(),
    };
    drop(gw);

    // Reject collisions with bundled catalog ids — bundled providers
    // are read-only here; users wanting to override them should edit
    // the bundled data, not layer a duplicate.
    let offline = load_embedding_provider_catalog();
    if offline.providers.contains_key(&req.id) {
        return ApiError::conflict(&format!(
            "Provider id '{}' is reserved by a bundled catalog entry; \
             choose a different id (e.g. 'custom-{req_id}')",
            req.id,
            req_id = req.id
        ))
        .into_response();
    }

    let mut list = load_user_embedding_providers(Path::new(&data_dir));
    if list.providers.iter().any(|p| p.id == req.id) {
        return ApiError::conflict(&format!("User-added provider '{}' already exists", req.id))
            .into_response();
    }

    // ── Persist user list ───────────────────────────────────────────
    list.providers.push(UserEmbeddingProviderEntry {
        id: req.id.clone(),
        name: req.name.clone(),
        api: req.api.clone(),
        models: req.models.clone(),
    });
    list.version = list.version.wrapping_add(1);

    if let Err(e) = save_user_embedding_providers(Path::new(&data_dir), &list) {
        return ApiError::internal(&format!(
            "Failed to persist user_embedding_providers.json: {e}"
        ))
        .into_response();
    }

    // ── Optional API key ────────────────────────────────────────────
    let has_api_key = if let Some(ref key) = req.api_key
        && !key.trim().is_empty()
    {
        let mut gw = state.gateway_state.write().await;
        if let Err(e) = gw.vault.store_embedding_key(&req.id, key) {
            return ApiError::internal(&format!(
                "Failed to store embedding key for '{}': {e}",
                req.id
            ))
            .into_response();
        }
        true
    } else {
        false
    };

    // ── Trigger MQTT republish so the broker sees the new provider on
    //    next config refresh. Runtime reads the merged catalog via
    //    `acowork/global/embedding_models` retained topic.
    push_embedding_selection(&state).await;

    let _ = has_api_key; // currently unused in response, kept for future has_api_key surfacing

    Json(EmbeddingProviderResponse {
        id: req.id,
        name: req.name,
        api: req.api,
        custom: true,
        models: req.models.keys().cloned().collect(),
        message: "Custom cloud embedding provider added".into(),
    })
    .into_response()
}

/// PUT /api/embedding-providers/{id} — update a user-added cloud embedding provider.
///
/// All fields are optional; only the ones present in the request body
/// are applied. Refuses to update a bundled (offline) provider — those
/// are immutable here.
pub async fn update_embedding_provider(
    State(state): State<AppState>,
    AxumPath((id,)): AxumPath<(String,)>,
    Json(req): Json<UpdateEmbeddingProviderRequest>,
) -> Response {
    // ── Field validation ─────────────────────────────────────────────
    if let Some(ref url) = req.api
        && !url.trim().is_empty()
        && !url.starts_with("http://")
        && !url.starts_with("https://")
    {
        return ApiError::bad_request("api must start with http:// or https://").into_response();
    }
    if let Some(ref name) = req.name
        && name.trim().is_empty()
    {
        return ApiError::bad_request("name must not be empty").into_response();
    }
    if let Some(ref models) = req.models {
        if models.is_empty() {
            return ApiError::bad_request("models must contain at least one entry").into_response();
        }
        for (map_key, model) in models {
            if model.id != *map_key {
                return ApiError::bad_request(&format!(
                    "model map key '{map_key}' does not match inner id '{}'",
                    model.id
                ))
                .into_response();
            }
            if model.dimensions == 0 {
                return ApiError::bad_request(&format!(
                    "model '{map_key}' must have dimensions > 0"
                ))
                .into_response();
            }
        }
    }

    let gw = state.gateway_state.read().await;
    let data_dir = match gw.config.as_ref() {
        Some(c) => c.data_dir.clone(),
        None => return ApiError::internal("Gateway config not initialized").into_response(),
    };
    drop(gw);

    let mut list = load_user_embedding_providers(Path::new(&data_dir));
    let entry = match list.providers.iter_mut().find(|p| p.id == id) {
        Some(e) => e,
        None => {
            return ApiError::not_found(&format!(
                "User-added provider '{id}' not found; only user-added providers can be updated"
            ))
            .into_response();
        }
    };

    if let Some(ref name) = req.name {
        entry.name = name.clone();
    }
    if let Some(ref api) = req.api {
        entry.api = api.clone();
    }
    if let Some(ref models) = req.models {
        entry.models = models.clone();
    }
    let snapshot_name = entry.name.clone();
    let snapshot_api = entry.api.clone();
    let snapshot_models: Vec<String> = entry.models.keys().cloned().collect();

    list.version = list.version.wrapping_add(1);
    if let Err(e) = save_user_embedding_providers(Path::new(&data_dir), &list) {
        return ApiError::internal(&format!(
            "Failed to persist user_embedding_providers.json: {e}"
        ))
        .into_response();
    }

    // Trigger MQTT republish.
    push_embedding_selection(&state).await;

    Json(EmbeddingProviderResponse {
        id,
        name: snapshot_name,
        api: snapshot_api,
        custom: true,
        models: snapshot_models,
        message: "Custom cloud embedding provider updated".into(),
    })
    .into_response()
}

/// DELETE /api/embedding-providers/{id} — delete a user-added cloud embedding provider.
///
/// Refuses to delete a bundled (offline) provider. Also:
/// - removes the Vault-stored API key for this provider (if any)
/// - clears the active selection if it pointed at the deleted provider
pub async fn delete_embedding_provider(
    State(state): State<AppState>,
    AxumPath((id,)): AxumPath<(String,)>,
) -> Response {
    let gw = state.gateway_state.read().await;
    let data_dir = match gw.config.as_ref() {
        Some(c) => c.data_dir.clone(),
        None => return ApiError::internal("Gateway config not initialized").into_response(),
    };
    drop(gw);

    let mut list = load_user_embedding_providers(Path::new(&data_dir));
    let original_len = list.providers.len();
    list.providers.retain(|p| p.id != id);
    if list.providers.len() == original_len {
        return ApiError::not_found(&format!(
            "User-added provider '{id}' not found; only user-added providers can be deleted"
        ))
        .into_response();
    }
    list.version = list.version.wrapping_add(1);

    if let Err(e) = save_user_embedding_providers(Path::new(&data_dir), &list) {
        return ApiError::internal(&format!(
            "Failed to persist user_embedding_providers.json: {e}"
        ))
        .into_response();
    }

    // Best-effort cleanup of related state.
    {
        let mut gw = state.gateway_state.write().await;
        let _ = gw.vault.remove_embedding_key(&id);
    }
    if let Some(active) = load_active_embedding_provider(Path::new(&data_dir))
        && active.provider_id == id
        && let Err(e) = clear_active_embedding_provider(Path::new(&data_dir))
    {
        tracing::warn!(
            error = %e,
            provider_id = %id,
            "Failed to clear active embedding selection after deleting provider"
        );
    }

    // Trigger MQTT republish.
    push_embedding_selection(&state).await;

    Json(EmbeddingProviderResponse {
        id,
        name: String::new(),
        api: String::new(),
        custom: true,
        models: Vec::new(),
        message: "Custom cloud embedding provider deleted".into(),
    })
    .into_response()
}

// ── Helpers ─────────────────────────────────────────────────────────────


/// A cloud selection means the local sidecar is NOT the backend — the arbiter
/// never falls back to it — so the ONNX session it still holds is dead weight
/// (a couple of GB nothing will read until the user switches back). Release
/// it. Switching back to a local model reloads one on demand, so this is
/// lossless.
async fn release_local_embed_model_if_cloud(state: &AppState) {
    let (port, data_dir) = {
        let gw = state.gateway_state.read().await;
        let Some(port) = gw.embed_process.as_ref().map(|e| e.port) else {
            return;
        };
        let Some(data_dir) = gw.config.as_ref().map(|c| c.data_dir.clone()) else {
            return;
        };
        (port, data_dir)
    };
    if load_active_embedding_provider(Path::new(&data_dir)).is_none() {
        return;
    }
    match crate::service::lifecycle::embed::unload_embed_model(port).await {
        Ok(true) => {
            // The sidecar serves nothing now — clear the gateway's own record
            // of it, or every surface keeps claiming a loaded local model.
            let mut gw = state.gateway_state.write().await;
            if let Some(eps) = gw.embed_process.as_mut() {
                eps.active_model_id = None;
                eps.active_dimension = None;
            }
            tracing::info!(
                port,
                "Released the local embedding model — a cloud provider is in force"
            );
        }
        Ok(false) => {}
        Err(e) => tracing::warn!(
            error = %e,
            "Failed to release the local embedding model while a cloud provider is in force"
        ),
    }
}

/// Push the embedding picture out after a write path, then let go of the
/// local model if a cloud provider is what the arbiter now reports.
pub(crate) async fn push_embedding_selection(state: &AppState) {
    // Release first: the published payload must describe the state *after*
    // the local model is gone, or a later payload that starts carrying the
    // sidecar's record would publish a model that is no longer loaded.
    release_local_embed_model_if_cloud(state).await;
    crate::service::embedding_providers::republish_embedding_resources(state).await;
}
