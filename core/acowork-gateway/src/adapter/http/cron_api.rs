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
    let gw = state.gateway_state.read().await;
    if gw.is_installed(agent_id) {
        Ok(())
    } else {
        Err(ApiError::not_found(&format!(
            "Agent not found: {}",
            agent_id
        )))
    }
}

/// Persist one entry (best-effort — the in-memory scheduler is the live copy).
async fn persist(state: &AppState, entry: &CronEntry) {
    let store = {
        let gw = state.gateway_state.read().await;
        gw.cron_store.clone()
    };
    let Some(store) = store else {
        return;
    };
    let stored = entry.to_stored();
    let id = stored.id.clone();
    tokio::task::spawn_blocking(move || {
        if let Err(e) = store.upsert(&stored) {
            tracing::warn!("Failed to persist cron entry {}: {}", id, e);
        }
    })
    .await
    .ok();
}

/// `GET /api/agents/:id/cron` — list cron entries for an agent
pub async fn list_crons(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
) -> Result<Json<CronListResponse>, ApiError> {
    require_installed(&state, &agent_id).await?;

    let now = Utc::now();
    let entries = {
        let gw = state.gateway_state.read().await;
        gw.cron_scheduler
            .entries_for_agent(&agent_id)
            .into_iter()
            .map(|e| CronEntryResponse::from_entry(e, now))
            .collect()
    };

    Ok(Json(CronListResponse { agent_id, entries }))
}

/// `POST /api/agents/:id/cron` — register a new cron entry
pub async fn add_cron(
    State(state): State<AppState>,
    Path(agent_id): Path<String>,
    Json(body): Json<AddCronRequest>,
) -> Result<Json<CronEntryResponse>, ApiError> {
    require_installed(&state, &agent_id).await?;

    let entry = {
        let mut gw = state.gateway_state.write().await;
        let cron_id = gw
            .cron_scheduler
            .register_full(
                &agent_id,
                &body.schedule,
                &body.action,
                body.params.clone(),
                body.timezone.clone(),
                0,
                60,
                body.max_runs,
                body.expires_at,
            )
            .map_err(|e| ApiError::bad_request(&format!("Invalid cron schedule: {}", e)))?;
        if !body.enabled {
            gw.cron_scheduler.set_enabled(&cron_id, false);
        }
        gw.cron_scheduler
            .get(&cron_id)
            .cloned()
            .ok_or_else(|| ApiError::internal("registered cron entry vanished"))?
    };

    persist(&state, &entry).await;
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

    let entry = {
        let mut gw = state.gateway_state.write().await;
        // Ownership check before any write: the id is global, the path is
        // scoped, and a mismatched pair must not edit someone else's entry.
        match gw.cron_scheduler.get(&cron_id) {
            Some(e) if e.agent_id == agent_id => {}
            // Someone else's entry is reported as absent, not as forbidden:
            // a 403 here would confirm that id exists on another agent.
            Some(_) | None => {
                return Err(ApiError::not_found(&format!(
                    "Cron entry not found: {}",
                    cron_id
                )));
            }
        }
        gw.cron_scheduler
            .update_entry(
                &cron_id,
                CronEntryPatch {
                    schedule: body.schedule,
                    action: body.action,
                    params: body.params,
                    enabled: body.enabled,
                },
            )
            .map_err(|e| ApiError::bad_request(&format!("Invalid cron schedule: {}", e)))?
            .ok_or_else(|| ApiError::not_found(&format!("Cron entry not found: {}", cron_id)))?
    };

    persist(&state, &entry).await;
    Ok(Json(CronEntryResponse::from_entry(&entry, Utc::now())))
}

/// `DELETE /api/agents/:id/cron/:cron_id` — remove a cron entry
pub async fn remove_cron(
    State(state): State<AppState>,
    Path((agent_id, cron_id)): Path<(String, String)>,
) -> Result<Json<MessageResponse>, ApiError> {
    require_installed(&state, &agent_id).await?;

    // Remove from scheduler (ownership-checked: an entry belonging to another
    // agent keeps its id and answers 404 here rather than being deleted).
    let removed = {
        let mut gw = state.gateway_state.write().await;
        match gw.cron_scheduler.get(&cron_id) {
            Some(e) if e.agent_id == agent_id => gw.cron_scheduler.unregister(&cron_id),
            _ => false,
        }
    };

    if !removed {
        return Err(ApiError::not_found(&format!(
            "Cron entry not found: {}",
            cron_id
        )));
    }

    // Remove from CronStore (P1-9 fix: spawn_blocking)
    {
        let store_opt = {
            let gw = state.gateway_state.read().await;
            gw.cron_store.clone()
        };
        if let Some(store) = store_opt {
            let cron_id_clone = cron_id.clone();
            tokio::task::spawn_blocking(move || {
                if let Err(e) = store.delete(&cron_id_clone) {
                    tracing::warn!(
                        "Failed to delete cron entry {} from store: {}",
                        cron_id_clone,
                        e
                    );
                }
            })
            .await
            .ok();
        }
    }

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
