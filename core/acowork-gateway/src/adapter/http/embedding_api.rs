//! HTTP API for embedding model management.
//!
//! Endpoints:
//! - GET /api/embedding-models — list available models with status
//! - POST /api/embedding-models/{id}/download — trigger model download
//! - POST /api/embedding-models/{id}/select — switch active model
//! - GET /api/embedding-models/{id}/status — get model download/load status
//! - DELETE /api/embedding-models/{id} — delete downloaded model files

use axum::{
    Json, Router,
    body::to_bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    routing::{delete, get, post},
};
use futures_util::future::join_all;
use serde::{Deserialize, Serialize};

use crate::http::routes::AppState;
use crate::service::lifecycle::embed;

// ── Response types ─────────────────────────────────────────────────────

/// Model entry with status for the listing endpoint.
#[derive(Debug, Serialize)]
pub struct EmbeddingModelWithStatus {
    /// Model ID.
    pub id: String,
    /// Display name.
    pub name: String,
    /// Human-readable description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Embedding vector dimension.
    pub dimension: usize,
    /// Maximum input tokens.
    pub max_tokens: usize,
    /// Download size in MB.
    pub size_mb: u64,
    /// Supported languages.
    pub languages: Vec<String>,
    /// Pooling strategy.
    pub pooling_strategy: String,
    /// Whether this model is recommended.
    pub recommended: bool,
    /// Whether this model is currently loaded.
    pub loaded: bool,
    /// Download status: "not_downloaded", "downloaded", "loaded".
    pub status: String,
    /// Available ONNX variants (e.g., {"fp32": "onnx/model.onnx", "fp16": "onnx/model_fp16.onnx"}).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub onnx_variants: Option<std::collections::HashMap<String, String>>,
}

/// Response for GET /api/embedding-models.
#[derive(Debug, Serialize)]
pub struct EmbeddingModelsResponse {
    /// List of models with their status (the local ONNX catalog).
    pub models: Vec<EmbeddingModelWithStatus>,
    /// The local model the ONNX sidecar currently has loaded. This is the
    /// sidecar's own state, NOT "the model in use" — read [`Self::effective`]
    /// for that.
    pub active_model_id: Option<String>,
    /// Whether the embedding service is running.
    pub service_running: bool,
    /// The embedding backend actually in force (local or cloud), resolved by
    /// the Gateway's single arbiter. `None` means nothing is in force.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effective: Option<EffectiveEmbeddingView>,
    /// Why [`Self::effective`] is `None`. Empty when a backend is in force.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub unavailable_reason: String,
}

/// The embedding backend in force, as the desktop renders it.
#[derive(Debug, Serialize)]
pub struct EffectiveEmbeddingView {
    /// "local" | "cloud"
    pub source: String,
    /// Cloud provider id; absent for the local sidecar.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub provider_id: Option<String>,
    pub model_id: String,
    pub dimension: usize,
    pub base_url: String,
}

/// Response for model download/select actions.
#[derive(Debug, Serialize)]
pub struct EmbeddingModelActionResponse {
    pub model_id: String,
    pub status: String,
    pub message: String,
}

/// Request for model download.
#[derive(Debug, Deserialize)]
pub struct DownloadModelRequest {
    /// ONNX variant to download (fp32, fp16, int8). Defaults to server config.
    pub variant: Option<String>,
}

/// Request for adding a user-defined LOCAL ONNX model.
///
/// Mirrors the fields of one `embedding_models.json` entry that the embed
/// service actually needs to download + load a model: where the files live
/// on HuggingFace, how many dimensions they produce, and which pooling the
/// ONNX graph expects. `onnx_variants` is deliberately absent — a custom
/// entry has exactly one graph, so `onnx_file` is used for every variant
/// (see `ModelRegistry::resolve_variant`).
#[derive(Debug, Deserialize)]
pub struct AddEmbeddingModelRequest {
    /// Model id, also the on-disk model directory name under `models_dir`.
    pub id: String,
    /// Display name shown in the harness list.
    pub name: String,
    /// Optional one-line description.
    #[serde(default)]
    pub description: Option<String>,
    /// Embedding vector dimension the graph emits.
    pub dimension: usize,
    /// Maximum input tokens. Defaults to 512.
    #[serde(default)]
    pub max_tokens: Option<usize>,
    /// Supported language codes (free-form, display only).
    #[serde(default)]
    pub languages: Vec<String>,
    /// HuggingFace repository, `owner/name` (e.g. `Xenova/bge-small-zh-v1.5`).
    pub hf_repo: String,
    /// Pooling the graph needs. Defaults to `cls`.
    #[serde(default)]
    pub pooling_strategy: acowork_core::protocol::PoolingStrategy,
    /// Output shape of the graph. Defaults to `hidden_states`.
    #[serde(default)]
    pub onnx_output_kind: acowork_core::protocol::OnnxOutputKind,
    /// Path of the ONNX graph inside the HF repo. Defaults to `onnx/model.onnx`.
    #[serde(default)]
    pub onnx_file: Option<String>,
    /// Path of the tokenizer inside the HF repo. Defaults to `tokenizer.json`.
    #[serde(default)]
    pub tokenizer_file: Option<String>,
}

/// Request for model selection.
#[derive(Debug, Deserialize)]
pub struct SelectModelRequest {
    /// Whether to force selection even when the new model has a different
    /// dimension than the current one (which would require embedding rebuild).
    /// If false and dimensions differ, the request is rejected with a
    /// dimension_mismatch status.
    #[serde(default)]
    pub force: bool,
}

/// Agent info returned when dimension change requires migration.
#[derive(Debug, Serialize)]
pub struct MigrationAgentEntry {
    /// ADR-073: instance identity (UUID) — the canonical addressing key.
    pub instance_id: String,
    /// Agent display name
    pub name: String,
    /// Whether this agent is currently running (must be running for migration)
    pub is_running: bool,
    /// Whether this agent has active LLM sessions (must stop before migration)
    pub has_active_sessions: bool,
    /// Current migration status (None = not started)
    #[serde(skip_serializing_if = "Option::is_none")]
    pub migration_status: Option<String>,
}

/// Response for select_model when dimension changes and migration is required.
#[derive(Debug, Serialize)]
pub struct SelectModelMigrationResponse {
    pub model_id: String,
    pub status: String,
    pub message: String,
    /// New embedding dimension
    pub new_dimension: usize,
    /// Old embedding dimension
    pub old_dimension: Option<usize>,
    /// Agents that will need migration
    pub agents: Vec<MigrationAgentEntry>,
}

/// Request for starting migration.
#[derive(Debug, Deserialize)]
pub struct StartMigrationRequest {
    /// ADR-073: instance IDs to migrate (empty or absent = all running agents)
    #[serde(default)]
    pub instance_ids: Vec<String>,
    /// Which rows to re-embed (see [`acowork_memory::admin::RebuildScope`]).
    /// Absent means `All` — the model-swap semantics this endpoint was built
    /// for. The memory panel's stale/missing-vector banner sends `Repair` so
    /// a two-row defect costs two embed calls, not a full store scan. The
    /// Gateway is a transport here: it forwards the scope, it does not
    /// interpret it.
    #[serde(default)]
    pub scope: acowork_memory::admin::RebuildScope,
}

// ── Route handlers ─────────────────────────────────────────────────────

/// GET /api/embedding-models — list available embedding models with status.
pub async fn list_embedding_models(State(state): State<AppState>) -> impl IntoResponse {
    // Clone all needed data from the read lock, then drop it before
    // making external HTTP requests (which cross await points).
    let (service_running, active_model_id, embed_port, model_entries, effective, unavailable) = {
        let gw = state.gateway_state.read().await;
        let (sr, ami, ep) = match &gw.embed_process {
            Some(eps) => (true, eps.active_model_id.clone(), Some(eps.port)),
            None => (false, None, None),
        };
        let entries: Vec<_> = gw.resource_cache.embedding_models.models.to_vec();
        // Same arbiter the MQTT topic publishes — the desktop renders this
        // verdict instead of re-deriving one from `active_model_id`.
        let (effective, unavailable) =
            match crate::mqtt::global_resources_builders::resolve_effective_embedding_for(&gw) {
                crate::service::embedding_providers::EffectiveEmbeddingResolution::Ready(e) => (
                    Some(EffectiveEmbeddingView {
                        source: e.source.as_str().to_string(),
                        provider_id: e.provider_id.clone(),
                        model_id: e.model_id.clone(),
                        dimension: e.dimension,
                        base_url: e.base_url.clone(),
                    }),
                    String::new(),
                ),
                crate::service::embedding_providers::EffectiveEmbeddingResolution::Unavailable(
                    reason,
                ) => (None, reason),
            };
        (sr, ami, ep, entries, effective, unavailable)
    };

    // Query all model statuses **concurrently** to avoid serial round-trips.
    let status_futures: Vec<_> = model_entries
        .iter()
        .map(|entry| {
            let id = entry.id.clone();
            let loaded = active_model_id.as_deref() == Some(&id);
            async move {
                if loaded {
                    return "loaded".to_string();
                }
                if let Some(port) = embed_port {
                    match embed::get_embed_model_status(port, &id).await {
                        Ok(body) => body
                            .get("status")
                            .and_then(|s| s.as_str())
                            .map(|s| s.to_string())
                            .unwrap_or_else(|| "not_downloaded".to_string()),
                        Err(_) => "not_downloaded".to_string(),
                    }
                } else {
                    "service_not_running".to_string()
                }
            }
        })
        .collect();

    let statuses = join_all(status_futures).await;

    let models: Vec<EmbeddingModelWithStatus> = model_entries
        .iter()
        .zip(statuses)
        .map(|(entry, status)| {
            let loaded = active_model_id.as_deref() == Some(&entry.id);
            EmbeddingModelWithStatus {
                id: entry.id.clone(),
                name: entry.name.clone(),
                description: entry.description.clone(),
                dimension: entry.dimension,
                max_tokens: entry.max_tokens,
                size_mb: entry.size_mb,
                languages: entry.languages.clone(),
                pooling_strategy: format!("{:?}", entry.pooling_strategy).to_lowercase(),
                recommended: entry.recommended,
                loaded,
                status,
                onnx_variants: entry.onnx_variants.clone(),
            }
        })
        .collect();

    Json(EmbeddingModelsResponse {
        models,
        active_model_id,
        service_running,
        effective,
        unavailable_reason: unavailable,
    })
    .into_response()
}

