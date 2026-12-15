//! Instance identity routes: the avatar the user picked and the name this
//! agent is called by.
//!
//! # Where the data lives
//!
//! `{work_dir}/config/agent_config.json` — the instance's own settings
//! file, written by the Runtime and by nothing else. `{work_dir}` is the
//! Runtime's work dir (`{packages}/{agent_id}/{instance_id}/workspace`),
//! so the avatar and the name sit next to the temperature and the context
//! window they are configured beside, in a file an upgrade cannot touch
//! (upgrade replaces the package content and preserves `workspace/`).
//!
//! This module used to own a separate `{instance_id}.overrides.json`
//! **sibling of the package dir**. Two problems with that: a settings file
//! outside the directory of the thing it configures, and a second place a
//! name could come from — the "display name" override — which is exactly
//! how an agent ended up called one thing by humans and another by itself.
//! One settings file, one name.
//!
//! | Method | Path                          | Handler               |
//! |--------|-------------------------------|-----------------------|
//! | GET    | `/agents/{id}/avatar-config`  | [`get_avatar_config`] |
//! | PUT    | `/agents/{id}/avatar-config`  | [`put_avatar_config`] |
//!
//! Serving the image **bytes** is NOT here: the package (`assets/*`,
//! `manifest.avatar`) belongs to the node, which is the package manager
//! and is up whether or not this process is. A second copy of those reads
//! here would be a second code path to keep in sync — the mistake this
//! module's history is made of.

#[cfg(test)]
use acowork_core::avatar::has_avatar_extension;
use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::get,
};
use serde::{Deserialize, Serialize};

use crate::adapter::http::server::HttpState;

// ── Wire types ────────────────────────────────────────────────────────

/// `GET/PUT /agents/{id}/avatar-config` response — the **effective**
/// avatar and name (what the UI renders), plus where the avatar came from.
///
/// `name` is the instance's one name (`agent_config.json` `name`,
/// materialized from the package name on first boot) — the same string the
/// agent is told about itself and the same one every peer sees.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AvatarConfigResponse {
    pub agent_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub avatar: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub builtin_avatar: Option<String>,
    /// The instance's name. Always present: it is materialized on first
    /// boot, so an empty value here can only mean "the config file is
    /// missing", which this route reports rather than hides.
    pub name: String,
    /// `"config"` | `"manifest"` | `"fallback"` — where the avatar came from.
    pub source: String,
}

/// `PUT /agents/{id}/avatar-config` body.
///
/// Semantics per field: absent/`null` = leave unchanged; `""` = clear the
/// pick (fall back to the package default); any other value = set it.
/// Setting `avatar` clears `builtin_avatar` and vice versa.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpdateAvatarConfigRequest {
    #[serde(default)]
    pub avatar: Option<String>,
    #[serde(default)]
    pub builtin_avatar: Option<String>,
    /// Replaces the instance's name. Absent = unchanged; `""` is rejected
    /// (an agent always has a name — there is no unnamed instance to fall
    /// back to).
    #[serde(default)]
    pub name: Option<String>,
}

// ── Router ────────────────────────────────────────────────────────────

/// The avatar routes (see module docs).
pub(crate) fn avatar_routes() -> Router<HttpState> {
    Router::new().route(
        "/agents/{id}/avatar-config",
        get(get_avatar_config).put(put_avatar_config),
    )
}

// ── Handlers ──────────────────────────────────────────────────────────

/// `GET /agents/{id}/avatar-config` — effective avatar + name.
async fn get_avatar_config(State(state): State<HttpState>, Path(id): Path<String>) -> Response {
    if !state.instance_matches(&id) {
        return instance_mismatch(&state, &id);
    }
    use crate::service::AvatarConfigService;
    match crate::middleware::domain::RuntimeAvatarConfigService.effective(
        &state.instance_id,
        &state.package_dir,
        &state.work_dir,
    ) {
        Ok(view) => Json(AvatarConfigResponse {
            agent_id: view.agent_id,
            avatar: view.avatar,
            builtin_avatar: view.builtin_avatar,
            name: view.name,
            source: view.source,
        })
        .into_response(),
        Err(e) => error(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", e),
    }
}

/// `PUT /agents/{id}/avatar-config` — persist the user's pick.
///
/// The single HTTP writer of `agent_config.json`; the `name` field it
/// forwards is written by
/// [`apply_name`](crate::service::instance_identity::apply_name) — the same
/// use case the agent's own rename tool calls, so the file keeps one writer
/// per field (ADR-111) whichever door the change came through. The Gateway
/// reverse-proxies this route and does not choose the value: it re-reads the
/// instance's inventory (which the Node rebuilds from this same file) for its
/// list view. One file, one writer, one projection.
async fn put_avatar_config(
    State(state): State<HttpState>,
    Path(id): Path<String>,
    Json(req): Json<UpdateAvatarConfigRequest>,
) -> Response {
    if !state.instance_matches(&id) {
        return instance_mismatch(&state, &id);
    }

    use crate::service::{AvatarConfigService, AvatarPatch, AvatarWriteError};
    let patch = AvatarPatch {
        avatar: req.avatar,
        builtin_avatar: req.builtin_avatar,
        name: req.name,
    };
    match crate::middleware::domain::RuntimeAvatarConfigService
        .update(
            &state.instance_id,
            &state.package_dir,
            &state.work_dir,
            &state.agent_core,
            patch,
        )
        .await
    {
        Ok(view) => Json(AvatarConfigResponse {
            agent_id: view.agent_id,
            avatar: view.avatar,
            builtin_avatar: view.builtin_avatar,
            name: view.name,
            source: view.source,
        })
        .into_response(),
        Err(AvatarWriteError::NameClear) => error(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "name cannot be cleared: an agent always has a name".to_string(),
        ),
        Err(AvatarWriteError::NameInvalid(message) | AvatarWriteError::Invalid(message)) => {
            error(StatusCode::BAD_REQUEST, "bad_request", message)
        }
        Err(AvatarWriteError::Persist(message)) => {
            tracing::warn!(error = %message, "avatar-config: failed to persist agent_config.json");
            error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
                format!("Failed to persist agent_config.json: {message}"),
            )
        }
        Err(AvatarWriteError::Effective(message)) => {
            error(StatusCode::INTERNAL_SERVER_ERROR, "internal_error", message)
        }
    }
}

