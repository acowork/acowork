//! Runtime prompt endpoints: reload and reset.
//!
//! Prompt and skill files are accessed through the restricted package
//! workspace. This module keeps the two operations that move bytes *out* of the
//! workspace: reload (`file -> live agent`) and reset (`framework default ->
//! file -> live agent`).

use axum::{
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use serde::Serialize;

use crate::http::server::HttpState;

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
) -> Result<std::sync::Arc<crate::agent::agent_core::AgentCore>, PromptOpError> {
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

/// Push the on-disk prompt files into the live agent: the overridable prompts,
/// the skill registry, then the main-dialog system prompt.
///
/// Shared by reload (`file -> memory`) and reset (`default -> file -> memory`):
/// after a reset the file on disk is a *different* file, so exactly the same
/// work has to happen. Two copies of this wiring is how one of them rots while
/// the other keeps passing.
///
/// `Ok(system_prompt_reloaded)` — the main-dialog rebuild is best-effort (see
/// [`rebuild_and_dispatch_system_prompt`]), so only the override dispatch itself
/// is fatal.
async fn reload_live_prompts(
    state: &HttpState,
    core: &std::sync::Arc<crate::agent::agent_core::AgentCore>,
) -> Result<bool, PromptOpError> {
    crate::package::prompt_builder::reload_prompts_into_core(&state.package_dir, core)
        .map_err(PromptOpError::Dispatch)?;

    // Reload the executable skill definitions as an immutable snapshot. The
    // SessionManager atomically swaps it so existing and future sessions resolve
    // skill commands against the same current state.
    //
    // ADR-124 D5: "current state" is the two-layer merge, not the package
    // directory — otherwise a skill the agent installed into the instance layer
    // would vanish from chat `command` resolution on the next reload.
    //
    // This is the one reader that must NOT use `SkillLayers::load_or_default`:
    // swapping in an empty registry on a transient read error would take every
    // skill command away from live sessions. A failed reload keeps what the
    // sessions already hold.
    match crate::skills::SkillLayers::new(&state.package_dir, &state.work_dir).load() {
        Ok(merged) => {
            crate::http::server::dispatch_agent_level_config(
                state,
                "skill_registry_reload",
                crate::agent::inbound::InboundMessage::UpdateSkillRegistry {
                    registry: merged.into_registry(),
                },
            )
            .await;
        }
        Err(error) => {
            tracing::warn!(agent_id = %state.agent_id, %error, "skill registry reload failed")
        }
    }

    // ADR-063 §3.7.6: after the 7 overrides, also rebuild the main-dialog system
    // prompt (system.md + all prompt sections) and push it to live sessions —
    // best-effort, see `rebuild_and_dispatch_system_prompt`.
    Ok(rebuild_and_dispatch_system_prompt(state).await)
}

async fn post_reload_prompts(State(state): State<HttpState>, Path(id): Path<String>) -> Response {
    let core_arc = match core_arc(&state, &id) {
        Ok(core) => core,
        Err(error) => return error.into_response(),
    };
    match reload_live_prompts(&state, &core_arc).await {
        Ok(system_prompt_reloaded) => (
            StatusCode::OK,
            Json(ReloadPromptsResponse {
                agent_id: state.agent_id.clone(),
                reloaded_count: crate::package::prompt_builder::OVERRIDABLE_PROMPTS.len(),
                system_prompt_reloaded,
            }),
        )
            .into_response(),
        Err(error) => error.into_response(),
    }
}

/// `POST /agents/{id}/prompts/reset` body. An empty body means "every file the
/// framework ships a default for".
#[derive(Debug, Default, serde::Deserialize)]
struct ResetPromptsRequest {
    /// Files to put back. `None` = [`FRAMEWORK_DEFAULT_PROMPTS`] in full.
    #[serde(default)]
    files: Option<Vec<String>>,
}

/// What a reset actually did, before it becomes an HTTP envelope.
#[derive(Debug, Default, PartialEq, Eq)]
struct ResetOutcome {
    reset: Vec<String>,
    unsupported: Vec<String>,
}

/// Write the requested framework defaults into `package_dir`.
///
/// This is the whole content of [`post_reset_prompts`] that can be wrong — the
/// handler adds only the HTTP envelope and the reload — so it is a plain
/// function with plain arguments: no `HttpState`, no `AgentCore`, no axum types,
/// and therefore a test that does not need a running Runtime.
///
/// `files = None` means every file in [`FRAMEWORK_DEFAULT_PROMPTS`]. A name with
/// no framework default is reported, not refused: one stale name in a batch must
/// not swallow the resets that could have happened.
fn reset_prompt_files(
    package_dir: &std::path::Path,
    files: Option<Vec<String>>,
    role: Option<&str>,
    description: &str,
) -> Result<ResetOutcome, crate::package::framework_defaults::WriteDefaultError> {
    let requested = files.unwrap_or_else(|| {
        crate::package::framework_defaults::FRAMEWORK_DEFAULT_PROMPTS
            .iter()
            .map(|entry| entry.filename.to_string())
            .collect()
    });

    let mut outcome = ResetOutcome::default();
    for filename in requested {
        match crate::package::framework_defaults::write_default(
            package_dir,
            &filename,
            role,
            description,
        ) {
            Ok(bytes) => {
                tracing::info!(file = %filename, bytes, "prompt reset to the framework default");
                outcome.reset.push(filename);
            }
            Err(crate::package::framework_defaults::WriteDefaultError::NoDefault { filename }) => {
                outcome.unsupported.push(filename)
            }
            Err(other) => return Err(other),
        }
    }
    Ok(outcome)
}

/// Put framework-owned prompt files back to their built-in bytes, on disk, then
/// push them into the live agent.
///
/// The write direction is the mirror of [`post_reload_prompts`]'s
/// (`file -> memory`): here the *framework* is the source and the file is the
/// destination, which is why it is the only endpoint that writes into the
/// package directory. It exists because `prompts/chat.md` is seeded once and
/// never overwritten (it is the operator's file after that), so a Runtime
/// upgrade that improves the built-in kernel would otherwise never reach an
/// installed instance.
///
/// Package-authored files (`system.md`, `rules.md`, ...) are **not** resettable:
/// their original bytes live only inside the `.bot` archive, which installation
/// does not keep. They come back as `unsupported` rather than as a silent no-op.
async fn post_reset_prompts(
    State(state): State<HttpState>,
    Path(id): Path<String>,
    Json(request): Json<ResetPromptsRequest>,
) -> Response {
    let core_arc = match core_arc(&state, &id) {
        Ok(core) => core,
        Err(error) => return error.into_response(),
    };

    // Blocking fs on the async executor, like every other prompt write in this
    // crate (`reload_prompts_into_core`): a handful of small files, and the
    // reload below has to observe them anyway.
    // The manifest's role/description, not the live name: the file is package
    // content shared by every install of this package, and `build_block_a`
    // substitutes the instance's name per turn. Same source as the boot-time
    // seed, so a reset reproduces exactly what seeding writes.
    let outcome = match reset_prompt_files(
        &state.package_dir,
        request.files,
        core_arc.manifest.role.as_deref(),
        &core_arc.manifest.description,
    ) {
        Ok(outcome) => outcome,
        Err(error) => {
            return err_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                "prompt_reset_failed",
                error.to_string(),
            );
        }
    };

    match reload_live_prompts(&state, &core_arc).await {
        Ok(system_prompt_reloaded) => (
            StatusCode::OK,
            Json(ResetPromptsResponse {
                agent_id: state.agent_id.clone(),
                reset: outcome.reset,
                unsupported: outcome.unsupported,
                reloaded_count: crate::package::prompt_builder::OVERRIDABLE_PROMPTS.len(),
                system_prompt_reloaded,
            }),
        )
            .into_response(),
        Err(error) => error.into_response(),
    }
}
/// Rebuild the main-dialog system prompt from `prompts/*.md` (including
/// the required `system.md`) and push it to every live session.
///
/// ADR-063 §3.7.6 hot-reload: `system.md` is a normal dialog section, NOT
/// one of the 7 `OVERRIDABLE_PROMPTS`, so `reload_prompts_into_core` never
/// touches it. To make edits take effect without an agent restart we
/// re-assemble the full prompt here (same inputs as Phase A:
/// `build_system_prompt_with_mode` + the resolved skill mode) and dispatch
/// it through the agent-level pipeline (`dispatch_agent_level_config` →
/// `SessionManager::apply_system_prompt` → per-session
/// `ContextBuilder::set_system_prompt`).
///
/// Best-effort: a failure (e.g. unreadable manifest) is logged and
/// reported via `system_prompt_reloaded = false` — the 7 overrides above
/// still apply, and the on-disk file remains authoritative for the next
/// boot.
/// ADR-094: rebuild the Progressive-mode skills summary and dispatch
/// it through the agent-level pipeline (`dispatch_agent_level_config` →
/// `SessionManager::apply_skill_instructions` → per-session
/// `ContextBuilder::set_skill_summary`).
///
/// Mirrors the "compute → template sync + broadcast" one-pipeline
/// pattern used by `apply_builtin_tools_enabled` /
/// `apply_system_prompt` / `apply_runtime_config_override` — used by
/// the L2 reload endpoint (`POST /agents/{id}/prompts/reload`) and
/// by `broadcast_builtin_tools_update` (live-coupled to the
/// `load_skill` built-in tool toggle).
///
/// `true` = dispatched; `false` = skipped (manifest or prompt build
/// failed, on-disk file remains authoritative for next boot).
pub(crate) async fn rebuild_and_dispatch_skill_instructions(state: &HttpState) -> bool {
    crate::agent::level_config::rebuild_and_dispatch_skill_instructions(
        &crate::skills::SkillLayers::new(&state.package_dir, &state.work_dir),
        &state.dispatch_tx,
        &state.agent_id,
    )
    .await
}