/// POST /api/embedding-models — add a user-defined local ONNX model.
///
/// Appends an entry to `{data_dir}/embedding_models.json` (the user-editable
/// copy the embed service reads) and to the in-memory resource cache, so the
/// model shows up in the harness list immediately. The embed process loads the
/// registry once at startup, so it is told to reload — without that the
/// download button would 404 on a model that is right there in the list.
///
/// ponytail: no matching DELETE. A user entry is indistinguishable from a
/// catalog one (`bundled` is false for both), so a delete endpoint could remove
/// a built-in model. Ceiling: a mistyped custom entry stays in the list until
/// the user edits `embedding_models.json` by hand. Upgrade path: add a
/// `custom: bool` to `EmbeddingModelEntry` and let DELETE refuse non-custom
/// entries. Per-model file deletion already works.
pub async fn add_embedding_model(
    State(state): State<AppState>,
    Json(req): Json<AddEmbeddingModelRequest>,
) -> impl IntoResponse {
    let id = req.id.trim().to_string();
    let name = req.name.trim().to_string();
    let hf_repo = req.hf_repo.trim().trim_end_matches('/').to_string();
    let onnx_file = req
        .onnx_file
        .as_deref()
        .unwrap_or("onnx/model.onnx")
        .trim()
        .to_string();
    let tokenizer_file = req
        .tokenizer_file
        .as_deref()
        .unwrap_or("tokenizer.json")
        .trim()
        .to_string();

    let bad_request = |message: String| {
        (
            StatusCode::BAD_REQUEST,
            Json(EmbeddingModelActionResponse {
                model_id: id.clone(),
                status: "error".to_string(),
                message,
            }),
        )
            .into_response()
    };

    // The id becomes the model directory name under `models_dir`, so keep it
    // to a filename-safe set rather than trusting the caller.
    if id.is_empty() {
        return bad_request("id must not be empty".to_string());
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        return bad_request(format!(
            "id '{id}' may only contain letters, digits, '.', '_' and '-'"
        ));
    }
    if name.is_empty() {
        return bad_request("name must not be empty".to_string());
    }
    // HuggingFace repo ids are exactly `owner/name`; a full URL or a bare name
    // would produce a file URL nobody can resolve.
    let repo_parts: Vec<&str> = hf_repo.split('/').collect();
    if repo_parts.len() != 2
        || repo_parts.iter().any(|p| p.trim().is_empty())
        || hf_repo.contains(char::is_whitespace)
    {
        return bad_request(format!(
            "hf_repo must look like 'owner/name', got '{hf_repo}'"
        ));
    }
    if req.dimension == 0 {
        return bad_request("dimension must be greater than 0".to_string());
    }
    if onnx_file.is_empty() || tokenizer_file.is_empty() {
        return bad_request("onnx_file and tokenizer_file must not be empty".to_string());
    }

    let mut gw = state.gateway_state.write().await;
    let data_dir = match gw.config.as_ref() {
        Some(config) => config.data_dir.clone(),
        None => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(EmbeddingModelActionResponse {
                    model_id: id.clone(),
                    status: "error".to_string(),
                    message: "Gateway config not initialized".to_string(),
                }),
            )
                .into_response();
        }
    };
    // Edit the FILE, not the startup cache. The catalog is user-editable on
    // disk, so the cache can be older than what the user has; writing the
    // cache back would silently revert a hand edit. Reading the file here also
    // refreshes the cache below with whatever the user added by hand.
    let mut list =
        crate::service::resource_cache::load_embedding_models(std::path::Path::new(&data_dir));
    if list.models.iter().any(|m| m.id == id) {
        return (
            StatusCode::CONFLICT,
            Json(EmbeddingModelActionResponse {
                model_id: id.clone(),
                status: "error".to_string(),
                message: format!("Model '{id}' already exists in the catalog"),
            }),
        )
            .into_response();
    }

    list.models
        .push(acowork_core::protocol::EmbeddingModelEntry {
            id: id.clone(),
            name,
            description: req.description.filter(|d| !d.trim().is_empty()),
            dimension: req.dimension,
            max_tokens: req.max_tokens.unwrap_or(512),
            // Unknown before the download; the list hides a 0 MB size.
            size_mb: 0,
            languages: req.languages,
            hf_repo,
            pooling_strategy: req.pooling_strategy,
            onnx_output_kind: req.onnx_output_kind,
            onnx_file,
            tokenizer_file,
            onnx_variants: None,
            external_data_files: Default::default(),
            bundled: false,
            recommended: false,
        });
    list.version = list.version.wrapping_add(1);

    if let Err(message) = crate::service::resource_cache::save_embedding_models(
        std::path::Path::new(&data_dir),
        &list,
    ) {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(EmbeddingModelActionResponse {
                model_id: id.clone(),
                status: "error".to_string(),
                message,
            }),
        )
            .into_response();
    }
    gw.resource_cache.embedding_models = list;
    let embed_port = gw.embed_process.as_ref().map(|process| process.port);
    drop(gw);

    // Best effort: a failed reload leaves the list correct and only means the
    // embed process needs a restart before this model can download.
    if let Some(port) = embed_port
        && let Err(e) = embed::reload_embed_models(port).await
    {
        tracing::warn!(model_id = %id, error = %e, "Embed registry reload failed; restart the embed service to use the new model");
    }

    if let Some(sig) = state.mqtt_signal.as_ref() {
        sig.republish_resources();
    }

    Json(EmbeddingModelActionResponse {
        model_id: id,
        status: "added".to_string(),
        message: "Custom local embedding model added".to_string(),
    })
    .into_response()
}

/// POST /api/embedding-models/{id}/download — trigger model download.
pub async fn download_model(
    State(state): State<AppState>,
    Path(model_id): Path<String>,
    Json(req): Json<DownloadModelRequest>,
) -> impl IntoResponse {
    let gw = state.gateway_state.read().await;

    // Check if embed service is running
    let port = match &gw.embed_process {
        Some(eps) => eps.port,
        None => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(EmbeddingModelActionResponse {
                    model_id,
                    status: "error".to_string(),
                    message: "Embedding service is not running".to_string(),
                }),
            )
                .into_response();
        }
    };

    // Check model exists in registry
    if !gw
        .resource_cache
        .embedding_models
        .models
        .iter()
        .any(|m| m.id == model_id)
    {
        return (
            StatusCode::NOT_FOUND,
            Json(EmbeddingModelActionResponse {
                model_id: model_id.clone(),
                status: "error".to_string(),
                message: format!("Model '{}' not found in registry", model_id),
            }),
        )
            .into_response();
    }

    drop(gw);

    // Trigger download via embed service (fire-and-forget)
    match embed::download_embed_model(port, &model_id, req.variant.as_deref()).await {
        Ok(()) => Json(EmbeddingModelActionResponse {
            model_id,
            status: "downloading".to_string(),
            message: "Download started".to_string(),
        })
        .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(EmbeddingModelActionResponse {
                model_id,
                status: "error".to_string(),
                message: format!("Download failed: {}", e),
            }),
        )
            .into_response(),
    }
}

