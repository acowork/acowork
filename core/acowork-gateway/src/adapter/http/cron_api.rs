//! Cron management HTTP API handlers (S3.4)
//!
//! Implements the Cron CRUD endpoints:
//! - GET    /api/agents/:id/cron           — list cron entries for an agent
//! - POST   /api/agents/:id/cron           — register a new cron entry
//! - PATCH  /api/agents/:id/cron/:cron_id  — edit schedule/action/params, pause
//! - DELETE /api/agents/:id/cron/:cron_id  — remove a cron entry
//!
//! Reads answer with the entry's *projection*, not just its inputs: `next_run_at`
//! is computed from the schedule at read time and `last_run_at` / `run_count`
//! come from the scheduler's own accounting. Without them a UI can only show a
//! form — "when will this fire, and did it ever?" is the whole question the
//! user has about a schedule, and neither was answerable over HTTP before.

use axum::{
    Json, Router,
    extract::{Path, State},
    routing::{delete, get, patch, post},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::service::cron::{CronEntry, CronEntryPatch};
use crate::http::routes::{ApiError, AppState};

/// Build the cron management router
pub fn cron_routes() -> Router<AppState> {
    Router::new()
        .route("/api/agents/{id}/cron", get(list_crons))
        .route("/api/agents/{id}/cron", post(add_cron))
        .route("/api/agents/{id}/cron/{cron_id}", patch(patch_cron))
        .route("/api/agents/{id}/cron/{cron_id}", delete(remove_cron))
}

// ── Response types ────────────────────────────────────────────────────

/// Cron entry as the API reports it: inputs + projection.
#[derive(Serialize)]
pub struct CronEntryResponse {
    pub id: String,
    pub agent_id: String,
    pub schedule: String,
    pub action: String,
    pub params: serde_json::Value,
    pub enabled: bool,
    /// RFC3339. `None` = this entry will never fire again (paused, exhausted
    /// by `max_runs`, past `expires_at`, or an expression the scanner cannot
    /// reach within its horizon) — the UI shows "—" rather than a guess.
    pub next_run_at: Option<String>,
    /// RFC3339, last time it actually fired.
    pub last_run_at: Option<String>,
    pub run_count: u32,
    pub max_runs: Option<u32>,
    /// Unix millis.
    pub expires_at: Option<i64>,
}

impl CronEntryResponse {
    fn from_entry(entry: &CronEntry, now: DateTime<Utc>) -> Self {
        Self {
            id: entry.id.clone(),
            agent_id: entry.agent_id.clone(),
            schedule: entry.schedule.clone(),
            action: entry.action.clone(),
            params: entry.params.clone(),
            enabled: entry.enabled,
            next_run_at: entry.next_run_after(now).map(|t| t.to_rfc3339()),
            last_run_at: entry.last_run_at.map(|t| t.to_rfc3339()),
            run_count: entry.run_count,
            max_runs: entry.max_runs,
            expires_at: entry.expires_at,
        }
    }
}

/// Cron list response
#[derive(Serialize)]
pub struct CronListResponse {
    pub agent_id: String,
    pub entries: Vec<CronEntryResponse>,
}

/// Add cron request
///
/// `timezone` follows [`crate::service::cron`]'s rules: `None`/`"utc"` matches UTC (what
/// legacy entries and manifest triggers always did), `"local"` matches the
/// Gateway host's wall clock — which is what the Desktop sends, because a user
/// typing `0 9 * * *` means their 9 a.m.
#[derive(Deserialize)]
pub struct AddCronRequest {
    /// Cron schedule expression (5-field)
    pub schedule: String,
    /// Action to fire when the schedule triggers
    pub action: String,
    /// Params to include in the IntentReceived
    #[serde(default = "default_params")]
    pub params: serde_json::Value,
    /// Start paused: the entry exists but does not fire.
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    /// Stop after this many executions (None = unlimited).
    #[serde(default)]
    pub max_runs: Option<u32>,
    /// Expiry timestamp in Unix millis (None = never).
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub timezone: Option<String>,
}

fn default_params() -> serde_json::Value {
    serde_json::json!({})
}

fn default_enabled() -> bool {
    true
}

/// Edit request — every field optional, `None` = leave unchanged.
#[derive(Deserialize)]
pub struct UpdateCronRequest {
    pub schedule: Option<String>,
    pub action: Option<String>,
    pub params: Option<serde_json::Value>,
    pub enabled: Option<bool>,
}

/// Generic message response
#[derive(Serialize)]
pub struct MessageResponse {
    pub message: String,
}

// ── Handlers ──────────────────────────────────────────────────────────

async fn require_installed(state: &AppState, agent_id: &str) -> Result<(), ApiError> {
    if state.cron.agent_installed(agent_id).await {
        Ok(())
    } else {
        Err(ApiError::not_found(&format!(
            "Agent not found: {}",
            agent_id
        )))
    }
}

/// `GET /api/agents/:id/cron` — list cron entries for an agent
pub async fn list_crons(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
) -> Result<Json<CronListResponse>, ApiError> {
    require_installed(&state, &agent_id).await?;

    let now = Utc::now();
    let entries = state
        .cron
        .list_for_agent(&agent_id)
        .await
        .iter()
        .map(|e| CronEntryResponse::from_entry(e, now))
        .collect();

    Ok(Json(CronListResponse { agent_id, entries }))
}

/// `POST /api/agents/:id/cron` — register a new cron entry
pub async fn add_cron(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
    Json(body): Json<AddCronRequest>,
) -> Result<Json<CronEntryResponse>, ApiError> {
    require_installed(&state, &agent_id).await?;

    let entry = state
        .cron
        .add(
            &agent_id,
            &body.schedule,
            &body.action,
            body.params.clone(),
            body.timezone.clone(),
            body.enabled,
            body.max_runs,
            body.expires_at,
        )
        .await
        .map_err(|e| {
            if e.contains("vanished") {
                ApiError::internal(&e)
            } else {
                ApiError::bad_request(&e)
            }
        })?;

    tracing::info!(
        "Cron registered via HTTP API: agent={} cron_id={} schedule={}",
        agent_id,
        entry.id,
        entry.schedule
    );

    Ok(Json(CronEntryResponse::from_entry(&entry, Utc::now())))
}

/// `PATCH /api/agents/:id/cron/:cron_id` — edit or pause one entry
pub async fn patch_cron(
    State(state): State<AppState>,
    Path((agent_id, cron_id)): Path<(String, String)>,
    Json(body): Json<UpdateCronRequest>,
) -> Result<Json<CronEntryResponse>, ApiError> {
    require_installed(&state, &agent_id).await?;

    let entry = state
        .cron
        .patch(
            &agent_id,
            &cron_id,
            CronEntryPatch {
                schedule: body.schedule,
                action: body.action,
                params: body.params,
                enabled: body.enabled,
            },
        )
        .await
        .map_err(|e| {
            if e.contains("not found") {
                ApiError::not_found(&e)
            } else {
                ApiError::bad_request(&e)
            }
        })?;

    Ok(Json(CronEntryResponse::from_entry(&entry, Utc::now())))
}

/// `DELETE /api/agents/:id/cron/:cron_id` — remove a cron entry
pub async fn remove_cron(
    State(state): State<AppState>,
    Path((agent_id, cron_id)): Path<(String, String)>,
) -> Result<Json<MessageResponse>, ApiError> {
    require_installed(&state, &agent_id).await?;

    state
        .cron
        .remove(&agent_id, &cron_id)
        .await
        .map_err(|e| ApiError::not_found(&e))?;

    tracing::info!(
        "Cron removed via HTTP API: agent={} cron_id={}",
        agent_id,
        cron_id
    );

    Ok(Json(MessageResponse {
        message: format!("Cron entry '{}' removed from agent '{}'", cron_id, agent_id),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::auth::HttpAuth;
    use crate::startup::state::{AgentInfo, GatewayState};
    use std::sync::Arc;
    use tokio::sync::RwLock;

    /// AppState with one installed instance so `require_installed` + DI cron pass.
    async fn state_with_agent(instance_id: &str) -> AppState {
        let dir = crate::test_support::unique_temp_dir("cron-api-di");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let gw = Arc::new(RwLock::new(GatewayState::new(&dir.to_string_lossy())));
        let toml = r#"
            agent_id = "com.example.weather"
            version = "1.0.0"
            name = "Weather"
            description = "t"
            author = "t"
            runtime_version = "0.1.0"
            [llm]
            provider = "openai"
            model = "gpt-4"
        "#;
        let manifest = acowork_core::AgentManifest::from_toml(toml).unwrap();
        gw.write().await.add_installed(AgentInfo {
            instance_id: instance_id.to_string(),
            agent_id: "com.example.weather".to_string(),
            version: "1.0.0".to_string(),
            name: "Weather".to_string(),
            install_path: "/tmp/weather".to_string(),
            manifest,
            node_id: "local".to_string(),
        });
        AppState::new(gw, Arc::new(HttpAuth::new(false)))
    }

    #[tokio::test]
    async fn cron_http_handlers_roundtrip_through_cron_service_slot() {
        let instance = "1f0c9a5e-7d2b-4c6a-8e31-0b6c5d4e3f21";
        let state = state_with_agent(instance).await;

        let missing = list_crons(State(state.clone()), Path("unknown".into())).await;
        assert!(missing.is_err(), "unknown agent must 404 via CronService");

        let added = add_cron(
            State(state.clone()),
            Path(instance.into()),
            Json(AddCronRequest {
                schedule: "0 * * * *".into(),
                action: "hourly".into(),
                params: serde_json::json!({}),
                enabled: true,
                max_runs: None,
                expires_at: None,
                timezone: None,
            }),
        )
        .await
        .expect("add via DI")
        .0;
        assert_eq!(added.action, "hourly");
        assert!(added.enabled);

        let listed = list_crons(State(state.clone()), Path(instance.into()))
            .await
            .expect("list via DI")
            .0;
        assert_eq!(listed.entries.len(), 1);
        assert_eq!(listed.entries[0].id, added.id);

        let patched = patch_cron(
            State(state.clone()),
            Path((instance.into(), added.id.clone())),
            Json(UpdateCronRequest {
                schedule: None,
                action: None,
                params: None,
                enabled: Some(false),
            }),
        )
        .await
        .expect("patch via DI")
        .0;
        assert!(!patched.enabled);

        let _ = remove_cron(
            State(state.clone()),
            Path((instance.into(), added.id.clone())),
        )
        .await
        .expect("remove via DI");
        let empty = list_crons(State(state), Path(instance.into()))
            .await
            .expect("list after remove")
            .0;
        assert!(empty.entries.is_empty());
    }

    #[test]
    fn test_add_cron_request_deserialization() {
        let json = r#"{"schedule": "0 * * * *", "action": "hourly_check"}"#;
        let req: AddCronRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.schedule, "0 * * * *");
        assert_eq!(req.action, "hourly_check");
        assert!(req.params.is_object());
        assert!(req.enabled, "an entry created without the flag fires");
        assert_eq!(req.max_runs, None);
    }

    #[test]
    fn test_add_cron_request_with_params() {
        let json =
            r#"{"schedule": "*/15 * * * *", "action": "health", "params": {"type": "ping"}}"#;
        let req: AddCronRequest = serde_json::from_str(json).unwrap();
        assert_eq!(req.params["type"], "ping");
    }

    #[test]
    fn test_update_cron_request_is_all_optional() {
        let req: UpdateCronRequest = serde_json::from_str(r#"{"enabled": false}"#).unwrap();
        assert_eq!(req.enabled, Some(false));
        assert!(req.schedule.is_none(), "an omitted field must not clear");
    }

    #[test]
    fn test_cron_entry_response_serialization() {
        let entry = CronEntryResponse {
            id: "cron-1".to_string(),
            agent_id: "com.example.weather".to_string(),
            schedule: "0 * * * *".to_string(),
            action: "hourly_check".to_string(),
            params: serde_json::json!({}),
            enabled: true,
            next_run_at: Some("2026-04-24T10:00:00+00:00".to_string()),
            last_run_at: None,
            run_count: 0,
            max_runs: None,
            expires_at: None,
        };
        let json = serde_json::to_string(&entry).unwrap();
        assert!(json.contains("cron-1"));
        assert!(json.contains("\"enabled\":true"));
        assert!(json.contains("next_run_at"));
        assert!(json.contains("\"last_run_at\":null"));
    }
}
