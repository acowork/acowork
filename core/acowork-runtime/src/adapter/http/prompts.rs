//! Runtime prompt endpoints: reload and reset.
//!
//! Prompt and skill files are accessed through the restricted package
//! workspace. This module keeps the two operations that move bytes *out* of the
//! workspace: reload (`file -> live agent`) and reset (`framework default ->
//! file -> live agent`).

use axum::{
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use serde::Serialize;

use crate::adapter::http::server::{
    resolve_setup_package_dir, resolve_setup_prompt_target, HttpState, SetupTargetQuery,
};

/// JSON error envelope for the prompt handlers (reload and reset).
fn err_response(status: StatusCode, code: &str, message: String) -> Response {
    (
        status,
        Json(serde_json::json!({
            "error": code,
            "message": message,
        })),
    )
        .into_response()
}

/// Why a prompt operation could not run, as data rather than as an already-built
/// [`Response`] — clippy is right that a 128-byte axum response has no business
/// living in an `Err`. The handler boundary is the one place that turns this into
/// HTTP.
enum PromptOpError {
    /// The path id is not this runtime's instance.
    InstanceMismatch(String),
    /// `AgentCore` is not bound yet (Phase B has not run).
    NotReady,
    /// The override dispatch itself failed.
    Dispatch(String),
}

impl PromptOpError {
    fn into_response(self) -> Response {
        match self {
            Self::InstanceMismatch(message) => {
                err_response(StatusCode::NOT_FOUND, "instance_id_mismatch", message)
            }
            Self::NotReady => err_response(
                StatusCode::SERVICE_UNAVAILABLE,
                "agent_core_not_ready",
                "AgentCore slot is empty — Phase B has not yet constructed the core".to_string(),
            ),
            Self::Dispatch(message) => err_response(
                StatusCode::UNPROCESSABLE_ENTITY,
                "reload_dispatch_error",
                message,
            ),
        }
    }
}

/// Header gate both prompt endpoints share: the path id must be this runtime's
/// instance, and the `AgentCore` slot must already be bound (Phase B).
fn core_arc(
    state: &HttpState,
    id: &str,
) -> Result<std::sync::Arc<crate::middleware::domain::agent::agent_core::AgentCore>, PromptOpError> {
    if !state.instance_matches(id) {
        return Err(PromptOpError::InstanceMismatch(format!(
            "path `{id}` is not this runtime's instance id `{}`",
            state.instance_id
        )));
    }

    // Clone the canonical `Arc<AgentCore>` out of the late-bind slot. The clone
    // is held for at most a `clone()` — the per-field writes go through the inner
    // `Arc<RwLock<Option<String>>>` handles inside AgentCore, so both locks are
    // never held at once.
    let slot = state.agent_core.read().unwrap();
    slot.clone().ok_or(PromptOpError::NotReady)
}

async fn post_reload_prompts(
    State(state): State<HttpState>,
    Path(id): Path<String>,
    Query(q): Query<SetupTargetQuery>,
) -> Response {
    use crate::service::{PromptOpsService, PromptRuntime};
    if !state.instance_matches(&id) {
        return PromptOpError::InstanceMismatch(format!(
            "path `{id}` is not this runtime's instance id `{}`",
            state.instance_id
        ))
        .into_response();
    }

    // Child Setup: push disk prompts into the child host core when live.
    if let Some(name) = q.name() {
        return reload_child_prompts(&state, name).await;
    }

    let core_arc = match core_arc(&state, &id) {
        Ok(core) => core,
        Err(error) => return error.into_response(),
    };
    let rt = PromptRuntime {
        package_dir: state.package_dir.clone(),
        work_dir: state.work_dir.clone(),
        agent_id: state.agent_id.clone(),
        dispatch: state.dispatch_tx.clone(),
    };
    let ops = crate::middleware::domain::RuntimePromptOpsService;
    match ops.reload_live(&rt, &core_arc).await {
        Ok(system_prompt_reloaded) => (
            StatusCode::OK,
            Json(ReloadPromptsResponse {
                agent_id: state.agent_id.clone(),
                reloaded_count: ops.overridable_count(),
                system_prompt_reloaded,
            }),
        )
            .into_response(),
        Err(crate::service::PromptOpError::Dispatch(message)) => {
            PromptOpError::Dispatch(message).into_response()
        }
    }
}

/// Reload prompts for a Setup-targeted child definition into its live host
/// (disk-only when the host is not constructed yet).
async fn reload_child_prompts(state: &HttpState, name: &str) -> Response {
    // Ensure the definition root resolves (404 unknown names).
    if let Err((status, Json(body))) = resolve_setup_package_dir(state, Some(name)).await {
        return (status, Json(body)).into_response();
    }
    let system_prompt_reloaded = push_child_prompts_live(state, name).await;
    (
        StatusCode::OK,
        Json(ReloadPromptsResponse {
            agent_id: state.agent_id.clone(),
            reloaded_count: if system_prompt_reloaded {
                crate::middleware::domain::package::prompt_builder::OVERRIDABLE_PROMPTS.len()
            } else {
                0
            },
            system_prompt_reloaded,
        }),
    )
        .into_response()
}

/// `POST /agents/{id}/prompts/reset` body. An empty body means "every file the
/// framework ships a default for".
#[derive(Debug, Default, serde::Deserialize)]
struct ResetPromptsRequest {
    /// Files to put back. `None` = the one framework default (`system.md`).
    #[serde(default)]
    files: Option<Vec<String>>,
}

/// Put framework-owned prompt files back to their built-in bytes, on disk, then
/// push them into the live agent.
///
/// ADR-135: the execute package has **no** framework-owned prompt file left
/// (`prompts/chat.md` was the ADR-099 router kernel and is gone), so a reset
/// with no `?subagent=` has nothing to write and answers 409 instead of
/// pretending to have done something. The one resettable prompt is the chat
/// definition's, reached through `?subagent=chat`.
async fn post_reset_prompts(
    State(state): State<HttpState>,
    Path(id): Path<String>,
    Query(q): Query<SetupTargetQuery>,
    Json(request): Json<ResetPromptsRequest>,
) -> Response {
    if !state.instance_matches(&id) {
        return PromptOpError::InstanceMismatch(format!(
            "path `{id}` is not this runtime's instance id `{}`",
            state.instance_id
        ))
        .into_response();
    }

    // Child Setup: reset against the definition root. Only the chat identity of
    // an instance-layer definition is resettable — the domain decides.
    if let Some(name) = q.name() {
        return reset_child_prompts(&state, name, request.files).await;
    }

    err_response(
        StatusCode::CONFLICT,
        "no_framework_prompt",
        "this package has no framework-owned prompt; reset the chat definition with \
         ?subagent=chat"
            .to_string(),
    )
}

async fn reset_child_prompts(
    state: &HttpState,
    name: &str,
    files: Option<Vec<String>>,
) -> Response {
    use crate::service::PromptOpsService;

    // The domain decides what may be reset (chat identity, instance layer
    // only) and does the write; the adapter only builds the envelope.
    let target = match resolve_setup_prompt_target(state, name).await {
        Ok(t) => t,
        Err((status, Json(body))) => return (status, Json(body)).into_response(),
    };
    let outcome = match crate::middleware::domain::RuntimePromptOpsService
        .reset_subagent_prompt(&target, files)
    {
        Ok(outcome) => outcome,
        Err(error) => {
            return err_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "prompt_reset_failed",
                error,
            );
        }
    };

    // Best-effort live push into the child host when it is up.
    let system_prompt_reloaded = push_child_prompts_live(state, name).await;

    (
        StatusCode::OK,
        Json(ResetPromptsResponse {
            agent_id: state.agent_id.clone(),
            reset: outcome.reset,
            unsupported: outcome.unsupported,
            reloaded_count: if system_prompt_reloaded {
                crate::middleware::domain::package::prompt_builder::OVERRIDABLE_PROMPTS.len()
            } else {
                0
            },
            system_prompt_reloaded,
        }),
    )
        .into_response()
}

