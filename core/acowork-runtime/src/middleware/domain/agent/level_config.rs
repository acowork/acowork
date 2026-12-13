//! Agent-level hot-reload — the one path that pushes a config change into an
//! agent's live sessions without a restart (ADR-124 D9).
//!
//! It lives in `agent`, not `http`, because its callers are not all HTTP: the
//! `self_evolve` built-in tool installs a skill and must reach exactly the
//! pipeline the panel's `POST /prompts/reload` uses (ADR-063 §3.7.6), not a
//! second one of its own. `http::server` re-exports both aliases, so HTTP call
//! sites are unchanged and there is still one implementation.

use std::sync::Arc;

use tokio::sync::{mpsc, Mutex};

use crate::middleware::domain::agent::agent_core::AgentCore;
use crate::middleware::domain::agent::inbound::InboundMessage;
use crate::middleware::domain::package::prompt_builder;
use crate::middleware::domain::skills::SkillLayers;

/// Shared dispatch sender for Runtime → agent loop.
///
/// Cloned from the main MQTT dispatch channel, late-bound after the session
/// manager starts (`None` before that = agent not ready). `(session_id,
/// InboundMessage)` tuples are forwarded to the right session's AgentLoop via
/// `send_inbound()`; an empty `session_id` marks the message system-level.
pub type SharedDispatchSender =
    Arc<Mutex<Option<mpsc::UnboundedSender<(String, InboundMessage)>>>>;

/// Shared handle to the Runtime's `AgentCore`.
///
/// `None` until Phase B creates the `AgentCore`; HTTP handlers that
/// need agent-level token totals (`list_sessions`) gracefully degrade
/// (return 0) when it is still empty.
///
/// ADR-028: the `list_sessions` handler still merges disk-scanned
/// totals into the live atomic counters (cold-start recovery) so the
/// first post-restart `context_usage` push reflects historical totals.
/// Since t-83afab47 the merged value is no longer echoed back in the
/// HTTP response — agent totals live on the live push path only.
pub type SharedAgentCore = Arc<std::sync::RwLock<Option<Arc<AgentCore>>>>;

/// Send one system-level (agent-level) config message to the session pipeline.
///
/// Routing key `""` marks the message system-level so `dispatch_inbound`
/// applies it through the SessionManager pipeline above. Sending exactly ONE
/// message (instead of fanning out per session) keeps the pipeline idempotent
/// regardless of how many sessions happen to be alive at push time.
///
/// Best-effort on the dispatch channel itself: a missing sender (agent not yet
/// ready, Phase A pre-Phase D startup race) logs a warning and returns. The
/// on-disk file written by the UseCase layer remains authoritative and is
/// re-read at the next boot.
pub(crate) async fn dispatch_agent_level(
    dispatch: &SharedDispatchSender,
    agent_id: &str,
    label: &str,
    msg: InboundMessage,
) {
    let tx_opt = dispatch.lock().await.clone();
    let Some(tx) = tx_opt else {
        tracing::warn!(
            agent_id,
            label,
            "agent-level config dispatch skipped: dispatch channel not ready (on-disk file is authoritative)"
        );
        return;
    };
    match tx.send((String::new(), msg)) {
        Ok(()) => tracing::info!(
            agent_id,
            label,
            "agent-level config update dispatched to SessionManager pipeline (system-level)"
        ),
        Err(_) => tracing::warn!(
            agent_id,
            label,
            "agent-level config dispatch failed: dispatch channel closed (on-disk file is authoritative)"
        ),
    }
}

/// Rebuild the Progressive-mode skills summary from both layers and push it to
/// every live session — the same pipeline `load_skill` toggling and
/// `POST /prompts/reload` use, so a skill installed from a tool and one
/// installed from the panel take effect the same way.
///
/// `true` = dispatched; `false` = skipped (prompt build failed, on-disk file
/// remains authoritative).
pub(crate) async fn rebuild_and_dispatch_skill_instructions(
    layers: &SkillLayers,
    dispatch: &SharedDispatchSender,
    agent_id: &str,
) -> bool {
    match prompt_builder::compute_skill_instructions_payload(layers) {
        Ok(summary) => {
            dispatch_agent_level(
                dispatch,
                agent_id,
                "skill_instructions_reload",
                InboundMessage::UpdateSkillInstructions {
                    instructions: summary,
                },
            )
            .await;
            true
        }
        Err(e) => {
            tracing::warn!(
                agent_id,
                error = %e,
                "skill instructions hot-reload skipped (on-disk file is authoritative for next boot)"
            );
            false
        }
    }
}