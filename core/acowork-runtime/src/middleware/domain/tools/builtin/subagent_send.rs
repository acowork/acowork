//! ADR-135: in-process specialist dispatch (`subagent_send`).
//!
//! Separate from Gateway `intent_send` (ADR-135 D7): this tool runs only on
//! the primary host when `[subagents] enabled`, returns the specialist's
//! reply in the same tool result, and never reuses a child conversation
//! (one-shot sessions). Child hosts do not register it (D6).

use acowork_core::tools::traits::{Tool, ToolContext, ToolResult, ToolSpec};
use async_trait::async_trait;
use serde_json::Value;
use std::sync::Arc;
use tokio::sync::Mutex;

use crate::middleware::domain::package::subagent_host::{
    wait_for_subagent_turn, SubagentDispatchRequest, SubagentHostManager,
};

/// Config for the in-process specialist tool.
#[derive(Clone)]
pub struct SubagentSendConfig {
    /// Catalog suffix appended to the tool description (same source as the
    /// system-prompt "available subagents" block).
    pub catalog: Option<String>,
    /// Late-bound host manager (created at agent boot when subagents are on).
    pub host: Arc<Mutex<SubagentHostManager>>,
}

impl std::fmt::Debug for SubagentSendConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SubagentSendConfig")
            .field("catalog", &self.catalog.is_some())
            .field("host", &"SubagentHostManager")
            .finish()
    }
}

pub struct SubagentSendTool {
    config: SubagentSendConfig,
}

impl SubagentSendTool {
    pub fn new(config: SubagentSendConfig) -> Self {
        Self { config }
    }

    fn spec_value(&self) -> ToolSpec {
        let mut description = String::from(
            "Send ONE atomic task to an in-package specialist and wait for its reply in this tool \
             result (ADR-135 D19). Target is the specialist name from this tool's description \
             (e.g. `reviewer`). Fresh one-shot session per call. `params` must stay under 4 KiB \
             (serialized) — one goal, a few paths, no transcript dump; split work across calls. \
             Peer agents on the Gateway use `intent_send` instead.",
        );
        if let Some(catalog) = &self.config.catalog {
            description.push_str(catalog);
        }
        ToolSpec {
            name: "subagent_send".to_string(),
            description,
            input_schema: serde_json::json!({
                "type": "object",
                "properties": {
                    "target": {
                        "type": "string",
                        "description": "Specialist name listed in this tool's description (e.g. `reviewer`). Do not use a Gateway instance UUID or a `subagent:` prefix."
                    },
                    "action": {
                        "type": "string",
                        "description": "Capability action on that specialist (from the catalog / child manifest)."
                    },
                    "params": {
                        "type": "object",
                        "description": "Compact brief (≤ 4 KiB JSON). Prefer keys goal / scope / constraints. One goal only — no parent chat paste. Chain prior findings as short bullets when needed."
                    }
                },
                "required": ["target", "action"]
            }),
        }
    }

    fn fail(content: impl Into<String>) -> ToolResult {
        ToolResult {
            content_parts: None,
            ok: false,
            content: String::new(),
            error: Some(content.into()),
            token_usage: None,
        }
    }
}

#[async_trait]
impl Tool for SubagentSendTool {
    fn spec(&self) -> ToolSpec {
        self.spec_value()
    }

    async fn execute(
        &self,
        _params: Value,
        _work_dir: Option<&str>,
    ) -> acowork_core::error::Result<ToolResult> {
        Ok(Self::fail(
            "subagent_send must be dispatched via execute_with_context (no session context reached the tool)",
        ))
    }

