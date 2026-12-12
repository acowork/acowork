//! Workflow document-directory sync: push `workflow id + current roster` to
//! the doc domain.
//!
//! ## Why a middleware module
//!
//! Same layer and rationale as [`crate::group_chat`]: workflow writes land in
//! both REST (`api::workflows`) and MCP (`workflow_mcp::tools`). Putting the
//! doc push inside either surface would force the other to depend on it.
//! This module only needs the data model and [`crate::gateway_client`]; both
//! surfaces call down into it.
//!
//! ## What is pushed
//!
//! Doc accepts three facts: the directory is named `Workflows/<workflow_id>`
//! (**name always equals id**, otherwise published `doc_refs` break), the
//! display label is the workflow title (`display_name` — a retitle changes
//! the label only), and the ACL is this push's roster.
//!
//! ## One roster implementation
//!
//! "Participants = owner ∪ members" already has a single implementation
//! ([`crate::group_chat::GroupChatSpec::for_workflow`], also used by group
//! chat). Document ACL reuses that result so an ownership transfer or
//! membership change cannot leave chat and docs out of sync.
//!
//! Best-effort: PM is the source of truth for workflows and roster; the next
//! doc push converges. Failures are logged only — a missing directory is
//! repaired by the startup backfill.

use crate::group_chat::GatewayHandle;
use crate::types::Workflow;

/// Facts one push needs about a workflow.
#[derive(Debug, Clone)]
pub(crate) struct WorkflowDocsSpec {
    pub workflow_id: String,
    /// Workflow title — stored as the directory `display_name` so the UI can
    /// render `w-d3e1a502` as a readable name while the path stays
    /// `Workflows/w-d3e1a502`.
    pub title: String,
    /// Principals that receive `edit` (owner ∪ members; see module docs).
    pub members: Vec<String>,
}

impl WorkflowDocsSpec {
    pub(crate) fn for_workflow(workflow: &Workflow) -> Self {
        Self {
            workflow_id: workflow.id.as_str().to_string(),
            title: workflow.title.clone(),
            members: crate::group_chat::GroupChatSpec::for_workflow(workflow).participants,
        }
    }
}

/// Push a batch of workflows to the doc domain (startup backfill is one
/// request, not one per workflow).
///
/// Returns whether doc converged on the whole batch — the backfill loop uses
/// that to decide whether to retry. Single-write paths ignore the bool (the
/// next mutation pushes again).
pub(crate) async fn push(gateway: &GatewayHandle, specs: &[WorkflowDocsSpec]) -> bool {
    let Some((gw_url, token)) = gateway else {
        // No Gateway (standalone / test): nothing to push, not a failure.
        return true;
    };
    if specs.is_empty() {
        return true;
    }
    let client = crate::gateway_client::GatewayClient::new(gw_url.clone(), token.clone());
    let payload: Vec<crate::gateway_client::WorkflowDocPush> = specs
        .iter()
        .map(|s| crate::gateway_client::WorkflowDocPush {
            workflow_id: s.workflow_id.clone(),
            title: s.title.clone(),
            members: s.members.clone(),
        })
        .collect();
    client.sync_workflow_docs(&payload).await
}

/// Converge one workflow directory (create / owner change / membership /
/// retitle share this entry point).
pub(crate) fn sync_for(gateway: &GatewayHandle, workflow: &Workflow) {
    sync(gateway, WorkflowDocsSpec::for_workflow(workflow));
}

/// Push a single workflow (implementation behind [`sync_for`], reusable by
/// batch paths).
fn sync(gateway: &GatewayHandle, spec: WorkflowDocsSpec) {
    if gateway.is_none() {
        return;
    }
    let gateway = gateway.clone();
    tokio::spawn(async move {
        push(&gateway, &[spec]).await;
    });
}
