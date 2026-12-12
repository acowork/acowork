//! Project document-directory sync: push `project id + current roster` to
//! the doc domain.
//!
//! ## Why a middleware module
//!
//! Same layer and rationale as [`crate::group_chat`]: project writes land in
//! both REST (`api::projects`) and MCP (`mcp::tools`). Putting the doc push
//! inside either surface would force the other to depend on it. This module
//! only needs the data model and [`crate::gateway_client`]; both surfaces
//! call down into it.
//!
//! ## What is pushed
//!
//! Doc accepts three facts: the directory is named `Projects/<project_id>`
//! (**name always equals id**, otherwise published `doc_refs` break), the
//! display label is the project title (`display_name` — a retitle changes
//! the label only), and the ACL is this push's roster.
//!
//! ## One roster implementation
//!
//! "Participants = owner ∪ members" already has a single implementation
//! ([`crate::group_chat::GroupChatSpec::for_project`], also used by group
//! chat). Document ACL reuses that result so an ownership transfer or
//! membership change cannot leave chat and docs out of sync.
//!
//! Best-effort: PM is the source of truth for projects and roster; the next
//! doc push converges. Failures are logged only — a missing directory is
//! repaired by the startup backfill.

use crate::group_chat::GatewayHandle;
use crate::types::Project;

/// Facts one push needs about a project.
#[derive(Debug, Clone)]
pub(crate) struct ProjectDocsSpec {
    pub project_id: String,
    /// Project title — stored as the directory `display_name` so the UI can
    /// render `p-1a2b3c` as `ACowork` while the path stays `Projects/p-1a2b3c`.
    pub title: String,
    /// Principals that receive `edit` (owner ∪ members; see module docs).
    pub members: Vec<String>,
}

impl ProjectDocsSpec {
    pub(crate) fn for_project(project: &Project) -> Self {
        Self {
            project_id: project.id.as_str().to_string(),
            title: project.title.clone(),
            members: crate::group_chat::GroupChatSpec::for_project(project).participants,
        }
    }
}

/// Push a batch of projects to the doc domain (startup backfill is one
/// request, not one per project).
///
/// Returns whether doc converged on the whole batch — the backfill loop uses
/// that to decide whether to retry. Single-write paths ignore the bool (the
/// next mutation pushes again).
pub(crate) async fn push(gateway: &GatewayHandle, specs: &[ProjectDocsSpec]) -> bool {
    let Some((gw_url, token)) = gateway else {
        // No Gateway (standalone / test): nothing to push, not a failure.
        return true;
    };
    if specs.is_empty() {
        return true;
    }
    let client = crate::gateway_client::GatewayClient::new(gw_url.clone(), token.clone());
    let payload: Vec<crate::gateway_client::ProjectDocPush> = specs
        .iter()
        .map(|s| crate::gateway_client::ProjectDocPush {
            project_id: s.project_id.clone(),
            title: s.title.clone(),
            members: s.members.clone(),
        })
        .collect();
    client.sync_project_docs(&payload).await
}

/// Converge one project directory (create / owner change / membership /
/// retitle share this entry point).
pub(crate) fn sync_for(gateway: &GatewayHandle, project: &Project) {
    sync(gateway, ProjectDocsSpec::for_project(project));
}

/// Push a single project (implementation behind [`sync_for`], reusable by
/// batch paths).
fn sync(gateway: &GatewayHandle, spec: ProjectDocsSpec) {
    if gateway.is_none() {
        return;
    }
    let gateway = gateway.clone();
    tokio::spawn(async move {
        push(&gateway, &[spec]).await;
    });
}
