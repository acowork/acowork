//! Tool-approval middleware — "may this call run, and does a human have to say
//! so first?"
//!
//! Two layers, deliberately split:
//!
//! - the **policy** ([`approval_policy`]) is a pure function of (tool name,
//!   arguments, threshold, risk rules) → `Option<ApprovalRequest>`. It needs no
//!   channel and no session, so every executor can ask the same question and
//!   get the same answer;
//! - the **channel** is the [`ToolApproval`] trait. The party that owns the
//!   human (the agent loop: Gateway `ApprovalHandle`, CLI `ApprovalGate`) and
//!   the party that only owns the question (a background executor such as the
//!   subagent runner) both depend on this trait instead of on each other.
//!
//! Why this module exists: an executor that dispatches tools outside the agent
//! loop has no human attached. Before, that meant either duplicating the risk
//! policy (two copies that drift) or running gated tools unasked (a security
//! hole). [`RefuseGated`] is the third answer — it asks the same policy and
//! refuses whatever it gates, with an explicit error instead of a blocked
//! task. See `项目管理/p-66e68d1a/技术方案/子代理异步任务工具-技术方案.md` §11.

use async_trait::async_trait;
use tokio::sync::watch;

use acowork_core::permission::ShellApprovalThreshold;

use crate::security::approval_gate::ApprovalRequest;
use crate::security::shell_risk::{self, ShellRisk, ShellRiskRules};

/// Asks the human channel whether one tool call may run.
///
/// `Err`-free on purpose: a refusal is a *message for the model*, not an
/// executor failure — the caller hands the returned text back as the tool
/// result, exactly as the agent loop does.
#[async_trait]
pub trait ToolApproval: Send + Sync {
    /// Returns `Some(refusal_text)` when the call must not run.
    ///
    /// `cancel` is the executor's own cancellation signal: waiting for a human
    /// must not outlive the job that asked.
    async fn check_call(
        &self,
        tool_name: &str,
        arguments: &str,
        tool_call_id: &str,
        cancel: &mut watch::Receiver<bool>,
    ) -> Option<String>;
}

/// A channel-less executor: every call the policy gates is refused.
///
/// Never blocks, never runs a write or an exec unasked. Used when a background
/// job's host has no live approval channel at the moment it dispatches.
pub struct RefuseGated {
    threshold: ShellApprovalThreshold,
    rules: std::sync::Arc<ShellRiskRules>,
}

impl RefuseGated {
    pub fn new(threshold: ShellApprovalThreshold, rules: std::sync::Arc<ShellRiskRules>) -> Self {
        Self { threshold, rules }
    }
}

#[async_trait]
impl ToolApproval for RefuseGated {
    async fn check_call(
        &self,
        tool_name: &str,
        arguments: &str,
        _tool_call_id: &str,
        _cancel: &mut watch::Receiver<bool>,
    ) -> Option<String> {
        approval_policy(tool_name, arguments, &self.threshold, &self.rules).map(|req| {
            format!(
                "Error: {tool_name} needs human approval ({}) and this job has no approval \
                 channel. Nothing was executed. Ask the host agent to run it instead.",
                req.action
            )
        })
    }
}

/// Check if a given risk level meets or exceeds the threshold.
///
/// Risk ordering: Low < Medium < High < Blocked.
pub fn risk_meets_threshold(risk: ShellRisk, threshold: ShellRisk) -> bool {
    fn risk_ordinal(r: ShellRisk) -> u8 {
        match r {
            ShellRisk::Low => 0,
            ShellRisk::Medium => 1,
            ShellRisk::High => 2,
            ShellRisk::Blocked => 3,
        }
    }
    risk_ordinal(risk) >= risk_ordinal(threshold)
}

/// True for the shell tool names registered by the Runtime.
///
/// Single source for two call sites that must agree: the approval policy
/// (which decides whether to ask the user) and the ADR-078 git-refresh
/// nudge (which decides whether to look at git state again). A shell
/// reached by one and missed by the other would be a security gap or a
/// stale-UI bug respectively, so the names live here once rather than
/// being spelled out at both sites.
pub fn is_shell_tool(name: &str) -> bool {
    matches!(name, "bash" | "powershell" | "pwsh" | "shell")
}

/// Whether a tool may not run on an execution path that skips the gate.
///
/// `execute_tool_by_name` runs a tool directly, with no human to ask, so it
/// refuses whatever [`approval_policy`] would gate — otherwise the invariant
/// "a gated tool never runs unasked" would hold for the LLM path only.
pub fn refuses_without_gate(name: &str, params: &serde_json::Value) -> bool {
    is_shell_tool(name)
        || (name == crate::security::self_change::SELF_EVOLVE_TOOL
            && crate::security::self_change::needs_approval(params))
}