/// Rebuild the main-dialog system prompt from `prompts/*.md` (including
/// the required `system.md`) and push it to every live session.
///
/// ADR-063 §3.7.6 hot-reload: `system.md` is a normal dialog section, NOT
/// one of the 7 `OVERRIDABLE_PROMPTS`, so `reload_prompts_into_core` never
/// touches it. To make edits take effect without an agent restart we
/// re-assemble the full prompt here (same inputs as Phase A:
/// `build_system_prompt_with_mode` + the resolved skill mode) and dispatch
/// it through the agent-level pipeline (`dispatch_agent_level_config` →
/// `SessionManager::apply_system_prompt` → per-session
/// `ContextBuilder::set_system_prompt`).
///
/// Skills-summary dispatch is delegated to
/// [`rebuild_and_dispatch_skill_instructions`] so the L2-reload flow and
/// the `PUT /agents/{id}/builtin-tools` `load_skill` toggle run on the
/// same compute path (no two implementations of the same wiring).
///
/// Best-effort: a failure (e.g. unreadable manifest) is logged and
/// reported via `system_prompt_reloaded = false` — the 7 overrides above
/// still apply, and the on-disk file remains authoritative for the next
/// boot.
async fn rebuild_and_dispatch_system_prompt(state: &HttpState) -> bool {
    let manifest = match crate::package::loader::load_manifest(&state.package_dir) {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!(
                agent_id = %state.agent_id,
                error = %e,
                "system prompt hot-reload skipped: failed to load manifest (on-disk file is authoritative for next boot)"
            );
            return false;
        }
    };
    let skill_mode = crate::cli::resolve_skill_mode(&manifest, &state.work_dir.to_string_lossy());
    let prompt_parts = match crate::package::prompt_builder::build_system_prompt_with_mode(
        &crate::skills::SkillLayers::new(&state.package_dir, &state.work_dir),
        skill_mode,
    ) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!(
                agent_id = %state.agent_id,
                error = %e,
                "system prompt hot-reload skipped: failed to rebuild prompt (on-disk file is authoritative for next boot)"
            );
            return false;
        }
    };
    let system_prompt = prompt_parts.base.clone();
    crate::http::server::dispatch_agent_level_config(
        state,
        "system_prompt_reload",
        crate::agent::inbound::InboundMessage::UpdateSystemPrompt { system_prompt },
    )
    .await;
    // ADR-094: Progressive-mode skills summary is a SEPARATE
    // `ContextBuilder` section. Delegated to the shared helper so the
    // L2-reload flow and the per-agent `load_skill` toggle
    // (`PUT /agents/{id}/builtin-tools`) run on the same dispatch
    // pipeline.
    rebuild_and_dispatch_skill_instructions(state).await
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
    use super::*;

    // ── prompts/reset: the contract of the one endpoint that writes ────
    //
    // `post_reset_prompts` is a thin HTTP shell over `reset_prompt_files`, so
    // these pin the shell's *content*: which files it writes, what it does with
    // a name the framework does not own, and that the bytes it writes are
    // recognisable as a built-in afterwards. The axum wiring itself carries no
    // logic to get wrong beyond the 404 gate shared with `prompts/reload`.

    fn reset_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "acowork-test-prompt-reset-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn reset_with_no_files_writes_every_framework_default() {
        let dir = reset_dir("all");
        let outcome = reset_prompt_files(&dir, None, Some("Architect"), "Reviews decisions.")
            .expect("reset");
        assert_eq!(
            outcome.reset,
            vec!["chat.md".to_string()],
            "the default scope is the framework-default table, not an empty batch"
        );
        assert!(outcome.unsupported.is_empty());

        let written = std::fs::read_to_string(dir.join("prompts").join("chat.md")).unwrap();
        // Written bytes are the *default* ones, marker included — that is what
        // makes the file recognisable as unedited after the next release.
        assert!(acowork_core::chat_prompt::is_builtin_default(&written));
        assert!(written.contains(acowork_core::chat_prompt::AGENT_NAME_PLACEHOLDER));
        assert!(written.contains("Architect"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reset_overwrites_an_edited_prompt() {
        let dir = reset_dir("overwrite");
        let path = dir.join("prompts").join("chat.md");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "Mine, hand-written.").unwrap();

        let outcome = reset_prompt_files(&dir, Some(vec!["chat.md".into()]), None, "").expect("reset");
        assert_eq!(outcome.reset, vec!["chat.md".to_string()]);
        let after = std::fs::read_to_string(&path).unwrap();
        assert!(!after.contains("Mine, hand-written."));
        assert!(acowork_core::chat_prompt::is_builtin_default(&after));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reset_reports_a_package_owned_file_as_unsupported_and_writes_nothing() {
        let dir = reset_dir("package-owned");
        let outcome = reset_prompt_files(
            &dir,
            Some(vec!["rules.md".into(), "chat.md".into()]),
            None,
            "",
        )
        .expect("reset");
        // The one order the operator cannot get from a silent no-op: rules.md is
        // theirs alone (its original lives in the .bot archive), chat.md is ours.
        assert_eq!(outcome.unsupported, vec!["rules.md".to_string()]);
        assert_eq!(outcome.reset, vec!["chat.md".to_string()]);
        assert!(!dir.join("prompts").join("rules.md").exists());
        assert!(dir.join("prompts").join("chat.md").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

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
        use crate::package::prompt_builder::compute_skill_instructions_payload;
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
        let summary = compute_skill_instructions_payload(&crate::skills::SkillLayers::new(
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
        let summary = compute_skill_instructions_payload(&crate::skills::SkillLayers::new(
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
        let summary = compute_skill_instructions_payload(&crate::skills::SkillLayers::new(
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