/// Push on-disk child prompts into a live host. `false` = host not live (disk
/// is already authoritative for the next `ensure_host`).
///
/// Both callers resolve the Setup target first, so an unknown name never
/// reaches here — the only failure left is the reload itself, which leaves the
/// disk truth intact.
async fn push_child_prompts_live(state: &HttpState, name: &str) -> bool {
    use crate::service::PromptOpsService;
    let slot = state.subagent_host.read().await;
    let Some(mgr) = slot.as_ref() else {
        return false;
    };
    let guard = mgr.lock().await;
    crate::middleware::domain::RuntimePromptOpsService
        .reload_subagent_prompts(&guard, name)
        .await
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "ADR-135: child prompt reload failed");
            false
        })
}

/// `POST /agents/{id}/prompts/reload` response envelope.
#[derive(Debug, Clone, Serialize)]
struct ReloadPromptsResponse {
    pub agent_id: String,
    /// Number of prompt overrides reloaded into the live AgentCore.
    pub reloaded_count: usize,
    /// True iff the main-dialog system prompt (system.md + all prompt
    /// sections) was also rebuilt and pushed to live sessions. False when
    /// the rebuild failed (e.g. unreadable manifest) — the 7 overrides
    /// still applied, but system.md changes need a restart.
    pub system_prompt_reloaded: bool,
}