/// POST /api/embedding-models/{id}/select — switch active embedding model.
///
/// When the new model has a different dimension than the currently active model,
/// the request is rejected with `dimension_mismatch` status unless `force: true`
/// is set in the request body. The caller should then confirm with the user
/// that a full embedding rebuild is acceptable, and retry with `force: true`.
pub async fn select_model(
    State(state): State<AppState>,
    Path(model_id): Path<String>,
    Json(req): Json<SelectModelRequest>,
) -> impl IntoResponse {
    let gw = state.gateway_state.read().await;

    // Check if embed service is running
    let port = match &gw.embed_process {
        Some(eps) => eps.port,
        None => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(EmbeddingModelActionResponse {
                    model_id,
                    status: "error".to_string(),
                    message: "Embedding service is not running".to_string(),
                }),
            )
                .into_response();
        }
    };

    // Check model exists in registry
    let model_entry = gw
        .resource_cache
        .embedding_models
        .models
        .iter()
        .find(|m| m.id == model_id);
    let new_dim = match model_entry {
        Some(entry) => entry.dimension,
        None => {
            return (
                StatusCode::NOT_FOUND,
                Json(EmbeddingModelActionResponse {
                    model_id: model_id.clone(),
                    status: "error".to_string(),
                    message: format!("Model '{}' not found in registry", model_id),
                }),
            )
                .into_response();
        }
    };

    // B6: Dimension change detection — warn if dimensions differ.
    // The baseline is the arbitrated backend, not the sidecar's own record:
    // a cloud verdict releases the local model and leaves `active_dimension`
    // empty, yet the vectors in memory were written at the cloud's width.
    let resolution = crate::mqtt::global_resources_builders::resolve_effective_embedding_for(&gw);
    let current_dim = match resolution {
        crate::service::embedding_providers::EffectiveEmbeddingResolution::Ready(e) => {
            Some(e.dimension)
        }
        crate::service::embedding_providers::EffectiveEmbeddingResolution::Unavailable(_) => gw
            .embed_process
            .as_ref()
            .and_then(|eps| eps.active_dimension),
    };
    let dimension_changed = current_dim.is_some_and(|cur| cur != new_dim);
    let current_model_id = gw
        .embed_process
        .as_ref()
        .and_then(|eps| eps.active_model_id.clone());

    drop(gw);

    if dimension_changed && !req.force {
        return (
            StatusCode::CONFLICT,
            Json(EmbeddingModelActionResponse {
                model_id,
                status: "dimension_mismatch".to_string(),
                message: format!(
                    "New model dimension ({}) differs from current ({}). \
                     Switching requires rebuilding all memory embeddings. \
                     Set force=true to confirm.",
                    new_dim,
                    current_dim.unwrap_or(0)
                ),
            }),
        )
            .into_response();
    }

    // Trigger model load via embed service
    match embed::select_embed_model(port, &model_id).await {
        Ok(()) => {
            // Update GatewayState with new active model info
            let mut gw = state.gateway_state.write().await;
            if let Some(eps) = &mut gw.embed_process {
                eps.active_model_id = Some(model_id.clone());
                eps.active_dimension = Some(new_dim);
                eps.ready = true;
            }
            if let Some(cfg) = gw.config.as_mut() {
                cfg.embedding_model = Some(model_id.clone());
                if let Err(e) = cfg.save() {
                    tracing::warn!(error = %e, "Failed to persist embedding model selection");
                }
                // Picking a local model IS the switch back from the cloud: the
                // cloud selection is the other half of a single choice, so it
                // has to go, or the arbiter would keep serving the cloud
                // provider the user just moved away from.
                if let Err(e) = crate::service::embedding_providers::clear_active_embedding_provider(
                    std::path::Path::new(&cfg.data_dir),
                ) {
                    tracing::warn!(
                        error = %e,
                        "Failed to clear the cloud embedding selection when switching to a local model"
                    );
                }
            }

            // If dimension changed, return migration info instead of pushing config.
            // Frontend will show migration queue UI; user confirms → POST start-migration.
            if dimension_changed {
                let agents: Vec<MigrationAgentEntry> = gw
                    .running_agents
                    .values()
                    .map(|info| MigrationAgentEntry {
                        instance_id: info.instance_id.clone(),
                        name: info.agent_id.clone(), // Name resolved later by frontend
                        is_running: true,
                        has_active_sessions: false, // Unknown until agent is queried
                        migration_status: info.migration.as_ref().map(|m| {
                            if m.done {
                                "completed".to_string()
                            } else if m.error.is_some() {
                                "failed".to_string()
                            } else {
                                "pending".to_string()
                            }
                        }),
                    })
                    .collect();

                // Also include installed but not running agents (for frontend info)
                let running_ids: std::collections::HashSet<&str> =
                    gw.running_agents.keys().map(|s| s.as_str()).collect();
                let mut all_agents = agents;
                for (aid, info) in &gw.installed_agents {
                    if !running_ids.contains(aid.as_str()) {
                        all_agents.push(MigrationAgentEntry {
                            instance_id: aid.clone(),
                            name: info.name.clone(),
                            is_running: false,
                            has_active_sessions: false,
                            migration_status: None,
                        });
                    }
                }

                drop(gw);

                // Picking a local model is an embedding-selection change like
                // any other: end it at the same choke point every other write
                // path uses.
                crate::http::embedding_providers::push_embedding_selection(&state).await;

                tracing::info!(
                    model_id = %model_id,
                    dimension = new_dim,
                    old_dimension = current_dim,
                    agent_count = all_agents.len(),
                    "Embedding model switched — migration required"
                );

                return (
                    StatusCode::OK,
                    Json(SelectModelMigrationResponse {
                        model_id,
                        status: "migration_required".to_string(),
                        message: format!(
                            "Model loaded. Migration required: dimension changed {} → {}.",
                            current_dim.unwrap_or(0),
                            new_dim
                        ),
                        new_dimension: new_dim,
                        old_dimension: current_dim,
                        agents: all_agents,
                    }),
                )
                    .into_response();
            }

            drop(gw);

            tracing::info!(
                model_id = %model_id,
                dimension = new_dim,
                dimension_changed,
                previous_model = ?current_model_id,
                "Embedding model switched (same dimension)"
            );

            crate::http::embedding_providers::push_embedding_selection(&state).await;

            Json(EmbeddingModelActionResponse {
                model_id,
                status: "loaded".to_string(),
                message: "Model loaded and activated".to_string(),
            })
            .into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(EmbeddingModelActionResponse {
                model_id,
                status: "error".to_string(),
                message: format!("Failed to load model: {}", e),
            }),
        )
            .into_response(),
    }
}

/// GET /api/embedding-models/{id}/status — get model status.
pub async fn get_model_status(
    State(state): State<AppState>,
    Path(model_id): Path<String>,
) -> impl IntoResponse {
    let gw = state.gateway_state.read().await;

    // Check model exists in registry
    if !gw
        .resource_cache
        .embedding_models
        .models
        .iter()
        .any(|m| m.id == model_id)
    {
        return (
            StatusCode::NOT_FOUND,
            Json(serde_json::json!({
                "model_id": model_id,
                "error": "Model not found in registry"
            })),
        )
            .into_response();
    }

    let port = match &gw.embed_process {
        Some(eps) => eps.port,
        None => {
            return Json(serde_json::json!({
                "model_id": model_id,
                "status": "service_not_running",
            }))
            .into_response();
        }
    };

    drop(gw);

    match embed::get_embed_model_status(port, &model_id).await {
        Ok(body) => Json(body).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(serde_json::json!({
                "model_id": model_id,
                "error": format!("Failed to get status: {}", e)
            })),
        )
            .into_response(),
    }
}

/// Response for embedding model test.
#[derive(Debug, Serialize)]
pub struct EmbeddingTestResponse {
    /// Whether the test passed.
    pub success: bool,
    /// Model ID tested.
    pub model_id: Option<String>,
    /// Embedding dimension returned.
    pub dimension: Option<usize>,
    /// Inference latency in milliseconds.
    pub latency_ms: Option<u64>,
    /// Error message if failed.
    pub error: Option<String>,
}

/// POST /api/embedding-models/test — test the currently loaded embedding model.
///
/// Sends a sample sentence to the embed service and verifies a valid
/// embedding vector is returned. Reports latency and dimension.
pub async fn test_embedding_model(State(state): State<AppState>) -> impl IntoResponse {
    let gw = state.gateway_state.read().await;

    let port = match &gw.embed_process {
        Some(eps) if eps.ready => eps.port,
        Some(_) => {
            return Json(EmbeddingTestResponse {
                success: false,
                model_id: None,
                dimension: None,
                latency_ms: None,
                error: Some("Embedding service is starting up, not ready yet".to_string()),
            })
            .into_response();
        }
        None => {
            return Json(EmbeddingTestResponse {
                success: false,
                model_id: None,
                dimension: None,
                latency_ms: None,
                error: Some("Embedding service is not running".to_string()),
            })
            .into_response();
        }
    };

    drop(gw);

    match embed::test_embed_model(port).await {
        Ok(result) => Json(EmbeddingTestResponse {
            success: result.success,
            model_id: result.model_id,
            dimension: result.dimension,
            latency_ms: result.latency_ms,
            error: result.error,
        })
        .into_response(),
        Err(e) => Json(EmbeddingTestResponse {
            success: false,
            model_id: None,
            dimension: None,
            latency_ms: None,
            error: Some(format!("Test request failed: {}", e)),
        })
        .into_response(),
    }
}