/// Decide whether one tool call needs a human before it runs.
///
/// Three branches, in this order:
/// 1. the 4 shell tools — the pre-existing risk assessment, expressed as a
///    policy (a Blocked command yields a request so the caller keeps the hard
///    floor: never asked, never bypassed by "Auto-approve");
/// 2. `self_evolve` — every call except `find` asks, unconditionally: no
///    threshold, no switch, no risk downgrade (design §5, card S5 ②);
/// 3. everything else — `find` included — no prompt.
///
/// `tool_call_id` is stamped by the caller: the policy has no call identity.
pub fn approval_policy(
    name: &str,
    params_json: &str,
    threshold: &ShellApprovalThreshold,
    rules: &ShellRiskRules,
) -> Option<ApprovalRequest> {
    // ── self_evolve: unconditional ───────────────────────────────────────
    if name == crate::security::self_change::SELF_EVOLVE_TOOL {
        let params: serde_json::Value =
            serde_json::from_str(params_json).unwrap_or(serde_json::Value::Null);
        if !crate::security::self_change::needs_approval(&params) {
            return None;
        }
        let action = params
            .get("action")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        return Some(ApprovalRequest {
            tool_name: name.to_string(),
            action: action.clone(),
            // High, not a computed risk: the operation persists a change to
            // this agent's own identity/config.
            risk_level: ShellRisk::High,
            reason: format!("self_evolve `{action}` writes this agent's instance state"),
            executable_paths: Vec::new(),
            provenance_elevated: false,
            tool_call_id: String::new(),
        });
    }

    // ── shell: assessment unchanged ──────────────────────────────────────
    if !is_shell_tool(name) {
        return None;
    }
    let params: serde_json::Value = match serde_json::from_str(params_json) {
        Ok(p) => p,
        Err(e) => {
            tracing::warn!("approval_policy: failed to parse shell params: {}", e);
            return None; // Let the tool report the parse error.
        }
    };
    let command = params
        .get("command")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if command.is_empty() {
        return None; // Unparsable / empty params: let the tool report it.
    }
    // Assess risk (with no provenance lookup in the spawned task context)
    let assessment = shell_risk::assess_shell_risk(command, |_path| None, rules);

    // Blocked commands are rejected unconditionally — a hard safety floor
    // that even "Auto-approve" cannot bypass (e.g. `rm -rf /`).
    if assessment.risk != ShellRisk::Blocked {
        // "Auto-approve" threshold: skip the prompt (Blocked handled above).
        if *threshold == ShellApprovalThreshold::AutoApprove {
            return None;
        }
        let threshold_risk = match threshold {
            ShellApprovalThreshold::Low => ShellRisk::Low,
            ShellApprovalThreshold::Medium => ShellRisk::Medium,
            ShellApprovalThreshold::High => ShellRisk::High,
            ShellApprovalThreshold::AutoApprove => unreachable!(), // handled above
        };
        if !risk_meets_threshold(assessment.risk, threshold_risk) {
            return None;
        }
    }

    Some(ApprovalRequest {
        tool_name: name.to_string(),
        action: command.to_string(),
        risk_level: assessment.risk,
        reason: assessment.reason.clone(),
        executable_paths: assessment.executable_paths.clone(),
        provenance_elevated: assessment.provenance_elevated,
        tool_call_id: String::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rules() -> ShellRiskRules {
        ShellRiskRules::default()
    }

    #[test]
    fn risk_ordinals_are_ordered() {
        assert!(risk_meets_threshold(ShellRisk::Low, ShellRisk::Low));
        assert!(risk_meets_threshold(ShellRisk::High, ShellRisk::Medium));
        assert!(!risk_meets_threshold(ShellRisk::Low, ShellRisk::Medium));
        assert!(risk_meets_threshold(ShellRisk::Blocked, ShellRisk::High));
    }

    #[test]
    fn plain_read_tools_are_never_gated() {
        assert!(
            approval_policy("file_read", r#"{"path":"a"}"#, &ShellApprovalThreshold::Low, &rules())
                .is_none()
        );
    }

    /// The RefuseGated channel refuses a gated call with a message the model
    /// can act on, and lets a benign call straight through — no channel is not
    /// the same thing as "refuse everything".
    #[tokio::test]
    async fn refuse_gated_blocks_only_gated_calls() {
        let route = RefuseGated::new(
            ShellApprovalThreshold::Low,
            std::sync::Arc::new(rules()),
        );
        let (_tx, mut rx) = watch::channel(false);
        let benign = route
            .check_call("file_read", r#"{"path":"a"}"#, "c1", &mut rx)
            .await;
        assert!(benign.is_none(), "benign call must pass");

        let gated = route
            .check_call("shell", r#"{"command":"rm -rf /"}"#, "c2", &mut rx)
            .await;
        assert!(
            gated.as_deref().is_some_and(|m| m.contains("needs human approval")),
            "gated call must be refused with an explicit message, got {gated:?}"
        );
    }
}