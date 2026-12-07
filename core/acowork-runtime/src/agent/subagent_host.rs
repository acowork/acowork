//! Host-side wiring for subagent jobs — the **business layer** between the
//! agent loop and the subagent module.
//!
//! Two things live here, and both exist so the subagent module never has to
//! reach into the loop:
//!
//! - [`LoopToolApproval`] — the loop's human-approval channel expressed as the
//!   middleware trait [`ToolApproval`]. This is the "minimal public seam"
//!   design §11 demands: without it, a write/exec tool called from a job would
//!   either run unasked or wait forever.
//! - [`AgentLoop::register_subagent_host`] — parks a [`SubagentHost`] snapshot
//!   for this session, rebuilt at every tool round so a mid-session model /
//!   provider / tool-pool switch is what the next spawn sees.

use std::sync::Arc;

use async_trait::async_trait;
use tokio::sync::watch;

use acowork_core::permission::ShellApprovalThreshold;

use crate::agent::loop_approval::ApprovalHandle;
use crate::agent::loop_::AgentLoop;
use crate::security::approval_gate::ApprovalGate;
use crate::security::self_change::SelfChangeBudget;
use crate::security::shell_risk::ShellRiskRules;
use crate::security::tool_approval::{ToolApproval, approval_policy};
use crate::tools::subagent::SubagentHost;

/// The loop's approval channel, as a reusable middleware implementation.
pub(crate) struct LoopToolApproval {
    handle: Option<ApprovalHandle>,
    gate: Option<Arc<dyn ApprovalGate>>,
    /// `true` when a Gateway `ApprovalHandle` is the delivery path; the CLI
    /// gate is then unused, exactly as in `execute_tools_parallel`.
    use_gateway: bool,
    threshold: ShellApprovalThreshold,
    rules: Arc<ShellRiskRules>,
    budget: Arc<SelfChangeBudget>,
}

impl LoopToolApproval {
    pub(crate) fn new(
        handle: Option<ApprovalHandle>,
        gate: Option<Arc<dyn ApprovalGate>>,
        threshold: ShellApprovalThreshold,
        rules: Arc<ShellRiskRules>,
        budget: Arc<SelfChangeBudget>,
    ) -> Self {
        let use_gateway = handle.is_some();
        Self {
            handle,
            gate,
            use_gateway,
            threshold,
            rules,
            budget,
        }
    }
}

#[async_trait]
impl ToolApproval for LoopToolApproval {
    async fn check_call(
        &self,
        tool_name: &str,
        arguments: &str,
        tool_call_id: &str,
        cancel: &mut watch::Receiver<bool>,
    ) -> Option<String> {
        let mut req = approval_policy(tool_name, arguments, &self.threshold, &self.rules)?;
        req.tool_call_id = tool_call_id.to_string();
        crate::agent::loop_tools::request_call_approval(
            req,
            cancel,
            if self.use_gateway {
                self.handle.as_ref()
            } else {
                None
            },
            if self.use_gateway {
                None
            } else {
                self.gate.as_deref()
            },
            &self.budget,
        )
        .await
    }
}

impl AgentLoop {
    /// Publish this session's host snapshot for `subagent_spawn`.
    ///
    /// Called once per tool round from `execute_tools_parallel`: the snapshot
    /// must be as fresh as the round it might be read in, and the loop holds
    /// every input (provider, model, activated tool pool, approval channel)
    /// only for as long as the turn lasts.
    pub(crate) fn register_subagent_host(
        &self,
        gate: Option<Arc<dyn ApprovalGate>>,
        threshold: ShellApprovalThreshold,
        rules: Arc<ShellRiskRules>,
        budget: Arc<SelfChangeBudget>,
    ) {
        let Some(session_id) = self.session_core.session_id.clone() else {
            return;
        };
        let model = self.resolve_current_model(None);
        let supports_image_input = crate::agent::attachment_to_image::model_accepts_image(
            self.core
                .model_caps(&model, self.current_provider())
                .as_ref(),
        );
        let conversation = self.session.conversation.as_ref();
        // The job's percentage denominator. ADR-074: the resolved cap (session
        // meta → agent_config → manifest → default → min(model window)) minus
        // the output reserve — the same number the session's own usage report
        // divides by, so "7% of the window" means the same thing in both places.
        let context_window = self.context_trim_budget(&model);
        let host = Arc::new(SubagentHost {
            provider: Arc::clone(&self.core.provider),
            model,
            provider_label: self.current_provider().unwrap_or("unknown").to_string(),
            tools: self.core.all_tools.clone(),
            approval: Arc::new(LoopToolApproval::new(
                Some(self.approval_handle.clone()),
                gate,
                threshold,
                rules,
                budget,
            )),
            agent_id: self.core.config.agent_id.clone(),
            session_id: session_id.clone(),
            work_dir: self
                .session_core
                .current_work_dir
                .read()
                .map(|d| d.clone())
                .unwrap_or(None),
            chat_session_id: conversation.and_then(|c| c.chat_session_id()),
            initiator: conversation.and_then(|c| c.initiator()),
            tool_timeout_ms: Some(self.core.config.timeouts.tool_timeout_ms),
            supports_image_input,
            context_window: Some(context_window),
        });
        self.core.subagent_jobs.register_host(&session_id, host);
    }
}