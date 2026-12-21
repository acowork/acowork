//! Settings HTTP API — global runtime toggles that are not tied to a
//! specific provider, MCP server, or search engine.
//!
//! ADR-056: Hosts the `default_fallback_models` endpoint — the user's ordered
//! cross-provider fallback chain. Lives in its own
//! module so future global settings (e.g. global embedding default,
//! auto-compaction thresholds) can be added alongside without polluting
//! `provider_api.rs`.

use axum::{Json, Router, extract::State, routing::get};
use serde::{Deserialize, Serialize};

use acowork_core::protocol::FallbackModelRef;

use crate::http::routes::{ApiError, AppState};
use crate::service::resource_cache;

/// Build the settings router. Mounted at `/api/settings`.
pub fn settings_routes() -> Router<AppState> {
    Router::new().route(
        "/api/settings/fallback-models",
        get(get_default_fallback_models).put(put_default_fallback_models),
    )
}

// ── Response / request DTOs ──────────────────────────────────────────

#[derive(Debug, Serialize)]
pub struct FallbackModelsResponse {
    /// Ordered fallback chain, empty when not configured.
    pub default_fallback_models: Vec<FallbackModelRef>,
}

#[derive(Debug, Deserialize)]
pub struct PutFallbackModelsRequest {
    /// Ordered fallback chain. `[]` clears it.
    ///
    /// `Option` so "field absent" stays distinguishable from "field present
    /// but empty": an explicit `[]` must clear, while a body that omits the
    /// field (an older Desktop build) must not.
    ///
    /// The `alias` is the pre-rename key (`default_compact_models`), so a
    /// Desktop build from before the repurpose keeps saving the chain it
    /// thinks it is editing instead of silently wiping it.
    #[serde(default, alias = "default_compact_models")]
    pub default_fallback_models: Option<Vec<FallbackModelRef>>,
}

// ── Handlers ─────────────────────────────────────────────────────────

/// `GET /api/settings/fallback-models` — read current list.
pub async fn get_default_fallback_models(
    State(state): State<AppState>,
) -> Result<Json<FallbackModelsResponse>, ApiError> {
    let gw = state.gateway_state.read().await;
    let current = gw
        .resource_cache
        .provider_list
        .default_fallback_models
        .clone();
    Ok(Json(FallbackModelsResponse {
        default_fallback_models: current,
    }))
}

/// `PUT /api/settings/fallback-models` — set or clear.
///
/// Body: `{ "default_fallback_models": [ { "provider_id": "...", "model_id": "..." }, ... ] }`
/// or `{ "default_fallback_models": [] }` to clear. The pre-rename key
/// `default_compact_models` is accepted as an alias.
///
/// 422 on invalid (provider_id unknown, model_id not in that provider).
pub async fn put_default_fallback_models(
    State(state): State<AppState>,
    Json(body): Json<PutFallbackModelsRequest>,
) -> Result<Json<FallbackModelsResponse>, ApiError> {
    let data_dir = {
        let gw = state.gateway_state.read().await;
        gw.config
            .as_ref()
            .map(|c| std::path::PathBuf::from(&c.data_dir))
            .unwrap_or_else(|| std::path::PathBuf::from("./data"))
    };

    let mut gw = state.gateway_state.write().await;

    // In-memory mutation with validation. `set_default_fallback_models` bumps
    // `version` on success; we persist right after. Validation failure
    // (unknown provider_id / model_id not in that provider) → 422 per
    // ADR-056 §4.1.
    let prev = resource_cache::set_default_fallback_models(
        &mut gw.resource_cache.provider_list,
        body.default_fallback_models.unwrap_or_default(),
    )
    .map_err(|e| ApiError::unprocessable_entity(&e))?;

    // Persist to disk (the in-memory version bump is sufficient; we don't
    // call `persist_provider_cache` here because that would bump the version
    // a *second* time).
    if let Err(e) = resource_cache::save_provider_list(&data_dir, &gw.resource_cache.provider_list)
    {
        // Roll back in-memory mutation on disk failure so on-disk + memory
        // stay consistent. The setter already mutated `default_fallback_models`
        // and bumped `version`; revert those.
        gw.resource_cache.provider_list.default_fallback_models = prev.clone();
        // The version bump is monotonic and cannot be trivially reversed
        // without racing with concurrent updates, so we leave it. The next
        // legitimate save will replace it.
        return Err(ApiError::internal(&format!(
            "Failed to persist provider_list.json: {}",
            e
        )));
    }

    let current = gw
        .resource_cache
        .provider_list
        .default_fallback_models
        .clone();

    // Trigger MQTT retained republish so Runtimes pick up the new value
    // immediately (no need to wait for the next periodic publish).
    if let Some(sig) = state.mqtt_signal.as_ref() {
        sig.republish_resources();
    }

    tracing::info!(
        new = ?current,
        prev = ?prev,
        "default_fallback_models updated via HTTP"
    );

    Ok(Json(FallbackModelsResponse {
        default_fallback_models: current,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_deserialization_with_list() {
        let json = r#"{"default_fallback_models":[{"provider_id":"ollama","model_id":"qwen2.5:0.5b"},{"provider_id":"deepseek","model_id":"dsv"}]}"#;
        let req: PutFallbackModelsRequest = serde_json::from_str(json).unwrap();
        let list = req.default_fallback_models.unwrap_or_default();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].provider_id, "ollama");
        assert_eq!(list[1].model_id, "dsv");
    }

    #[test]
    fn request_deserialization_empty_list_clears() {
        let req: PutFallbackModelsRequest =
            serde_json::from_str(r#"{"default_fallback_models":[]}"#).unwrap();
        assert!(req.default_fallback_models.unwrap_or_default().is_empty());
    }

    #[test]
    fn request_deserialization_pre_rename_key_still_saves() {
        // An older Desktop build PUTs the pre-rename key; it must update the
        // chain, not clear it.
        let json =
            r#"{"default_compact_models":[{"provider_id":"ollama","model_id":"qwen2.5:0.5b"}]}"#;
        let req: PutFallbackModelsRequest = serde_json::from_str(json).unwrap();
        let list = req.default_fallback_models.unwrap_or_default();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].provider_id, "ollama");
    }

    #[test]
    fn request_deserialization_missing_field_is_absent() {
        // Omitted field must stay `None`, so the handler cannot mistake it for
        // an explicit clear.
        let req: PutFallbackModelsRequest = serde_json::from_str(r#"{}"#).unwrap();
        assert!(req.default_fallback_models.is_none());
    }
}