/// DELETE /api/embedding-models/{id} — delete downloaded model files.
///
/// Forwards the delete request to the embed service which removes
/// model files from disk. Refuses if the model is currently loaded.
pub async fn delete_model(
    State(state): State<AppState>,
    Path(model_id): Path<String>,
) -> impl IntoResponse {
    let gw = state.gateway_state.read().await;

    // Check if embed service is running
    let port = match &gw.embed_process {
        Some(eps) => eps.port,
        None => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(EmbeddingModelActionResponse {
                    model_id,
                    status: "error".to_string(),
                    message: "Embedding service is not running".to_string(),
                }),
            )
                .into_response();
        }
    };

    // Check model exists in registry
    if !gw
        .resource_cache
        .embedding_models
        .models
        .iter()
        .any(|m| m.id == model_id)
    {
        return (
            StatusCode::NOT_FOUND,
            Json(EmbeddingModelActionResponse {
                model_id: model_id.clone(),
                status: "error".to_string(),
                message: format!("Model '{}' not found in registry", model_id),
            }),
        )
            .into_response();
    }

    // Check if this is the active model
    let is_active = gw
        .embed_process
        .as_ref()
        .and_then(|eps| eps.active_model_id.as_deref())
        == Some(&model_id);
    if is_active {
        return (
            StatusCode::CONFLICT,
            Json(EmbeddingModelActionResponse {
                model_id,
                status: "error".to_string(),
                message: "Cannot delete the currently active model. Switch to another model first."
                    .to_string(),
            }),
        )
            .into_response();
    }

    drop(gw);

    match embed::delete_embed_model(port, &model_id).await {
        Ok(body) => {
            // Check if the embed service returned an error
            if let Some(err_msg) = body
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(|m| m.as_str())
            {
                let status_code = if err_msg.contains("currently loaded")
                    || err_msg.contains("being downloaded")
                {
                    StatusCode::CONFLICT
                } else {
                    StatusCode::INTERNAL_SERVER_ERROR
                };
                return (
                    status_code,
                    Json(EmbeddingModelActionResponse {
                        model_id,
                        status: "error".to_string(),
                        message: err_msg.to_string(),
                    }),
                )
                    .into_response();
            }

            // ADR-033: Trigger MQTT global resource republish after resource change.
            if let Some(sig) = state.mqtt_signal.as_ref() {
                sig.republish_resources();
            }

            Json(EmbeddingModelActionResponse {
                model_id,
                status: "deleted".to_string(),
                message: "Model files deleted successfully".to_string(),
            })
            .into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(EmbeddingModelActionResponse {
                model_id,
                status: "error".to_string(),
                message: format!("Failed to delete model: {}", e),
            }),
        )
            .into_response(),
    }
}

// ── Migration endpoints ──────────────────────────────────────────────────

/// GET /api/embedding-models/migration-progress — get migration progress for all agents.
pub async fn get_migration_progress(State(state): State<AppState>) -> impl IntoResponse {
    let gw = state.gateway_state.read().await;

    let agents: Vec<serde_json::Value> = gw
        .running_agents
        .values()
        .filter_map(|info| {
            info.migration.as_ref().map(|m| {
                serde_json::json!({
                    "instance_id": info.instance_id,
                    // The agent's display identity, so a client that re-reads
                    // this endpoint (the migration panel survives a tab switch)
                    // can name the agent without joining against a separate
                    // agent list keyed by instance id.
                    "agent_id": info.agent_id,
                    "request_id": m.request_id,
                    "target_model_id": m.target_model_id,
                    "target_dimension": m.target_dimension,
                    "progress": m.progress.as_ref().map(|(rebuilt, scanned, errors, phase, label)| {
                        serde_json::json!({
                            "rebuilt": rebuilt,
                            "total_scanned": scanned,
                            "errors": errors,
                            "phase": phase,
                            "label": label,
                        })
                    }),
                    "done": m.done,
                    "error": m.error,
                })
            })
        })
        .collect();

    drop(gw);

    Json(serde_json::json!({
        "agents": agents,
    }))
}

/// POST /api/embedding-models/{id}/start-migration - start embedding migration for agents.
///
/// Restores the dimension-migration feature that was lost in the
/// gRPC→MQTT refactor (Bug3): reads the active embed config from the
/// Gateway state, enumerates the target running agents, and forwards a
/// Write the terminal state of a migration background task into
/// `running_agents[agent_id].migration`. Shared by the start-failure and
/// poll-finished paths of [`start_migration`]'s spawned tasks.
async fn write_migration_terminal(
    state: &AppState,
    agent_id: &str,
    progress: Option<(u64, u64, u64, String, String)>,
    done: bool,
    error: Option<String>,
) {
    let mut gw = state.gateway_state.write().await;
    if let Some(info) = gw.running_agents.get_mut(agent_id) {
        if let Some(m) = info.migration.as_mut() {
            m.progress = progress;
            m.done = done;
            m.error = error;
        } else {
            tracing::warn!(
                target: "migration_diag",
                agent_id = %agent_id,
                "start_migration_bg: migration state was cleared before background task completed"
            );
        }
    }
}

