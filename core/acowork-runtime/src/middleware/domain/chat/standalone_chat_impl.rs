//! Standalone CLI chat loop.
//!
//! Gateway mode stays on `startup::phase_d_run`. This is the no-MQTT branch
//! that used to live in `adapter/cli.rs`: one `AgentLoop`, the Phase A prompt
//! injection, then stdin until `/quit` or `/exit`. Print text is unchanged.

use std::sync::Arc;

use async_trait::async_trait;

use crate::model::config::RuntimeConfig;
use crate::model::error::Result;
use crate::service::standalone_chat::StandaloneChatService;
use crate::startup::context::AgentBootContext;

pub struct RuntimeStandaloneChatService;

#[async_trait(?Send)]
impl StandaloneChatService for RuntimeStandaloneChatService {
    async fn run(&self, config: &RuntimeConfig, agent_ctx: &mut AgentBootContext) -> Result<()> {
        use crate::middleware::domain::agent::loop_::AgentLoop;
        tracing::info!("Running in standalone mode");
        let (mut agent_loop, _inbound_tx) = AgentLoop::new(
            config.clone(),
            agent_ctx.loaded.manifest.clone(),
            agent_ctx.provider.clone(),
            agent_ctx.active_tools.clone(),
            agent_ctx.budget.clone(),
            agent_ctx.chunk_tx.clone(),
            None, // no conversation session in standalone cold-start
        );

        // Via the setter so the shared provider cell is bound too - see the
        // equivalent line in `startup/session_init.rs`.
        if let Some(provider) = agent_ctx.emb_provider.clone() {
            agent_loop.core.update_embedding_provider(provider);
        }
        // ADR-053: this branch bypasses `phase_b_init_session`, so the
        // agent-specific compaction prompt (prompts/summary.md) must be
        // injected here — mirroring the Phase B injection for Gateway mode.
        // The value was already loaded once in Phase A (see
        // `AgentBootContext::compaction_prompt`), so both modes resolve the
        // same package declaration.
        //
        // ADR-063 §3.7.5: wrap in `Arc<RwLock<Option<String>>>` for the
        // same L2 reload reasons documented in `session_init.rs`.
        *agent_loop.core.compaction_prompt.write().unwrap() = agent_ctx.compaction_prompt.clone();

        // ADR-063: additional overrides. Mirror the session_init.rs
        // Phase B injection. Both Gateway and Standalone modes resolve
        // to the same package declaration because Phase A loaded once.
        *agent_loop.core.compact_template.write().unwrap() = agent_ctx.compact_template.clone();
        *agent_loop.core.title_prompt.write().unwrap() = agent_ctx.title_prompt.clone();
        *agent_loop.core.abstention_prompt.write().unwrap() = agent_ctx.abstention_prompt.clone();

        let work_dir_path = std::path::Path::new(&config.work_dir);
        agent_loop.core.init_runtime_sqlite(work_dir_path);

        // ADR-046: Mirror the Phase B attachment injection for the
        // standalone (CLI) path. Gateway mode runs through
        // `phase_b_init_session` which already wires the same
        // `RuntimeAttachmentService`; this branch only runs when
        // there is no MQTT client, so it must wire the blob store
        // itself. Without this, image-upload items received via the
        // standalone chat loop degrade silently to plain text.
        let attach_svc: Arc<dyn crate::service::AttachmentService> = Arc::new(
            crate::middleware::domain::RuntimeAttachmentService::new(work_dir_path.to_path_buf()),
        );
        agent_loop.core.set_attachment_service(attach_svc);

        let _ = &agent_ctx.gateway_current_provider_id; // unused in standalone
        let mut ctx_builder = agent_ctx
            .context_builder
            .take()
            .expect("context_builder must be Some");
        run_chat_loop(&mut agent_loop, &mut ctx_builder).await
    }
}

/// Run interactive stdin chat loop
async fn run_chat_loop(
    agent_loop: &mut crate::middleware::domain::agent::loop_::AgentLoop,

    context_builder: &mut crate::middleware::domain::agent::context::ContextBuilder,
) -> Result<()> {
    use std::io::{self, BufRead, Write};
    println!("ACowork Agent Runtime — type messages and press Enter (Ctrl+C to exit)");
    println!();
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let line = line.map_err(crate::model::error::RuntimeError::Io)?;
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if trimmed == "/quit" || trimmed == "/exit" {
            println!("Goodbye!");
            return Ok(());
        }

        match agent_loop
            .run(trimmed, context_builder, None, None, Some(trimmed), None)
            .await
        {
            Ok(response) => {
                println!(
                    "

--- Agent ---

{response}

"
                );
            }

            Err(e) => {
                tracing::error!(error = %e, "Agent loop error");
                println!(
                    "

--- Error ---

{e}

"
                );
            }
        }

        stdout.flush().ok();
    }

    Ok(())
}
