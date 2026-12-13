//! Workflow-docs REST surface — the platform-owned `Workflows` library and one
//! directory per workflow.
//!
//! | method | path | purpose |
//! |--------|------|---------|
//! | GET  | `/workflow-docs`          | resolve the caller's view |
//! | POST | `/workflow-docs/workflows` | converge directories for a batch of workflows (PM) |
//!
//! Both handlers are thin on purpose: identity comes from the trusted
//! Gateway headers, the policy lives in [`WorkflowDocsService`], and no
//! handler here decides what an ACL is or where a directory goes.
//!
//! ## Why `POST` is service-gated
//!
//! Minting `Workflows/<workflow_id>` writes an ACL derived from a roster, and
//! the roster is PM's fact — so a caller that can name its own roster could
//! grant itself a workflow's documents. [`WorkflowDocsService::sync`] therefore
//! refuses every identified non-admin caller; PM is admitted because the
//! Gateway authenticates it as its internal service (ADR-076 §决策 10) and
//! forwards it as the trusted local actor, not as a user. An administrator may
//! replay the same push by hand (a targeted re-sync). The gate lives in the
//! service, like `/user-docs/homes`, so this handler stays transport-only.

use axum::Json;
use axum::http::HeaderMap;
use serde::{Deserialize, Serialize};

use crate::api::dto::DirMetaDto;
use crate::api::{ApiError, ApiResult, ApiState, actor_from};
use crate::service::workflow_docs::{WorkflowEntry, WorkflowSpec};

/// One workflow directory on the wire.
#[derive(Debug, Serialize)]
pub struct WorkflowEntryDto {
    /// The `workflow_id` — also the directory name, so the path stays
    /// derivable from the id alone.
    pub workflow_id: String,
    pub dir: DirMetaDto,
    /// Human path (`Workflows/w-d3e1a502`). This is what "copy path" publishes
    /// and what a task's `doc_refs` carries; the UI label (the workflow
    /// *title*) is the client's business, the path is the truth.
    pub path: String,
    /// `true` when this call created the directory.
    pub created: bool,
}

impl From<WorkflowEntry> for WorkflowEntryDto {
    fn from(e: WorkflowEntry) -> Self {
        Self {
            workflow_id: e.workflow_id,
            dir: DirMetaDto::from(e.dir),
            path: e.path,
            created: e.created,
        }
    }
}

/// `GET /workflow-docs` response.
///
/// `library` is the `Workflows` shelf (View-open for every authenticated
/// caller; Edit stays admin-only). `workflows` is the ACL-filtered set the
/// caller may `view` — "which workflows does this caller have documents for".
#[derive(Debug, Serialize)]
pub struct WorkflowDocsDto {
    pub library: Option<DirMetaDto>,
    pub workflows: Vec<WorkflowEntryDto>,
}

/// `POST /workflow-docs/workflows` body — PM's roster push, batched so the
/// startup backfill is one request instead of one per workflow.
#[derive(Debug, Deserialize)]
pub struct SyncBody {
    pub workflows: Vec<SyncItem>,
}

/// One workflow in the push.
#[derive(Debug, Deserialize)]
pub struct SyncItem {
    pub workflow_id: String,
    /// The workflow's title — the human label the directory is displayed with.
    #[serde(default)]
    pub title: Option<String>,
    /// Principals that get `edit`: owner ∪ members, as PM resolved them.
    #[serde(default)]
    pub members: Vec<String>,
}

/// `POST /workflow-docs/workflows` response.
#[derive(Debug, Serialize)]
pub struct SyncDto {
    pub workflows: Vec<WorkflowEntryDto>,
}

/// `GET /workflow-docs` — resolve (and provision the container for) the
/// caller's workflow-docs area.
pub async fn get_workflow_docs(
    state: ApiState,
    headers: HeaderMap,
) -> ApiResult<Json<WorkflowDocsDto>> {
    let actor = actor_from(&headers);
    let view = state
        .workflow_docs
        .resolve(&actor)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(WorkflowDocsDto {
        library: view.library.map(DirMetaDto::from),
        workflows: view.workflows.into_iter().map(Into::into).collect(),
    }))
}

/// `POST /workflow-docs/workflows` — converge one directory per workflow.
pub async fn sync_workflows(
    state: ApiState,
    headers: HeaderMap,
    Json(body): Json<SyncBody>,
) -> ApiResult<Json<SyncDto>> {
    let actor = actor_from(&headers);
    let specs: Vec<WorkflowSpec> = body
        .workflows
        .into_iter()
        .map(|item| WorkflowSpec {
            workflow_id: item.workflow_id,
            title: item.title,
            members: item.members,
        })
        .collect();
    let entries = state
        .workflow_docs
        .sync(&actor, &specs)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(SyncDto {
        workflows: entries.into_iter().map(Into::into).collect(),
    }))
}