/// `POST /agents/{id}/prompts/reset` response envelope.
#[derive(Debug, Clone, Serialize)]
struct ResetPromptsResponse {
    pub agent_id: String,
    /// Files actually rewritten from the framework default.
    pub reset: Vec<String>,
    /// Requested names with no framework default — package content the Runtime
    /// cannot re-create. Listed rather than refused, so one bad name in a batch
    /// does not block the reset of the rest.
    pub unsupported: Vec<String>,
    /// Number of prompt overrides reloaded into the live AgentCore afterwards.
    pub reloaded_count: usize,
    /// Same meaning as [`ReloadPromptsResponse::system_prompt_reloaded`].
    pub system_prompt_reloaded: bool,
}

/// File content is served by workspace routes; reload (file -> memory) and reset
/// (framework default -> file -> memory) remain here.
pub(crate) fn prompts_routes() -> Router<HttpState> {
    Router::new()
        .route("/agents/{id}/prompts/reload", post(post_reload_prompts))
        .route("/agents/{id}/prompts/reset", post(post_reset_prompts))
}

#[cfg(test)]
mod tests {

    // ── prompts/reset ────────────────────────────────────────────────
    //
    // What a reset may write is decided in the domain
    // (`RuntimePromptOpsService::reset_subagent_prompt`, gate asserted by
    // `d18_child_prompt_reset_*` in subagents.rs); the adapter only wraps the
    // outcome. The primary execute package has no framework-owned prompt file
    // since ADR-135 retired `prompts/chat.md`, so there is nothing to pin here.