/// `POST /memory/rebuild-embeddings` request to the memory service (ADR-101 —
/// the rebuild used to be a Runtime reverse proxy; `memory_proxy` now injects
/// the `?instance_id=` namespace). Each agent's progress is recorded in
/// `RunningAgentInfo.migration` and surfaced through
/// `GET /api/embedding-models/migration-progress`.
pub async fn start_migration(
    State(state): State<AppState>,
    Path(model_id): Path<String>,
    Json(req): Json<StartMigrationRequest>,
) -> impl IntoResponse {
    tracing::info!(
        target: "migration_diag",
        model_id = %model_id,
        requested_instance_ids = ?req.instance_ids,
        "start_migration: entry"
    );

    // 1. Read the embedding backend in force — the same arbiter everything
    //    else reads, so a rebuild rebuilds against what actually serves
    //    (a selected cloud provider included, not just the local sidecar).
    let gw = state.gateway_state.read().await;
    let (embed_endpoint, embed_model_id, embed_dimension) =
        match crate::mqtt::global_resources_builders::resolve_effective_embedding_for(&gw) {
            crate::service::embedding_providers::EffectiveEmbeddingResolution::Ready(e) => {
                (e.base_url, e.model_id, e.dimension)
            }
            crate::service::embedding_providers::EffectiveEmbeddingResolution::Unavailable(
                reason,
            ) => {
                tracing::warn!(
                    target: "migration_diag",
                    model_id = %model_id,
                    reason = %reason,
                    "start_migration: no embedding backend in force, aborting"
                );
                return (
                    StatusCode::SERVICE_UNAVAILABLE,
                    Json(EmbeddingModelActionResponse {
                        model_id,
                        status: "error".to_string(),
                        message: format!("No embedding backend is in force: {reason}"),
                    }),
                )
                    .into_response();
            }
        };

    if embed_model_id.is_empty() || embed_dimension == 0 {
        tracing::warn!(
            target: "migration_diag",
            model_id = %model_id,
            embed_model_id = %embed_model_id,
            embed_dimension,
            "start_migration: embed config incomplete, aborting"
        );
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(EmbeddingModelActionResponse {
                model_id,
                status: "error".to_string(),
                message: "Embedding service has no active model loaded".to_string(),
            }),
        )
            .into_response();
    }

    tracing::info!(
        target: "migration_diag",
        model_id = %model_id,
        embed_endpoint = %embed_endpoint,
        embed_model_id = %embed_model_id,
        embed_dimension,
        "start_migration: embed config resolved"
    );

    // 2. Enumerate target agents (requested ids, or all running agents).
    //
    //    ADR-073: the running-agents table is keyed by INSTANCE id and the
    //    migration state is recorded per instance. Requested ids are
    //    matched strictly against that table — a package `agent_id` or an
    //    unknown/stopped instance is a caller bug and fails the whole
    //    request loudly (400) instead of silently skipping agents the user
    //    explicitly asked to migrate.
    let target_ids: Vec<String> = if req.instance_ids.is_empty() {
        gw.running_agents.keys().cloned().collect()
    } else {
        let unknown: Vec<&String> = req
            .instance_ids
            .iter()
            .filter(|id| !gw.running_agents.contains_key(*id))
            .collect();
        if !unknown.is_empty() {
            tracing::warn!(
                target: "migration_diag",
                model_id = %model_id,
                unknown = ?unknown,
                "start_migration: rejected — requested ids are not running instances"
            );
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "model_id": model_id,
                    "status": "error",
                    "message": "requested ids are not running agent instances (expected instance UUIDs)",
                    "unknown_instance_ids": unknown,
                })),
            )
                .into_response();
        }
        req.instance_ids.clone()
    };
    let running_agents_count = gw.running_agents.len();
    let running_agents_keys: Vec<String> = gw.running_agents.keys().cloned().collect();
    drop(gw);

    tracing::info!(
        target: "migration_diag",
        model_id = %model_id,
        target_ids_count = target_ids.len(),
        target_ids = ?target_ids,
        running_agents_count,
        running_agents_keys = ?running_agents_keys,
        "start_migration: enumerated targets"
    );

    if target_ids.is_empty() {
        return (
            StatusCode::OK,
            Json(serde_json::json!({
                "model_id": model_id,
                "status": "ok",
                "message": "No running agents to migrate",
                "results": [],
            })),
        )
            .into_response();
    }

    // 3. Initialise per-agent migration state (`done=false`,
    //    `progress=(0,0,0,"reembed","starting")`) so the desktop's first
    //    `/api/embedding-models/migration-progress` poll sees an "in flight"
    //    snapshot, then spawn one background `tokio::task` per agent to
    //    proxy the rebuild request to the memory service and write the terminal
    //    state when it completes. The handler returns immediately — a slow
    //    rebuild can no longer block the Gateway HTTP request, and the
    //    desktop polling loop can now observe the `progress` tuple while
    //    the work is actually running (Bug-UX-2: the previous synchronous
    //    implementation wrote `done=true` before the first 2s polling cycle
    //    could observe an intermediate `progress` snapshot, so the panel
    //    showed "重建中…" with no numbers and the banner just disappeared).
    let mut results: Vec<serde_json::Value> = Vec::new();
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        axum::http::HeaderValue::from_static("application/json"),
    );
    let mut already_running: Vec<String> = Vec::new();
    for agent_id in &target_ids {
        // 3a. Initial state — `done=false, progress=(0,0,0,"reembed","starting")`.
        let request_id = uuid::Uuid::new_v4().to_string();
        let start = {
            let mut gw = state.gateway_state.write().await;
            match gw.running_agents.get_mut(agent_id) {
                Some(info) => {
                    // Do not stack a second migration on an agent that is still
                    // working. Nothing downstream rejects a repeat: the memory
                    // service overwrites its progress slot and spawns another
                    // detached task, so a second request re-embeds the same store
                    // concurrently, and the two tasks take turns writing the one
                    // progress slot the UI reads - the displayed numbers become
                    // noise. Reachable in practice because the desktop's memory
                    // panel forgets an in-flight rebuild when you switch agents
                    // and re-arms the button, so the user is invited to click it
                    // again while the work is still running.
                    //
                    // A *finished* state is not a collision: re-running a
                    // completed migration is how a partial one gets retried.
                    let in_flight = info.migration.as_ref().is_some_and(|m| !m.done);
                    if !in_flight {
                        info.migration = Some(crate::startup::state::AgentMigrationState {
                            request_id: request_id.clone(),
                            target_model_id: embed_model_id.clone(),
                            target_dimension: embed_dimension,
                            progress: Some((
                                0,
                                0,
                                0,
                                "reembed".to_string(),
                                "starting".to_string(),
                            )),
                            done: false,
                            error: None,
                        });
                    }
                    !in_flight
                }
                None => false,
            }
        };
        if !start {
            tracing::info!(
                target: "migration_diag",
                model_id = %model_id,
                agent_id = %agent_id,
                "start_migration: skipped - a migration is already in flight for this agent"
            );
            already_running.push(agent_id.clone());
            continue;
        }

        // 3b. Build the body the memory service's `rebuild_embeddings` handler
        //     expects. The endpoint / model_id / dimension are cloned here
        //     because they are still needed for the spawned task below.
        let body = serde_json::json!({
            "endpoint": embed_endpoint.clone(),
            "model_id": embed_model_id.clone(),
            "dimension": embed_dimension,
            "scope": req.scope,
        });
        let body_bytes = serde_json::to_vec(&body).unwrap_or_default();

        tracing::info!(
            target: "migration_diag",
            model_id = %model_id,
            agent_id = %agent_id,
            request_id = %request_id,
            body = %body,
            "start_migration: spawning background task to forward rebuild request to the memory service"
        );

        // 3c. Spawn — `AppState: Clone` makes this safe; the spawned task
        //     owns its own copy. Content-Type is set explicitly on the
        //     forwarded headers (Fix3): the service's
        //     `Json<RebuildEmbeddingsBody>` extractor rejects requests without
        //     `Content-Type: application/json` with 415 Unsupported Media Type.
        let state_for_task = state.clone();
        let agent_id_owned: String = agent_id.clone();
        let headers_for_task = headers.clone();
        let request_id_owned = request_id.clone();
        tokio::spawn(async move {
            tracing::info!(
                target: "migration_diag",
                agent_id = %agent_id_owned,
                request_id = %request_id_owned,
                "start_migration_bg: invoking memory service rebuild start endpoint"
            );

            // The call itself: POST /memory/rebuild-embeddings — the memory
            // service returns 202 immediately and runs the rebuild as its own
            // detached task; progress is polled below. Default proxy timeout
            // (30 s) is plenty since no work is done synchronously. The previous
            // 600 s synchronous wait was scrapped: it still tripped the proxy
            // timeout on very large stores and made the UI look hung for the
            // entire duration.
            //
            // ADR-101: this call used to be a Runtime reverse proxy. The rebuild
            // now belongs to the memory service, so it goes through
            // `memory_proxy` with the instance namespace injected — the agent key
            // (`running_agents`, install table, memory instance namespace) is the
            // same identity throughout.
            let resp = crate::http::memory_proxy::proxy_to_memory_service(
                &state_for_task,
                &agent_id_owned,
                "/memory/rebuild-embeddings",
                reqwest::Method::POST,
                Some(body_bytes),
                &headers_for_task,
            )
            .await;
            let status_code = resp.status();
            let body_bytes = match to_bytes(resp.into_body(), usize::MAX).await {
                Ok(b) => b,
                Err(e) => {
                    tracing::warn!(
                        target: "migration_diag",
                        agent_id = %agent_id_owned,
                        request_id = %request_id_owned,
                        error = %e,
                        "start_migration_bg: failed to read memory service response body"
                    );
                    axum::body::Bytes::new()
                }
            };
            let text = String::from_utf8_lossy(&body_bytes).to_string();
            if status_code == axum::http::StatusCode::CONFLICT {
                // The memory service refuses to run two rebuilds over one store.
                // Not a failure: a Gateway restart re-queues agents whose rebuild
                // survived the restart, so what is happening is the run the user
                // asked for. Fall through and watch the job that exists, rather
                // than reporting "rebuild failed" while it is still working.
                tracing::info!(
                    target: "migration_diag",
                    agent_id = %agent_id_owned,
                    request_id = %request_id_owned,
                    "start_migration_bg: rebuild already running, attaching to the running job"
                );
            } else if !status_code.is_success() {
                let error_msg = if text.is_empty() {
                    format!("HTTP {} (empty body)", status_code.as_u16())
                } else {
                    text.clone()
                };
                tracing::warn!(
                    target: "migration_diag",
                    agent_id = %agent_id_owned,
                    request_id = %request_id_owned,
                    http_status = %status_code,
                    error = %error_msg,
                    "start_migration_bg: memory service rejected rebuild start"
                );
                write_migration_terminal(
                    &state_for_task,
                    &agent_id_owned,
                    None,
                    false,
                    Some(error_msg),
                )
                .await;
                return;
            }

            // 3d. Poll GET /memory/rebuild-progress every 2 s until the
            //     service reports done/error. No time cap — a rebuild of a
            //     huge store legitimately runs for many minutes and the
            //     whole point of the poll model is to outlive any proxy
            //     timeout. Three consecutive poll failures (e.g. the service
            //     restarted mid-rebuild) abort with an error.
            let mut consecutive_failures = 0u32;
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(2)).await;
                let resp = crate::http::memory_proxy::proxy_to_memory_service(
                    &state_for_task,
                    &agent_id_owned,
                    "/memory/rebuild-progress",
                    reqwest::Method::GET,
                    None,
                    &headers_for_task,
                )
                .await;
                let status_code = resp.status();
                let body_bytes = match to_bytes(resp.into_body(), usize::MAX).await {
                    Ok(b) => b,
                    Err(e) => {
                        tracing::warn!(
                            target: "migration_diag",
                            agent_id = %agent_id_owned,
                            request_id = %request_id_owned,
                            error = %e,
                            "start_migration_bg: failed to read rebuild progress body"
                        );
                        axum::body::Bytes::new()
                    }
                };
                let text = String::from_utf8_lossy(&body_bytes).to_string();
                if !status_code.is_success() {
                    consecutive_failures += 1;
                    tracing::warn!(
                        target: "migration_diag",
                        agent_id = %agent_id_owned,
                        request_id = %request_id_owned,
                        http_status = %status_code,
                        failures = consecutive_failures,
                        "start_migration_bg: rebuild progress poll failed"
                    );
                    if consecutive_failures >= 3 {
                        let error_msg = if text.is_empty() {
                            format!(
                                "HTTP {} while polling rebuild progress",
                                status_code.as_u16()
                            )
                        } else {
                            text.clone()
                        };
                        write_migration_terminal(
                            &state_for_task,
                            &agent_id_owned,
                            None,
                            false,
                            Some(error_msg),
                        )
                        .await;
                        return;
                    }
                    continue;
                }
                consecutive_failures = 0;
                let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) else {
                    continue;
                };
                let rebuilt = v.get("rebuilt").and_then(|x| x.as_u64()).unwrap_or(0);
                let total = v.get("total").and_then(|x| x.as_u64()).unwrap_or(0);
                let done = v.get("done").and_then(|x| x.as_bool()).unwrap_or(false);
                let error = v
                    .get("error")
                    .and_then(|x| x.as_str())
                    .map(|s| s.to_string())
                    .filter(|s| !s.is_empty());

                // Feed the desktop's 2 s poll loop live numbers.
                {
                    let mut gw = state_for_task.gateway_state.write().await;
                    if let Some(info) = gw.running_agents.get_mut(&agent_id_owned)
                        && let Some(m) = info.migration.as_mut()
                    {
                        m.progress = Some((
                            rebuilt,
                            total,
                            0,
                            "reembed".to_string(),
                            "running".to_string(),
                        ));
                    }
                }

                if done || error.is_some() {
                    tracing::info!(
                        target: "migration_diag",
                        agent_id = %agent_id_owned,
                        request_id = %request_id_owned,
                        rebuilt,
                        total,
                        done,
                        error = ?error,
                        "start_migration_bg: rebuild finished, writing terminal state"
                    );
                    let final_progress = if error.is_none() {
                        Some((
                            rebuilt,
                            total,
                            0,
                            "reembed".to_string(),
                            "completed".to_string(),
                        ))
                    } else {
                        None
                    };
                    write_migration_terminal(
                        &state_for_task,
                        &agent_id_owned,
                        final_progress,
                        error.is_none(),
                        error,
                    )
                    .await;
                    return;
                }
            }
        });

        results.push(serde_json::json!({
            "instance_id": agent_id,
            "status": "queued",
            "message": "Migration enqueued; poll /api/embedding-models/migration-progress for progress",
        }));
    }

    for agent_id in &already_running {
        // Reported per agent rather than as a request-level error: a migration
        // that is genuinely in flight is the outcome the caller wanted, and the
        // settings page may legitimately ask for a batch where only some
        // members are busy.
        results.push(serde_json::json!({
            "instance_id": agent_id,
            "status": "already_running",
            "message": "A migration is already running for this agent; poll /api/embedding-models/migration-progress for progress",
        }));
    }

    tracing::info!(
        target: "migration_diag",
        model_id = %model_id,
        queued_count = target_ids.len() - already_running.len(),
        already_running = ?already_running,
        "start_migration: handler returning 200 OK (work continues in background)"
    );

    Json(serde_json::json!({
        "model_id": model_id,
        "status": "ok",
        "message": format!("Migration queued for {} agent(s)", target_ids.len() - already_running.len()),
        "results": results,
        "already_running": already_running,
    }))
    .into_response()
}

