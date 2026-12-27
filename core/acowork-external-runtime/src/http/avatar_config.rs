//! `GET/PUT /agents/{id}/avatar-config` — instance name + avatar for external
//! track (same wire shape as Host runtime; design 40 keeps identity Host-owned).
//!
//! Persists into `{work_dir}/config/agent_config.json`. Node's reverse proxy
//! republishes inventory after a successful PUT (same hook as builtin).

use acowork_core::avatar::{has_avatar_extension, AVATAR_EXTENSIONS};
use acowork_runtime::middleware::domain::agent::config::{
    load_agent_config, update_agent_config, AgentConfig,
};
use acowork_runtime::service::instance_identity::{validate_name, IdentityError};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use std::path::{Path as FsPath, PathBuf};

use super::AppState;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AvatarConfigResponse {
    pub agent_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub builtin_avatar: Option<String>,
    pub name: String,
    pub source: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateAvatarConfigRequest {
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub builtin_avatar: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
}

enum Field {
    Unchanged,
    Clear,
    Set(String),
}

fn normalize(value: &Option<String>) -> Field {
    match value {
        None => Field::Unchanged,
        Some(v) if v.trim().is_empty() => Field::Clear,
        Some(v) => Field::Set(v.trim().to_string()),
    }
}

fn is_plausible_builtin_avatar_id(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    match lower.strip_prefix("icon-") {
        Some(num) => num.parse::<u32>().is_ok_and(|n| (1..=99).contains(&n)),
        None => lower.parse::<u32>().is_ok_and(|n| (1..=99).contains(&n)),
    }
}

fn load_package_manifest(
    package_dir: &Option<PathBuf>,
) -> Option<acowork_core::AgentManifest> {
    let dir = package_dir.as_ref()?;
    let path = dir.join("manifest.toml");
    let raw = std::fs::read_to_string(path).ok()?;
    acowork_core::AgentManifest::from_toml(&raw).ok()
}

fn package_name(package_dir: &Option<PathBuf>) -> Option<String> {
    load_package_manifest(package_dir).map(|m| m.name)
}

fn package_avatar(package_dir: &Option<PathBuf>) -> (Option<String>, Option<String>) {
    match load_package_manifest(package_dir) {
        Some(m) => (m.avatar.clone(), m.builtin_avatar.clone()),
        None => (None, None),
    }
}

fn avatar_asset_exists(package_dir: &FsPath, relative: &str) -> bool {
    if relative.trim().is_empty() {
        return false;
    }
    let rel = FsPath::new(relative);
    if rel.is_absolute() {
        return false;
    }
    if rel
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return false;
    }
    package_dir.join(relative).is_file()
}

fn resolve_effective(
    cfg: &AgentConfig,
    package_dir: &Option<PathBuf>,
) -> (Option<String>, Option<String>, &'static str) {
    let config_avatar = cfg
        .avatar
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|path| {
            package_dir
                .as_ref()
                .map(|d| avatar_asset_exists(d, path))
                .unwrap_or(true)
        })
        .map(|s| s.to_string());
    let config_builtin = cfg
        .builtin_avatar
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());

    if config_avatar.is_some() || config_builtin.is_some() {
        let builtin = if config_avatar.is_none() {
            config_builtin
        } else {
            None
        };
        return (config_avatar, builtin, "config");
    }
    let (manifest_avatar, manifest_builtin) = package_avatar(package_dir);
    if manifest_avatar.is_some() || manifest_builtin.is_some() {
        return (manifest_avatar, manifest_builtin, "manifest");
    }
    (None, None, "fallback")
}

fn view(state: &AppState) -> Result<AvatarConfigResponse, String> {
    let cfg = load_agent_config(&state.work_dir)?.unwrap_or_default();
    let (avatar, builtin_avatar, source) = resolve_effective(&cfg, &state.package_dir);
    let name = cfg
        .name
        .clone()
        .or_else(|| package_name(&state.package_dir))
        .unwrap_or_else(|| state.instance_id.clone());
    Ok(AvatarConfigResponse {
        agent_id: state.instance_id.clone(),
        avatar,
        builtin_avatar,
        name,
        source: source.to_string(),
    })
}

fn error_json(status: StatusCode, code: &str, message: impl Into<String>) -> Response {
    (
        status,
        Json(serde_json::json!({
            "error": code,
            "message": message.into(),
        })),
    )
        .into_response()
}

fn instance_mismatch(state: &AppState, id: &str) -> Response {
    error_json(
        StatusCode::NOT_FOUND,
        "not_found",
        format!(
            "agent id `{id}` does not match this runtime instance `{}`",
            state.instance_id
        ),
    )
}

async fn get_avatar_config(State(state): State<AppState>, Path(id): Path<String>) -> Response {
    if id != state.instance_id {
        return instance_mismatch(&state, &id);
    }
    match view(&state) {
        Ok(body) => Json(body).into_response(),
        Err(e) => error_json(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", e),
    }
}

async fn put_avatar_config(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(req): Json<UpdateAvatarConfigRequest>,
) -> Response {
    if id != state.instance_id {
        return instance_mismatch(&state, &id);
    }

    let written = update_agent_config(&state.work_dir, |cfg| -> Result<(), IdentityError> {
        match normalize(&req.avatar) {
            Field::Unchanged => {}
            Field::Clear => cfg.avatar = None,
            Field::Set(value) => {
                if !has_avatar_extension(&value) {
                    return Err(IdentityError::Invalid(format!(
                        "Invalid avatar path '{value}': only {} are allowed",
                        AVATAR_EXTENSIONS.join(", ")
                    )));
                }
                cfg.avatar = Some(value);
                cfg.builtin_avatar = None;
            }
        }
        match normalize(&req.builtin_avatar) {
            Field::Unchanged => {}
            Field::Clear => cfg.builtin_avatar = None,
            Field::Set(value) => {
                if !is_plausible_builtin_avatar_id(&value) {
                    return Err(IdentityError::Invalid(format!(
                        "Invalid builtin_avatar '{value}': expected 'icon-NN' or 1-99"
                    )));
                }
                cfg.builtin_avatar = Some(value);
                cfg.avatar = None;
            }
        }
        match normalize(&req.name) {
            Field::Unchanged => {}
            Field::Clear => {
                return Err(IdentityError::Invalid(
                    "name cannot be cleared: an agent always has a name".into(),
                ));
            }
            Field::Set(value) => {
                let name = validate_name(&value)?;
                cfg.name = Some(name);
            }
        }
        Ok(())
    });

    match written {
        Ok(()) => match view(&state) {
            Ok(body) => Json(body).into_response(),
            Err(e) => error_json(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", e),
        },
        Err(IdentityError::Invalid(message)) => {
            error_json(StatusCode::BAD_REQUEST, "bad_request", message)
        }
        Err(IdentityError::Persist(message)) => {
            tracing::warn!(error = %message, "avatar-config: failed to persist agent_config.json");
            error_json(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                format!("Failed to persist agent_config.json: {message}"),
            )
        }
    }
}

pub fn avatar_config_routes(state: AppState) -> Router {
    Router::new()
        .route(
            "/agents/{id}/avatar-config",
            get(get_avatar_config).put(put_avatar_config),
        )
        .with_state(state)
}