#[cfg(test)]
fn resolve_effective_avatar(
    cfg: &crate::middleware::domain::agent::agent_config::AgentConfig,
    manifest: &acowork_core::AgentManifest,
    package_dir: &std::path::Path,
) -> (Option<String>, Option<String>, &'static str) {
    crate::middleware::domain::agent::avatar_config_impl::resolve_effective_avatar(cfg, manifest, package_dir)
}

// ── Helpers ───────────────────────────────────────────────────────────

fn instance_mismatch(state: &HttpState, id: &str) -> Response {
    error(
        StatusCode::NOT_FOUND,
        "instance_id_mismatch",
        format!(
            "path '{id}' is not this runtime's instance id '{}'",
            state.instance_id
        ),
    )
}

fn error(status: StatusCode, code: &str, message: String) -> Response {
    (
        status,
        Json(serde_json::json!({ "error": code, "message": message })),
    )
        .into_response()
}

// ── Tests ─────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_whitelist_is_case_insensitive() {
        assert!(has_avatar_extension("assets/avatar.PNG"));
        assert!(has_avatar_extension("avatar-01.webp"));
        assert!(!has_avatar_extension("assets/evil.sh"));
        assert!(!has_avatar_extension("assets/noext"));
    }

    #[test]
    fn avatar_pick_beats_manifest_and_reports_its_source() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-avatar-resolve-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("assets/avatar-02.png"), b"png").unwrap();

        let mut cfg = crate::middleware::domain::agent::agent_config::AgentConfig::default();
        let mut manifest = acowork_core::AgentManifest::from_toml(
            r#"
            agent_id = "com.test.weather"
            version = "1.0.0"
            name = "Weather"
            description = "Test"
            author = "test"
            runtime_version = "0.1.0"
            avatar = "assets/avatar.jpg"
            [llm]
            provider = "openai"
            model = "gpt-4"
        "#,
        )
        .unwrap();

        assert_eq!(
            resolve_effective_avatar(&cfg, &manifest, &dir),
            (
                Some("assets/avatar.jpg".to_string()),
                None,
                "manifest"
            )
        );

        cfg.avatar = Some("assets/avatar-02.png".to_string());
        assert_eq!(
            resolve_effective_avatar(&cfg, &manifest, &dir),
            (
                Some("assets/avatar-02.png".to_string()),
                None,
                "config"
            )
        );

        // No packaged default and no pick: the client's own fallback applies.
        manifest.avatar = None;
        cfg.avatar = None;
        assert_eq!(
            resolve_effective_avatar(&cfg, &manifest, &dir),
            (None, None, "fallback")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_config_avatar_falls_through_to_manifest() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-avatar-missing-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        // Package ships the new default only — the stale config path is gone.
        std::fs::write(dir.join("assets/avatar.jpg"), b"jpg").unwrap();

        let cfg = crate::middleware::domain::agent::agent_config::AgentConfig {
            avatar: Some("assets/avatar.png".to_string()),
            ..Default::default()
        };
        let manifest = acowork_core::AgentManifest::from_toml(
            r#"
            agent_id = "com.test.weather"
            version = "2.0.0"
            name = "Weather"
            description = "Test"
            author = "test"
            runtime_version = "0.1.0"
            avatar = "assets/avatar.jpg"
            [llm]
            provider = "openai"
            model = "gpt-4"
        "#,
        )
        .unwrap();

        assert_eq!(
            resolve_effective_avatar(&cfg, &manifest, &dir),
            (
                Some("assets/avatar.jpg".to_string()),
                None,
                "manifest"
            )
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn present_config_avatar_still_beats_manifest() {
        let dir = std::env::temp_dir().join(format!(
            "acowork-avatar-present-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("assets/avatar-02.png"), b"png").unwrap();
        std::fs::write(dir.join("assets/avatar.jpg"), b"jpg").unwrap();

        let cfg = crate::middleware::domain::agent::agent_config::AgentConfig {
            avatar: Some("assets/avatar-02.png".to_string()),
            ..Default::default()
        };
        let manifest = acowork_core::AgentManifest::from_toml(
            r#"
            agent_id = "com.test.weather"
            version = "2.0.0"
            name = "Weather"
            description = "Test"
            author = "test"
            runtime_version = "0.1.0"
            avatar = "assets/avatar.jpg"
            [llm]
            provider = "openai"
            model = "gpt-4"
        "#,
        )
        .unwrap();

        assert_eq!(
            resolve_effective_avatar(&cfg, &manifest, &dir),
            (
                Some("assets/avatar-02.png".to_string()),
                None,
                "config"
            )
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