// ── Router ─────────────────────────────────────────────────────────────

/// Build the embedding models API router.
pub fn embedding_routes() -> Router<AppState> {
    Router::new()
        .route(
            "/api/embedding-models",
            get(list_embedding_models).post(add_embedding_model),
        )
        .route("/api/embedding-models/test", post(test_embedding_model))
        .route("/api/embedding-models/{id}/download", post(download_model))
        .route("/api/embedding-models/{id}/select", post(select_model))
        .route("/api/embedding-models/{id}/status", get(get_model_status))
        .route("/api/embedding-models/{id}", delete(delete_model))
        .route(
            "/api/embedding-models/migration-progress",
            get(get_migration_progress),
        )
        .route(
            "/api/embedding-models/{id}/start-migration",
            post(start_migration),
        )
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};
    use tower::util::ServiceExt;

    /// Bug3 + Fix3 regression: `POST /api/embedding-models/{id}/start-migration`
    /// must forward a rebuild request to the memory service's
    /// `/memory/rebuild-embeddings` endpoint WITH `Content-Type: application/json`.
    ///
    /// Why this test exists (see session chat for full timeline):
    /// - Earlier buggy code appended `/memory/rebuild-embeddings` to a runtime
    ///   endpoint string that already contained `/agents/{id}`, producing a URL
    ///   the Runtime matched to a different handler and returned 403
    ///   `invalid node token` from. The fix was to use the shared reverse-proxy
    ///   helper (the path every other `/api/agents/{id}/memory/*` endpoint took).
    /// - The first version of that fix still failed: the proxy helper was
    ///   called with an empty `HeaderMap`, so the `Json<T>` extractor returned
    ///   415 Unsupported Media Type. The fix is to set
    ///   `Content-Type: application/json` explicitly on the proxied request.
    ///
    /// ADR-101 moved the endpoint from the Runtime to the memory service, so
    /// the request now travels `memory_proxy` and carries `?instance_id=`.
    ///
    /// This test pins BOTH contracts. Without it, regression is silent and
    /// only shows up in the Desktop memory panel as "Migration started for 1
    /// agent(s) — then nothing" (same UI symptom as the original bug).
    #[tokio::test]
    async fn test_start_migration_forwards_rebuild_request_to_memory_service() {
        // ── 1. Mock memory service: capture every received request as a
        //    single string for assertion. One fallback route handles every path.
        type Captured = (String, String, String, String); // (method, uri, headers_csv, body)
        let received: Arc<Mutex<Vec<Captured>>> = Arc::new(Mutex::new(Vec::new()));
        let received_for_server = received.clone();
        let mock_runtime = axum::Router::new().fallback(axum::routing::any(
            move |req: axum::extract::Request| async move {
                let method = req.method().to_string();
                let uri = req.uri().to_string();
                let headers_csv = req
                    .headers()
                    .iter()
                    .map(|(k, v)| format!("{}={}", k.as_str(), v.to_str().unwrap_or("<non-ascii>")))
                    .collect::<Vec<_>>()
                    .join(",");
                let body_bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
                    .await
                    .unwrap_or_default();
                // Realistic service contract (start/progress split): the
                // start endpoint returns 202 immediately, and the progress
                // endpoint reports the run as finished on the first poll.
                let is_progress = uri.starts_with("/memory/rebuild-progress");
                received_for_server.lock().unwrap().push((
                    method,
                    uri,
                    headers_csv,
                    String::from_utf8_lossy(&body_bytes).to_string(),
                ));
                if is_progress {
                    axum::Json(serde_json::json!({
                        "rebuilt": 95,
                        "total": 107,
                        "done": true,
                        "error": null,
                    }))
                } else {
                    axum::Json(serde_json::json!({"status": "started"}))
                }
            },
        ));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mock_port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            axum::serve(listener, mock_runtime).await.unwrap();
        });

        // ── 2. Build AppState with:
        //    - embed_process ready (port 18080, bge-small-zh-v1.5, dim 512)
        //    - running_agents[com.test.architect] present
        //    - memory_process pointing at the mock service (ADR-101: the
        //      rebuild is the service's endpoint now, so `memory_proxy` must
        //      have a port to route to)
        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-start-migration-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut gw_state = crate::startup::state::GatewayState::new(&dir.to_string_lossy());
        gw_state.embed_process = Some(crate::service::lifecycle::embed::EmbedProcessState {
            pid: 0,
            port: 18080,
            active_model_id: Some("bge-small-zh-v1.5".to_string()),
            active_dimension: Some(512),
            ready: true,
        });
        // ADR-101: the rebuild endpoints live in the memory service, so
        // `memory_proxy` needs a port to forward to — point it at the mock.
        gw_state.memory_process = Some(
            crate::service::lifecycle::memory_supervisor::MemoryProcessState {
                pid: 0,
                port: mock_port,
                ready: true,
            },
        );
        gw_state.running_agents.insert(
            "com.test.architect".to_string(),
            crate::startup::state::RunningAgentInfo {
                instance_id: "3d4e5f6a-7b8c-4d9d-8e0e-bf1f2a3b4c5d".to_string(),
                agent_id: "com.test.architect".to_string(),
                pid: 9999,
                started_at: chrono::Utc::now(),
                workspace: "/tmp/test".to_string(),
                node_id: "local".to_string(),
                lifecycle: acowork_core::mqtt_proto::AgentLifecycleState::SessionsReady,
                lifecycle_detail: String::new(),
                dev_mode: false,
                debug_state: crate::startup::state::DebugState::Disabled,
                debug_port: None,
                workspace_config_json: None,
                current_embed_dim: Some(384), // stale → triggers migration path
                migration: None,
            },
        );

        let mut state = crate::http::routes::AppState::new(
            Arc::new(tokio::sync::RwLock::new(gw_state)),
            Arc::new(crate::http::auth::HttpAuth::new(false)),
        );
        let registry = crate::http::proxy::new_shared_registry();
        state.runtime_endpoints =
            Some(crate::service::runtime_endpoint::new_runtime_endpoint_service(registry));

        // ── 3. Mount embedding_routes and fire the Desktop's exact request.
        //    Clone state first so we can inspect the post-spawn state after
        //    the handler returns (Bug-UX-2 regression: the new async path
        //    spawns a `tokio::task` to proxy the rebuild request and writes
        //    the terminal state from inside that task — this assertion is
        //    what pins that contract).
        let state_for_assertion = state.clone();
        let app = super::embedding_routes().with_state(state);
        let resp = app
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/api/embedding-models/bge-small-zh-v1.5/start-migration")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(r#"{}"#))
                    .unwrap(),
            )
            .await
            .unwrap();

        let resp_status = resp.status();
        let resp_body_bytes = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let resp_body_str = String::from_utf8_lossy(&resp_body_bytes).to_string();

        // ── 3a. Bug-UX-2 contract: handler must return 200 OK with
        //     `status:"ok"` and a `queued` message — the work is now
        //     deferred to a spawned background task, not awaited.
        assert!(
            resp_status == axum::http::StatusCode::OK,
            "start_migration should return 200 OK on success; got {} body={}",
            resp_status,
            resp_body_str,
        );
        let resp_json: serde_json::Value =
            serde_json::from_slice(&resp_body_bytes).expect("response body should be valid JSON");
        assert_eq!(
            resp_json["status"], "ok",
            "handler must return status=\"ok\" for queued migrations, got body={}",
            resp_body_str
        );
        assert!(
            resp_json["message"]
                .as_str()
                .map(|s| s.contains("queued"))
                .unwrap_or(false),
            "handler message must mention \"queued\" (work continues in background), got body={}",
            resp_body_str
        );
        let results = resp_json["results"]
            .as_array()
            .expect("response must include results array");
        assert_eq!(
            results.len(),
            1,
            "exactly one result expected for the one target agent"
        );
        assert_eq!(
            results[0]["status"], "queued",
            "per-agent status must be \"queued\" until the spawned task finishes"
        );

        // ── 3b. Yield long enough for the spawned background task to call
        //     the mock runtime (start POST, then the first progress poll
        //     after the 2s poll interval) and write the terminal state.
        //     2.5s clears the poll sleep plus the localhost round-trips.
        tokio::time::sleep(std::time::Duration::from_millis(2500)).await;

        // ── 4. Verify the spawned task actually forwarded the rebuild
        //    request to the Runtime with the right headers and body. This
        //    is the Bug3 + Fix3 regression core — without it, the handler
        //    could silently swallow the rebuild (returning "queued" but
        //    never actually calling the runtime) and the Desktop would
        //    never recover from the missing-embedding state.
        let got = received.lock().unwrap().clone();
        assert!(
            got.len() >= 2,
            "expected start POST + progress GET(s); got: {:?}",
            got
        );
        let (method, uri, headers_csv, body) = &got[0];

        assert_eq!(method, "POST", "must be POST, got {}", method);

        // ADR-101 regression: the request must land on the memory service's
        // own path (`/memory/*`, no `/agents/{id}` prefix) with the instance
        // namespace injected by the proxy — the service refuses to open a
        // store without it.
        assert_eq!(
            uri, "/memory/rebuild-embeddings?instance_id=com.test.architect",
            "proxy must build /memory/rebuild-embeddings?instance_id={{id}}, got {}",
            uri
        );

        // Start/progress split: the background task must also poll
        // `GET /memory/rebuild-progress` (the service's contract —
        // the start endpoint returns 202 and the rebuild runs detached).
        assert!(
            got.iter().any(|(m, u, _, _)| {
                m == "GET" && u == "/memory/rebuild-progress?instance_id=com.test.architect"
            }),
            "spawned task must poll GET /memory/rebuild-progress; got: {:?}",
            got
        );

        // Fix3 regression: the service's `Json<RebuildEmbeddingsBody>`
        // extractor rejects requests without `Content-Type: application/json`
        // with 415. Without this header, the Desktop sees
        // "Migration started for 1 agent(s) — then nothing" and the
        // rebuild silently never runs.
        assert!(
            headers_csv
                .to_lowercase()
                .contains("content-type=application/json"),
            "proxy must forward Content-Type: application/json, got headers: {}",
            headers_csv
        );

        // Body must carry the new embed config so the Runtime can build a
        // fresh provider and re-embed. Field order is JSON-defined; assert
        // on substring presence rather than exact match.
        assert!(
            body.contains("\"endpoint\":\"http://127.0.0.1:18080/v1\""),
            "body must include endpoint, got: {}",
            body
        );
        assert!(
            body.contains("\"model_id\":\"bge-small-zh-v1.5\""),
            "body must include model_id, got: {}",
            body
        );
        assert!(
            body.contains("\"dimension\":512"),
            "body must include dimension, got: {}",
            body
        );
        // Scope pass-through: this request carried no scope (the model-swap
        // flow's exact payload), and the Runtime must be told the only scope
        // that predates the field means - a full re-embed. A Gateway that
        // dropped the field entirely would still work here, so pin the
        // forwarded value rather than trusting serde's default.
        assert!(
            body.contains("\"scope\":\"all\""),
            "body must forward scope=\"all\" when the request omitted it, got: {}",
            body
        );

        // ── 5. Bug-UX-2 contract: the spawned background task must have
        //    written the terminal `AgentMigrationState` (done=true,
        //    progress=(rebuilt,total,errors,"reembed","completed"), error=None).
        //    This is what proves the deferred work actually completed and
        //    the Desktop polling loop will see real numbers — not just a
        //    "queued" promise that quietly drops on the floor.
        let gw = state_for_assertion.gateway_state.read().await;
        let info = gw
            .running_agents
            .get("com.test.architect")
            .expect("test setup must insert com.test.architect into running_agents");
        let m = info
            .migration
            .as_ref()
            .expect("spawned task must populate AgentMigrationState");
        assert!(
            m.done,
            "migration.done must be true after spawned task completes, got progress={:?} error={:?}",
            m.progress, m.error
        );
        assert_eq!(
            m.error, None,
            "successful migration must have error=None, got {:?}",
            m.error
        );
        assert_eq!(
            m.progress,
            Some((95, 107, 0, "reembed".to_string(), "completed".to_string(),)),
            "spawned task must parse RebuildReport and store (rebuilt,total,errors,phase,label); got {:?}",
            m.progress
        );
    }

    /// The scope is a pass-through field: the Gateway does not interpret it,
    /// it re-serializes what the Desktop asked for into the Runtime body.
    /// This pins both halves of that contract — `repair` must survive the
    /// round-trip (otherwise the panel's targeted repair silently becomes a
    /// full store scan), and an absent scope must serialize as `all` (the
    /// pre-field wire format every older Desktop sends).
    ///
    /// The full forwarding path (URL, headers, terminal state) is covered by
    /// `test_start_migration_forwards_rebuild_request_to_runtime`.
    #[test]
    fn start_migration_scope_round_trips_into_runtime_body() {
        let req: super::StartMigrationRequest =
            serde_json::from_str(r#"{"instance_ids":["a"],"scope":"repair"}"#).expect("repair");
        let body = serde_json::json!({"scope": req.scope});
        assert_eq!(body["scope"], "repair");

        let req: super::StartMigrationRequest = serde_json::from_str("{}").expect("absent scope");
        let body = serde_json::json!({"scope": req.scope});
        assert_eq!(body["scope"], "all", "absent scope must serialize as all");
    }

    /// A migration that is still running must not be started a second time.
    ///
    /// Why this is reachable: the desktop's memory panel forgets an in-flight
    /// rebuild as soon as you switch agents (`clearMemory` drops the poll and
    /// the flag), so the Rebuild button comes back and invites a second click
    /// while the first is still working. Nothing used to reject it - the state
    /// was overwritten and another task spawned, so two migrations re-embedded
    /// the same store at once: double the embedding work, and both writing the
    /// one progress slot the UI reads, which made the displayed numbers
    /// meaningless. The rows themselves survived only because each is written
    /// idempotently at the same target width.
    #[tokio::test]
    async fn start_migration_refuses_to_stack_on_a_running_migration() {
        fn agent_with(
            migration: Option<crate::startup::state::AgentMigrationState>,
        ) -> crate::startup::state::RunningAgentInfo {
            crate::startup::state::RunningAgentInfo {
                instance_id: "3d4e5f6a-7b8c-4d9d-8e0e-bf1f2a3b4c5d".to_string(),
                agent_id: "com.test.architect".to_string(),
                pid: 9999,
                started_at: chrono::Utc::now(),
                workspace: "/tmp/test".to_string(),
                node_id: "local".to_string(),
                lifecycle: acowork_core::mqtt_proto::AgentLifecycleState::SessionsReady,
                lifecycle_detail: String::new(),
                dev_mode: false,
                debug_state: crate::startup::state::DebugState::Disabled,
                debug_port: None,
                workspace_config_json: None,
                current_embed_dim: Some(1024),
                migration,
            }
        }

        let in_flight = crate::startup::state::AgentMigrationState {
            request_id: "orig-request-id".to_string(),
            target_model_id: "bge-m3".to_string(),
            target_dimension: 1024,
            progress: Some((36, 1024, 0, "reembed".to_string(), "running".to_string())),
            done: false,
            error: None,
        };

        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-migration-collision-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let mut gw_state = crate::startup::state::GatewayState::new(&dir.to_string_lossy());
        gw_state.embed_process = Some(crate::service::lifecycle::embed::EmbedProcessState {
            pid: 0,
            port: 18080,
            active_model_id: Some("bge-m3".to_string()),
            active_dimension: Some(1024),
            ready: true,
        });
        gw_state.running_agents.insert(
            "com.test.architect".to_string(),
            agent_with(Some(in_flight)),
        );

        let state = crate::http::routes::AppState::new(
            Arc::new(tokio::sync::RwLock::new(gw_state)),
            Arc::new(crate::http::auth::HttpAuth::new(false)),
        );

        // A closure rather than an async block: the block itself is not
        // `Clone`, and this test posts twice.
        let post = {
            let state = state.clone();
            move || {
                let state = state.clone();
                async move {
                    super::embedding_routes()
                        .with_state(state)
                        .oneshot(
                            axum::http::Request::builder()
                                .method("POST")
                                .uri("/api/embedding-models/bge-m3/start-migration")
                                .header("content-type", "application/json")
                                .body(axum::body::Body::from(
                                    r#"{"instance_ids":["com.test.architect"]}"#,
                                ))
                                .unwrap(),
                        )
                        .await
                        .unwrap()
                }
            }
        };

        // ── 1. In flight: refused, and the running migration's state untouched.
        let resp = post().await;
        assert_eq!(resp.status(), axum::http::StatusCode::OK);
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            json["results"][0]["status"],
            "already_running",
            "a busy agent must be reported as already_running, got {}",
            json_pretty(&json)
        );
        assert_eq!(
            json["already_running"][0], "com.test.architect",
            "the refused agent must also be listed at the top level"
        );
        assert!(
            json["message"]
                .as_str()
                .map(|s| s.contains("0 agent"))
                .unwrap_or(false),
            "nothing was queued, so the count must say so, got {}",
            json_pretty(&json)
        );

        let gw = state.gateway_state.read().await;
        let m = gw
            .running_agents
            .get("com.test.architect")
            .and_then(|i| i.migration.as_ref())
            .expect("migration state must still be present");
        assert_eq!(
            m.request_id, "orig-request-id",
            "the running migration's identity must survive a refused restart"
        );
        assert_eq!(
            m.progress,
            Some((36, 1024, 0, "reembed".to_string(), "running".to_string())),
            "overwriting progress is what made the UI numbers meaningless"
        );
        drop(gw);

        // ── 2. Finished: not a collision. Re-running is how a partial
        //     rebuild gets retried, so this must still be accepted.
        state
            .gateway_state
            .write()
            .await
            .running_agents
            .get_mut("com.test.architect")
            .unwrap()
            .migration
            .as_mut()
            .unwrap()
            .done = true;
        let resp = post().await;
        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(
            json["results"][0]["status"],
            "queued",
            "a completed migration must be restartable, got {}",
            json_pretty(&json)
        );
    }

    /// Compact JSON for assertion messages.
    fn json_pretty(v: &serde_json::Value) -> String {
        serde_json::to_string(v).unwrap_or_else(|_| "<unprintable>".to_string())
    }

    /// Build an `AppState` whose data dir holds a seeded `embedding_models.json`.
    ///
    /// Shared by the add-model tests: they all need the on-disk file and the
    /// in-memory cache to start out agreeing, which is the invariant the
    /// handler has to preserve.
    async fn state_with_catalog(
        label: &str,
        models: Vec<acowork_core::protocol::EmbeddingModelEntry>,
        version: u64,
    ) -> (crate::http::routes::AppState, std::path::PathBuf) {
        let dir = crate::test_support::unique_temp_dir(format!(
            "acowork-test-{label}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let list = acowork_core::protocol::EmbeddingModelsFile { version, models };
        std::fs::write(
            dir.join("embedding_models.json"),
            serde_json::to_string(&list).unwrap(),
        )
        .unwrap();

        let mut gw_state = crate::startup::state::GatewayState::new(&dir.to_string_lossy());
        gw_state.config = Some(crate::config::GatewayConfig {
            data_dir: dir.to_string_lossy().to_string(),
            ..Default::default()
        });
        gw_state.resource_cache = crate::service::resource_cache::ResourceCache {
            embedding_models: list,
            ..gw_state.resource_cache
        };
        let state = crate::http::routes::AppState::new(
            Arc::new(tokio::sync::RwLock::new(gw_state)),
            Arc::new(crate::http::auth::HttpAuth::new(false)),
        );
        (state, dir)
    }

    fn sample_entry(id: &str) -> acowork_core::protocol::EmbeddingModelEntry {
        acowork_core::protocol::EmbeddingModelEntry {
            id: id.to_string(),
            name: "BGE".to_string(),
            description: None,
            dimension: 512,
            max_tokens: 512,
            size_mb: 90,
            languages: vec![],
            hf_repo: "onnx-community/bge-small-zh-v1.5-ONNX".to_string(),
            pooling_strategy: Default::default(),
            onnx_output_kind: Default::default(),
            onnx_file: "onnx/model.onnx".to_string(),
            tokenizer_file: "tokenizer.json".to_string(),
            onnx_variants: None,
            external_data_files: Default::default(),
            bundled: false,
            recommended: true,
        }
    }

    async fn post_model(
        state: crate::http::routes::AppState,
        body: serde_json::Value,
    ) -> axum::http::StatusCode {
        super::embedding_routes()
            .with_state(state)
            .oneshot(
                axum::http::Request::builder()
                    .method("POST")
                    .uri("/api/embedding-models")
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    }

    /// POST /api/embedding-models must persist a user-defined local model into
    /// `{data_dir}/embedding_models.json` AND put it in the in-memory cache the
    /// list endpoint reads — those two drifting apart is the whole failure
    /// mode (model in the UI, 404 from the embed service).
    ///
    /// No embed process is attached here, so the registry-reload call is
    /// skipped; the file + cache are what survive a Gateway restart.
    #[tokio::test]
    async fn add_local_embedding_model_persists_the_entry() {
        let (state, dir) = state_with_catalog("add-embedding-model", vec![], 7).await;

        // The user hand-edits the catalog after the Gateway started: the file
        // gains an entry the in-memory cache has never seen. The add must
        // build on the FILE, not on the stale cache, or that entry is lost.
        let hand_edited = acowork_core::protocol::EmbeddingModelsFile {
            version: 7,
            models: vec![sample_entry("hand-added")],
        };
        std::fs::write(
            dir.join("embedding_models.json"),
            serde_json::to_string(&hand_edited).unwrap(),
        )
        .unwrap();
        assert!(
            state
                .gateway_state
                .read()
                .await
                .resource_cache
                .embedding_models
                .models
                .is_empty(),
            "precondition: the cache is stale"
        );

        let status = post_model(
            state.clone(),
            serde_json::json!({
                "id": "custom-bge",
                "name": "Custom BGE",
                "hf_repo": "onnx-community/bge-small-zh-v1.5-ONNX",
                "dimension": 512,
                "pooling_strategy": "mean",
            }),
        )
        .await;
        assert_eq!(status, axum::http::StatusCode::OK);

        // Cache first — that is what the list endpoint serves.
        let gw = state.gateway_state.read().await;
        let cached = gw
            .resource_cache
            .embedding_models
            .models
            .iter()
            .find(|m| m.id == "custom-bge")
            .expect("entry must be in the resource cache");
        assert_eq!(cached.dimension, 512);
        assert_eq!(cached.max_tokens, 512, "max_tokens defaults to 512");
        // Omitted file paths fall back to the standard HF layout.
        assert_eq!(cached.onnx_file, "onnx/model.onnx");
        assert_eq!(cached.tokenizer_file, "tokenizer.json");
        assert_eq!(gw.resource_cache.embedding_models.version, 8);
        assert_eq!(
            gw.resource_cache.embedding_models.models.len(),
            2,
            "the cache is refreshed from the file, so the hand-added entry shows up too"
        );
        drop(gw);

        // And on disk, so it survives a restart — with the hand-edited entry
        // still there.
        let raw = std::fs::read_to_string(dir.join("embedding_models.json")).unwrap();
        let saved: acowork_core::protocol::EmbeddingModelsFile =
            serde_json::from_str(&raw).unwrap();
        assert_eq!(saved.version, 8);
        let ids: Vec<&str> = saved.models.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, vec!["hand-added", "custom-bge"]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Input validation: the id becomes the model directory name, and
    /// `hf_repo` must be `owner/name` (a pasted URL is the frontend's job to
    /// strip — the server refuses it rather than build an unresolvable URL).
    #[tokio::test]
    async fn add_local_embedding_model_rejects_bad_input() {
        let (state, dir) =
            state_with_catalog("add-embedding-model-bad", vec![sample_entry("bge")], 1).await;
        let base = serde_json::json!({
            "id": "custom-x",
            "name": "X",
            "hf_repo": "owner/repo",
            "dimension": 384,
        });
        let with = |key: &str, value: serde_json::Value| {
            let mut body = base.clone();
            body[key] = value;
            body
        };

        assert_eq!(
            post_model(state.clone(), with("id", "bge".into())).await,
            axum::http::StatusCode::CONFLICT,
            "duplicate of a catalog id"
        );
        assert_eq!(
            post_model(state.clone(), with("id", "../escape".into())).await,
            axum::http::StatusCode::BAD_REQUEST,
            "a path-ish id must not reach the filesystem"
        );
        assert_eq!(
            post_model(
                state.clone(),
                with("hf_repo", "https://huggingface.co/owner/repo".into())
            )
            .await,
            axum::http::StatusCode::BAD_REQUEST,
            "a full URL is not a repo id"
        );
        assert_eq!(
            post_model(state.clone(), with("dimension", 0.into())).await,
            axum::http::StatusCode::BAD_REQUEST
        );

        // Nothing was written for any of the rejected requests.
        let raw = std::fs::read_to_string(dir.join("embedding_models.json")).unwrap();
        let saved: acowork_core::protocol::EmbeddingModelsFile =
            serde_json::from_str(&raw).unwrap();
        assert_eq!(saved.models.len(), 1);
        assert_eq!(saved.version, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