    async fn execute_with_context(
        &self,
        params: Value,
        ctx: &ToolContext,
    ) -> acowork_core::error::Result<ToolResult> {
        let mut target = match params.get("target").and_then(|v| v.as_str()) {
            Some(t) if !t.trim().is_empty() => t.trim().to_string(),
            _ => return Ok(Self::fail("Missing required parameter 'target'")),
        };
        // Tolerate a leftover `subagent:` prefix from older prompts.
        if let Some(rest) = target.strip_prefix("subagent:") {
            target = rest.trim().to_string();
        }
        if target.is_empty() {
            return Ok(Self::fail(
                "Missing specialist name in 'target' (expected a catalog name such as `reviewer`).",
            ));
        }
        let action = match params.get("action").and_then(|v| v.as_str()) {
            Some(a) if !a.trim().is_empty() => a.trim().to_string(),
            _ => return Ok(Self::fail("Missing required parameter 'action'")),
        };

        // Attachments / Gateway fields are not on this schema; reject if a
        // model still sends them so files are never silently dropped.
        if params
            .get("attachments")
            .and_then(|v| v.as_array())
            .is_some_and(|a| !a.is_empty())
        {
            return Ok(Self::fail(
                "Attachments are not supported on subagent_send (ADR-135 D7). \
                 Remove attachments or use intent_send for a Gateway agent instance.",
            ));
        }

        let intent_params = params
            .get("params")
            .cloned()
            .unwrap_or_else(|| serde_json::json!({}));
        // One-shot: never reuse a child conversation_id.
        let conversation_id = None;

        // Release the host-manager mutex while waiting so D12 U4 card
        // write-back (and reclaim) are not blocked for the whole turn.
        let turn = {
            let mut guard = self.config.host.lock().await;
            match guard
                .start_dispatch(SubagentDispatchRequest {
                    name: target.clone(),
                    action: action.clone(),
                    params: intent_params,
                    conversation_id,
                    parent_session_id: ctx.session_id.clone(),
                })
                .await
            {
                Ok(t) => t,
                Err(e) => return Ok(Self::fail(e)),
            }
        };
        let mut turn = turn;
        let wait = wait_for_subagent_turn(&mut turn).await;
        let outcome = {
            let mut guard = self.config.host.lock().await;
            guard.finish_dispatch(turn, wait).await
        };
        Ok(match outcome {
            Ok(r) => ToolResult {
                content_parts: None,
                ok: true,
                content: r.content,
                error: None,
                token_usage: None,
            },
            Err(e) => Self::fail(e),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acowork_core::tools::traits::ToolContext;

    #[test]
    fn test_subagent_send_spec() {
        // Spec does not need a live host — only catalog text.
        // Build via a throwaway manager is heavy; assert schema shape on a
        // minimal stub by constructing with from_prepared empty scan is
        // enough once host exists. Here we only check the name/schema
        // constants by instantiating after a tiny host manager.
        let mgr = SubagentHostManager::from_prepared(
            &crate::middleware::domain::package::subagents::PreparedSubagents::default(),
            acowork_core::SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let tool = SubagentSendTool::new(SubagentSendConfig {
            catalog: Some(" `reviewer` (Reviewer; actions: [review]);".into()),
            host: Arc::new(Mutex::new(mgr)),
        });
        let spec = tool.spec();
        assert_eq!(spec.name, "subagent_send");
        assert!(spec.description.contains("reviewer"));
        assert!(spec.input_schema["properties"].get("conversation_id").is_none());
        assert!(spec.input_schema["properties"].get("attachments").is_none());
    }

    #[tokio::test]
    async fn test_subagent_send_missing_target() {
        let mgr = SubagentHostManager::from_prepared(
            &crate::middleware::domain::package::subagents::PreparedSubagents::default(),
            acowork_core::SubagentsConfig {
                enabled: true,
                ..Default::default()
            },
        );
        let tool = SubagentSendTool::new(SubagentSendConfig {
            catalog: None,
            host: Arc::new(Mutex::new(mgr)),
        });
        let result = tool
            .execute_with_context(
                serde_json::json!({ "action": "review" }),
                &ToolContext::default(),
            )
            .await
            .unwrap();
        assert!(!result.ok);
        assert!(result
            .error
            .unwrap()
            .contains("Missing required parameter 'target'"));
    }
}
