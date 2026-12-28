//! [`PromptOpsService`] — the reload, reset, and builtin-tools bodies.

use std::path::Path;
use std::sync::Arc;

use crate::middleware::domain::agent::agent_core::AgentCore;
use crate::middleware::domain::agent::inbound::InboundMessage;
use crate::middleware::domain::agent::level_config::{dispatch_agent_level, SharedDispatchSender};
use crate::middleware::domain::agent::config::AgentToolEntry;
use crate::service::prompt_ops::{
    PromptOpError, PromptOpsService, PromptResetOutcome, PromptRuntime,
};
use crate::middleware::domain::skills::SkillLayers;

pub struct RuntimePromptOpsService;

#[async_trait::async_trait]
impl PromptOpsService for RuntimePromptOpsService {
    fn overridable_count(&self) -> usize {
        crate::middleware::domain::package::prompt_builder::OVERRIDABLE_PROMPTS.len()
    }

    async fn reload_live(
        &self,
        rt: &PromptRuntime,
        core: &Arc<AgentCore>,
    ) -> Result<bool, PromptOpError> {
        crate::middleware::domain::package::prompt_builder::reload_prompts_into_core(&rt.package_dir, core)
            .map_err(|e| PromptOpError::Dispatch(e.to_string()))?;

        match SkillLayers::new(&rt.package_dir, &rt.work_dir).load() {
            Ok(merged) => {
                dispatch_agent_level(
                    &rt.dispatch,
                    &rt.agent_id,
                    "skill_registry_reload",
                    InboundMessage::UpdateSkillRegistry {
                        registry: merged.into_registry(),
                    },
                )
                .await;
            }
            Err(error) => {
                tracing::warn!(agent_id = %rt.agent_id, %error, "skill registry reload failed")
            }
        }
        Ok(self.rebuild_system_prompt(rt).await)
    }

    fn reset_subagent_prompt(
        &self,
        target: &crate::middleware::domain::package::subagent_host::SetupPromptTarget,
        files: Option<Vec<String>>,
    ) -> Result<PromptResetOutcome, String> {
        use crate::middleware::domain::package::subagents::{AgentRole, SubagentOrigin};

        // Chat identity is `system.md`; the retired `chat.md` name stays
        // accepted so an older client still resets the right file.
        let requested = files.unwrap_or_else(|| vec!["system.md".to_string()]);
        let mut outcome = PromptResetOutcome::default();
        for filename in requested {
            let is_chat_identity = filename == "system.md" || filename == "chat.md";
            // Only the chat identity has a framework default, and only an
            // instance-layer definition may be overwritten — a package-declared
            // `subagents/<name>/` is deliverable content (ADR-124/D2).
            if !is_chat_identity
                || target.role != AgentRole::Chat
                || target.origin != SubagentOrigin::Instance
            {
                outcome.unsupported.push(filename);
                continue;
            }
            let bytes =
                crate::middleware::domain::package::subagents::write_default_chat_agent_prompt(
                    &target.package_dir,
                )
                .map_err(|e| format!("reset chat prompt: {e}"))?;
            tracing::info!(
                bytes,
                "prompt reset to the platform chat definition default"
            );
            outcome.reset.push("system.md".to_string());
        }
        Ok(outcome)
    }

    async fn reload_subagent_prompts(
        &self,
        mgr: &crate::middleware::domain::package::subagent_host::SubagentHostManager,
        name: &str,
    ) -> Result<bool, crate::middleware::domain::package::subagent_host::SetupTargetError> {
        mgr.reload_live_prompts(name).await
    }

    async fn rebuild_skill_instructions(
        &self,
        package_dir: &Path,
        work_dir: &Path,
        dispatch: &SharedDispatchSender,
        agent_id: &str,
    ) -> bool {
        crate::middleware::domain::agent::level_config::rebuild_and_dispatch_skill_instructions(
            &SkillLayers::new(package_dir, work_dir),
            dispatch,
            agent_id,
        )
        .await
    }

    async fn broadcast_builtin_tools(&self, rt: &PromptRuntime, entries: &[AgentToolEntry]) {
        dispatch_agent_level(
            &rt.dispatch,
            &rt.agent_id,
            "builtin_tools",
            InboundMessage::UpdateBuiltinTools {
                entries: entries.to_vec(),
            },
        )
        .await;
        match crate::middleware::domain::package::prompt_builder::compute_skill_instructions_payload(
            &SkillLayers::new(&rt.package_dir, &rt.work_dir),
        ) {
            Ok(summary) => {
                dispatch_agent_level(
                    &rt.dispatch,
                    &rt.agent_id,
                    "skill_instructions_reload",
                    InboundMessage::UpdateSkillInstructions {
                        instructions: summary,
                    },
                )
                .await;
            }
            Err(e) => {
                tracing::warn!(
                    agent_id = %rt.agent_id,
                    error = %e,
                    "skill instructions live-coupling skipped after builtin_tools update (on-disk file is authoritative for next boot)"
                );
            }
        }
    }
}

impl RuntimePromptOpsService {
    async fn rebuild_system_prompt(&self, rt: &PromptRuntime) -> bool {
        let manifest = match crate::middleware::domain::package::loader::load_manifest(&rt.package_dir) {
            Ok(m) => m,
            Err(e) => {
                tracing::warn!(
                    agent_id = %rt.agent_id,
                    error = %e,
                    "system prompt hot-reload skipped: failed to load manifest (on-disk file is authoritative for next boot)"
                );
                return false;
            }
        };
        let skill_mode = crate::middleware::domain::skills::skill_catalog_impl::resolve_skill_mode(
            &manifest,
            &rt.work_dir.to_string_lossy(),
        );
        let prompt_parts = match crate::middleware::domain::package::prompt_builder::build_system_prompt_with_mode(
            &SkillLayers::new(&rt.package_dir, &rt.work_dir),
            skill_mode,
        ) {
            Ok(p) => p,
            Err(e) => {
                tracing::warn!(
                    agent_id = %rt.agent_id,
                    error = %e,
                    "system prompt hot-reload skipped: failed to rebuild prompt (on-disk file is authoritative for next boot)"
                );
                return false;
            }
        };
        // ADR-135 P1: re-project the subagent catalog into the dialog base
        // when `[subagents] enabled` (same path as boot).
        let prepared = crate::middleware::domain::package::subagents::prepare_subagents_for_boot(
            &rt.package_dir,
            Some(rt.work_dir.as_path()),
            &manifest.subagents,
        );
        let system_prompt = match &prepared.prompt_block {
            Some(block) if !block.is_empty() => {
                let mut base = prompt_parts.base;
                if !base.is_empty() {
                    base.push_str("\n\n---\n\n");
                }
                base.push_str(block);
                base
            }
            _ => prompt_parts.base,
        };
        dispatch_agent_level(
            &rt.dispatch,
            &rt.agent_id,
            "system_prompt_reload",
            InboundMessage::UpdateSystemPrompt { system_prompt },
        )
        .await;
        self.rebuild_skill_instructions(
            &rt.package_dir,
            &rt.work_dir,
            &rt.dispatch,
            &rt.agent_id,
        )
        .await
    }
}
