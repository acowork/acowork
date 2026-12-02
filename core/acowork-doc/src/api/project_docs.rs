//! Project-docs REST surface — the platform-owned `项目管理` library and one
//! directory per project.
//!
//! | method | path | purpose |
//! |--------|------|---------|
//! | GET  | `/project-docs`          | resolve the caller's view |
//! | POST | `/project-docs/projects` | converge directories for a batch of projects (PM) |
//!
//! Both handlers are thin on purpose: identity comes from the trusted
//! Gateway headers, the policy lives in [`ProjectDocsService`], and no
//! handler here decides what an ACL is or where a directory goes.
//!
//! ## Why `POST` is service-gated
//!
//! Minting `项目管理/<project_id>` writes an ACL derived from a roster, and
//! the roster is PM's fact — so a caller that can name its own roster could
//! grant itself a project's documents. [`ProjectDocsService::sync`] therefore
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
use crate::service::project_docs::{ProjectEntry, ProjectSpec};

/// One project directory on the wire.
#[derive(Debug, Serialize)]
pub struct ProjectEntryDto {
    /// The `project_id` — also the directory name, so the path stays
    /// derivable from the id alone.
    pub project_id: String,
    pub dir: DirMetaDto,
    /// Human path (`项目管理/p-1a2b3c`). This is what "copy path" publishes
    /// and what a task's `doc_refs` carries; the UI label (the project
    /// *title*) is the client's business, the path is the truth.
    pub path: String,
    /// `true` when this call created the directory.
    pub created: bool,
}

impl From<ProjectEntry> for ProjectEntryDto {
    fn from(e: ProjectEntry) -> Self {
        Self {
            project_id: e.project_id,
            dir: DirMetaDto::from(e.dir),
            path: e.path,
            created: e.created,
        }
    }
}

/// `GET /project-docs` response.
///
/// `library` is `None` for everyone but an administrator — the container is
/// admin-only and a regular member reaches their projects directly. `projects`
/// is the ACL-filtered set the caller may `view`, so it is the answer to
/// "which projects does this caller have documents for".
#[derive(Debug, Serialize)]
pub struct ProjectDocsDto {
    pub library: Option<DirMetaDto>,
    pub projects: Vec<ProjectEntryDto>,
}

/// `POST /project-docs/projects` body — PM's roster push, batched so the
/// startup backfill is one request instead of one per project.
#[derive(Debug, Deserialize)]
pub struct SyncBody {
    pub projects: Vec<SyncItem>,
}

/// One project in the push.
#[derive(Debug, Deserialize)]
pub struct SyncItem {
    pub project_id: String,
    /// The project's title — the human label the directory is displayed with.
    #[serde(default)]
    pub title: Option<String>,
    /// Principals that get `edit`: owner ∪ members, as PM resolved them.
    #[serde(default)]
    pub members: Vec<String>,
}

/// `POST /project-docs/projects` response.
#[derive(Debug, Serialize)]
pub struct SyncDto {
    pub projects: Vec<ProjectEntryDto>,
}

/// `GET /project-docs` — resolve (and provision the container for) the
/// caller's project-docs area.
pub async fn get_project_docs(
    state: ApiState,
    headers: HeaderMap,
) -> ApiResult<Json<ProjectDocsDto>> {
    let actor = actor_from(&headers);
    let view = state
        .project_docs
        .resolve(&actor)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(ProjectDocsDto {
        library: view.library.map(DirMetaDto::from),
        projects: view.projects.into_iter().map(Into::into).collect(),
    }))
}

/// `POST /project-docs/projects` — converge one directory per project.
pub async fn sync_projects(
    state: ApiState,
    headers: HeaderMap,
    Json(body): Json<SyncBody>,
) -> ApiResult<Json<SyncDto>> {
    let actor = actor_from(&headers);
    let specs: Vec<ProjectSpec> = body
        .projects
        .into_iter()
        .map(|item| ProjectSpec {
            project_id: item.project_id,
            title: item.title,
            members: item.members,
        })
        .collect();
    let entries = state
        .project_docs
        .sync(&actor, &specs)
        .await
        .map_err(ApiError::from)?;
    Ok(Json(SyncDto {
        projects: entries.into_iter().map(Into::into).collect(),
    }))
}