    // ── ADR-094: load_skill toggle hot-reload contract ──────────────
    //
    // Pins that `compute_skill_instructions_payload` honours the
    // `agent_tools.json::load_skill.enabled` override priority (the
    // Desktop Tools panel `load_skill` Switch). Without this
    // pin, a future refactor could silently drop the override and
    // regress the bug fixed by `rebuild_and_dispatch_skill_instructions`.
    //
    // Three cells:
    // 1. `load_skill.enabled = true` (Progressive) → Some(summary)
    // 2. `load_skill.enabled = false` (Manual) → None
    // 3. `load_skill` entry absent in `agent_tools.json` → fall
    //    through to manifest default (no `[skills]` section → Manual
    //    → None)
    #[test]
    fn test_compute_skill_instructions_payload_priority() {
        use crate::middleware::domain::package::prompt_builder::compute_skill_instructions_payload;
        use std::fs;

        // Shared package: `manifest.toml` + `prompts/system.md` +
        // `skills/greeting/SKILL.md`. All per-test workdirs share this
        // package via a single temp dir; the workdir controls the
        // per-agent `agent_tools.json::load_skill.enabled` override.
        let package_dir = std::env::temp_dir().join("acowork-test-prompts-cip");
        let _ = fs::remove_dir_all(&package_dir);
        fs::create_dir_all(package_dir.join("prompts")).unwrap();
        fs::create_dir_all(package_dir.join("skills").join("greeting")).unwrap();
        // `load_manifest` requires manifest.toml at the package root —
        // minimal valid shape (matches the synthetic manifests in
        // `cli::resolve_skill_mode_tests`).
        fs::write(
            package_dir.join("manifest.toml"),
            "agent_id = \"com.test.cip\"\n\
             name = \"cip-test\"\n\
             version = \"0.0.1\"\n\
             author = \"test\"\n\
             description = \"synthetic manifest for compute_skill_instructions_payload tests\"\n\
             runtime_version = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(
            package_dir.join("prompts").join("system.md"),
            "You are a test assistant.",
        )
        .unwrap();
        fs::write(
            package_dir.join("skills").join("greeting").join("SKILL.md"),
            "---\nname: greeting\ndescription: Greet users warmly\ntriggers:\n  - hello\n---\n\n# Greeting Skill\n\nBe friendly.\n",
        )
        .unwrap();

        // Cell 1: `load_skill.enabled = true` → Some(summary)
        let wd1 = std::env::temp_dir().join("acowork-test-prompts-cip-wd1");
        let _ = fs::remove_dir_all(&wd1);
        fs::create_dir_all(wd1.join("config")).unwrap();
        fs::write(
            wd1.join("config").join("agent_tools.json"),
            r#"{"tools":[{"name":"load_skill","enabled":true}]}"#,
        )
        .unwrap();
        let summary = compute_skill_instructions_payload(&crate::middleware::domain::skills::SkillLayers::new(
            &package_dir,
            &wd1,
        ))
            .expect("cell 1: compute must succeed when skills/ is populated");
        let summary = summary.expect("cell 1: Progressive + load_skill=true must yield Some");
        assert!(
            summary.contains("greeting"),
            "summary must list the skill name"
        );
        assert!(
            summary.contains("Greet users warmly"),
            "summary must include the skill description"
        );

        // Cell 2: `load_skill.enabled = false` → None (Manual mode clears the section)
        let wd2 = std::env::temp_dir().join("acowork-test-prompts-cip-wd2");
        let _ = fs::remove_dir_all(&wd2);
        fs::create_dir_all(wd2.join("config")).unwrap();
        fs::write(
            wd2.join("config").join("agent_tools.json"),
            r#"{"tools":[{"name":"load_skill","enabled":false}]}"#,
        )
        .unwrap();
        let summary = compute_skill_instructions_payload(&crate::middleware::domain::skills::SkillLayers::new(
            &package_dir,
            &wd2,
        ))
            .expect("cell 2: compute must succeed in Manual mode");
        assert!(
            summary.is_none(),
            "cell 2: Manual mode must produce None (clears the section)"
        );

        // Cell 3: `load_skill` entry absent in `agent_tools.json` →
        // resolve_skill_mode falls through to manifest default. The
        // synthetic package has no [skills] section, so the manifest
        // default is Manual → None.
        let wd3 = std::env::temp_dir().join("acowork-test-prompts-cip-wd3");
        let _ = fs::remove_dir_all(&wd3);
        fs::create_dir_all(wd3.join("config")).unwrap();
        fs::write(
            wd3.join("config").join("agent_tools.json"),
            r#"{"tools":[{"name":"memory_recall","enabled":true}]}"#,
        )
        .unwrap();
        let summary = compute_skill_instructions_payload(&crate::middleware::domain::skills::SkillLayers::new(
            &package_dir,
            &wd3,
        ))
            .expect("cell 3: compute must succeed with no load_skill entry");
        assert!(
            summary.is_none(),
            "cell 3: manifest default (no [skills] section, no load_skill entry) must yield None"
        );
    }
}
