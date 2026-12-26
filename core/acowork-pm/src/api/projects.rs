//! `projects` handlers（**P1 实现**）。内部路径不带 `/api` 前缀，
//! 公开路径为 `/api/pm/projects/*`（见 [`routes::pm_router`]）。

use axum::Json;
use axum::extract::{Path, Query, State};

use crate::types::{
    AddProjectMember, CreateProject, MemberKind, Project, ProjectId, ProjectStatus, UpdateProject,
};

use super::ApiState;

// ────────────────────────────────────────────────────────────────────────────
// GET /projects
// ────────────────────────────────────────────────────────────────────────────

/// List the projects the caller may see.
///
/// Future extension point: `?status=active&include_archived=true`.
///
/// Visibility is membership (`Project::is_visible_to`): the list is the
/// Desktop's discovery surface, so a caller must not be handed projects whose
/// bot members it cannot even resolve ("Bot instance not found" was exactly
/// what a non-member saw after opening one). The caller identity is the
/// Gateway-injected, trustworthy `x-actor` / `x-actor-admin` pair.
#[tracing::instrument(skip(state))]
pub async fn list(
    State(state): State<ApiState>,
    headers: axum::http::HeaderMap,
    Query(page): Query<super::page::PageQuery>,
) -> Result<Json<super::page::ListPage<Project>>, crate::error::PmError> {
    let projects = state.store.list_projects().await?;
    let (actor, is_admin) = super::caller(&headers);
    // 过滤先于分页：`total` 数的是调用者看得见的项目。
    let visible = projects
        .into_iter()
        .filter(|p| p.is_visible_to(actor, is_admin))
        .collect();
    Ok(Json(super::page::ListPage::of(
        visible,
        page.offset,
        page.limit,
    )))
}

// ────────────────────────────────────────────────────────────────────────────
// GET /projects/counts
// ────────────────────────────────────────────────────────────────────────────

/// Per-project task tallies (`total` / `submitted`).
///
/// Exists so the desktop home screen stops paging through full task lists to
/// render two numbers: `/projects/{pid}/tasks` returns every task entity
/// (503 KB for the largest project in a real store) and the caller only ever
/// did `.length` plus one `filter`. Answered from the in-memory index, so it
/// never opens a `task.json`.
///
/// Registered on a static path segment — `matchit` prefers it over
/// `/projects/{pid}`, so no conflict with the project detail route.
#[tracing::instrument(skip(state))]
pub async fn counts(
    State(state): State<ApiState>,
) -> Result<Json<Vec<crate::types::ProjectCounts>>, crate::error::PmError> {
    let counts = state.store.project_counts().await?;
    Ok(Json(counts))
}

// ────────────────────────────────────────────────────────────────────────────
// POST /projects
// ────────────────────────────────────────────────────────────────────────────

/// 创建项目。
///
/// `created_by` 来自 HTTP header `X-Actor`（Gateway 注入当前用户/Agent ID）。
#[tracing::instrument(skip(state, input))]
pub async fn create(
    State(state): State<ApiState>,
    headers: axum::http::HeaderMap,
    Json(input): Json<CreateProject>,
) -> Result<Json<Project>, crate::error::PmError> {
    let created_by = headers
        .get("x-actor")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unknown");
    // ADR-076 §决策 11: REST 面 = 人类操作面，actor 恒为 User（Gateway
    // 注入 token user_id；local 模式注入常量 "human"）。
    let project = state
        .store
        .create_project_as(input, created_by, MemberKind::User)
        .await?;
    // Design 27 Phase 2: every project gets exactly one group chat,
    // ensured idempotently in the chat domain through the Gateway.
    // Best-effort — a missing chat must not fail project creation.
    if let Some((gw_url, token)) = &state.gateway {
        let provisioner = crate::gateway_client::GatewayClient::new(gw_url.clone(), token.clone());
        let pid = project.id.as_str().to_string();
        let title = project.title.clone();
        let participants = group_participants(&project);
        let owner = project.owner().to_string();
        tokio::spawn(async move {
            provisioner
                .ensure_group(&pid, &title, &participants, &owner)
                .await;
        });
    }
    // The project's document directory (`Projects/<id>`) is as automatic as
    // its group chat: created here so a member finds `doc_path` usable on the
    // first task, best-effort for the same reason.
    crate::project_docs::sync_for(&state.gateway, &project);
    Ok(Json(project))
}

/// The group chat's participant set: the owner plus whoever the
/// store recorded as members (both faces seed the creator into `members`;
/// `owner_id` — set on an ownership transfer — takes precedence over
/// `created_by` via `Project::owner`). `sync_group` **converges** the set to
/// exactly this list, so the owner must always be in it — a members-only
/// list would evict the human owner from the group chat (and flip the
/// session's `has_human_participant` fact) on the first member add/remove.
pub(crate) fn group_participants(project: &Project) -> Vec<String> {
    crate::group_chat::GroupChatSpec::for_project(project).participants
}

/// Push a project's current group facts — roster, **owner** and **title** —
/// into the chat domain through the Gateway (design 27 §8.3). Every mutation
/// that can change one of them (member add / remove, ownership transfer, a
/// rename) calls this, so the project group's ADR-098 governor (the id allowed
/// to write its `chat.md`) and its displayed name never drift from the
/// project's.
///
/// Best-effort, same rule as provisioning: the PM store is the source of truth,
/// the next call converges, and a failure is logged by the client rather than
/// surfaced to the caller. No-op without a Gateway (standalone / test mode).
/// Takes the gateway pair (not `ApiState`) so the MCP surface — which has its
/// own state type — can push the identical update. A member added through
/// `pm_add_project_member` must join the project group chat exactly as one
/// added through REST does; two faces, one sync path (design 32 §2 principle 5).
pub(crate) fn sync_group_chat(gateway: &Option<(String, Option<String>)>, project: &Project) {
    // An archived project is kept for reference only: its channel belongs to
    // the members now, and this push means "the container is alive" to the
    // chat domain — it would both resurrect a channel they deleted and clear
    // the delete stamp `mark_group_deleted` set. `delete` and the archive
    // transition below are the only archive-side pushes.
    if project.status == ProjectStatus::Archived {
        return;
    }
    crate::group_chat::sync(
        gateway,
        crate::group_chat::GroupChatSpec::for_project(project),
    );
}

/// Push "this project is archived" to the chat domain (design 27 §4.4).
/// Unlike provisioning this one MUST arrive: the user service's delete gate
/// reads the stamp as a hard precondition, and a deleted project is never
/// replayed — `sync_group_chat` only ever runs for live projects, and the
/// trash has no re-push path. So the push retries on the same bounded
/// backoff window the group-chat backfill uses (~2 min of Gateway / user
/// service warm-up covers the realistic miss: the Gateway answers 503 while
/// the user service is still starting). Still best-effort at the end of the
/// window: a loss costs a group chat nobody — not even an admin — can
/// delete (the project-alive gate is identity-blind), never a project that
/// fails to delete.
fn mark_group_deleted(state: &ApiState, pid: &ProjectId) {
    crate::group_chat::mark_deleted(&state.gateway, pid.as_str());
}

// ────────────────────────────────────────────────────────────────────────────
// Governance — who may mutate a project
// ────────────────────────────────────────────────────────────────────────────

/// Only the project's owner (`Project::owner()` = `owner_id ?? created_by`) or
/// a platform admin may mutate the project itself — rename / description /
/// status (PATCH), delete, the member roster (add / remove), and the ownership
/// transfer. Before this the check existed solely on `transfer_owner`, so a
/// plain member could delete a project they were merely invited to while the
/// owner had no more say than a stranger.
///
/// The caller identity is the `x-actor` / `x-actor-admin` pair the Gateway
/// reverse proxy injects from the authenticated token; a client-claimed value
/// is dropped there (`acowork-gateway/src/http/pm_proxy.rs`), so PM can trust
/// them as identity. PM has no account store of its own, and a PM socket
/// reachable by anything other than its own Gateway is outside this design (it
/// binds loopback by default).
///
/// The **rule** lives in [`Project::can_govern`] so the MCP surface
/// (`pm_add_project_member`) enforces exactly the same thing — two faces, one
/// authorization model (design 32 §2 principle 5).
fn require_governance(
    headers: &axum::http::HeaderMap,
    project: &Project,
    action: &str,
) -> Result<(), crate::error::PmError> {
    let (actor, is_admin) = super::caller(headers);
    if project.can_govern(actor, is_admin) {
        return Ok(());
    }
    Err(crate::error::PmError::Forbidden(format!(
        "only the project owner or an admin can {action}"
    )))
}

// ────────────────────────────────────────────────────────────────────────────
// GET /projects/:pid
// ────────────────────────────────────────────────────────────────────────────

#[tracing::instrument(skip(state))]
pub async fn get(
    State(state): State<ApiState>,
    Path(pid): Path<String>,
) -> Result<Json<Project>, crate::error::PmError> {
    let pid = pid.parse::<ProjectId>()?;
    let project = state
        .store
        .get_project(&pid)
        .await?
        .ok_or(crate::error::PmError::ProjectNotFound(pid.to_string()))?;
    Ok(Json(project))
}

// ────────────────────────────────────────────────────────────────────────────
// PATCH /projects/:pid
// ────────────────────────────────────────────────────────────────────────────

#[tracing::instrument(skip(state, input))]
pub async fn update(
    State(state): State<ApiState>,
    Path(pid): Path<String>,
    headers: axum::http::HeaderMap,
    Json(input): Json<UpdateProject>,
) -> Result<Json<Project>, crate::error::PmError> {
    let pid = pid.parse::<ProjectId>()?;
    let before = state
        .store
        .get_project(&pid)
        .await?
        .ok_or_else(|| crate::error::PmError::ProjectNotFound(pid.to_string()))?;
    require_governance(&headers, &before, "update the project")?;
    // Design 27 §2.1 T2-a: completing a project ends every agent task
    // context under it. `closing_project_contexts` must run before the
    // mutation (afterwards the status is gone).
    let closing = if input.status == Some(crate::types::ProjectStatus::Completed)
        && before.status != crate::types::ProjectStatus::Completed
    {
        Some(pid.clone())
    } else {
        None
    };
    let project = state.store.update_project(&pid, input).await?;
    if let Some(pid) = closing
        && let Ok(tasks) = state.store.closing_project_contexts(&pid).await
    {
        super::tasks::close_task_contexts(
            &state.gateway,
            tasks.into_iter().map(|t| (pid.clone(), t)),
        )
        .await;
    }
    // Design 27 §4.4 travels on the status change, not only on DELETE: an
    // archived project's channel is the members' to delete, and the stamp is
    // what puts that button in front of them. Until this existed, archiving a
    // project left its channel ending its days undeletable — PM kept the row
    // (so nothing pushed) while `delete_session` refuses a live container.
    // Un-archiving goes the other way: the container is alive again, so the
    // roster is re-pushed and the chat domain clears the stamp on any push.
    if project.status != before.status {
        if project.status == ProjectStatus::Archived {
            mark_group_deleted(&state, &pid);
        } else {
            sync_group_chat(&state.gateway, &project);
        }
    }
    // The project channel is named after the project (the chat domain refuses
    // a user-side rename of a `project_group`), so a rename has to travel to
    // the session row — otherwise the sidebar keeps showing the old title until
    // the next member churn. Same converge-on-push path as the roster/owner.
    if project.title != before.title {
        sync_group_chat(&state.gateway, &project);
        // A retitle only moves the doc directory's **display label**
        // (`Projects/<id>` keeps the id) — pushed for the same reason as the
        // chat name: the sidebar must not keep showing the old title.
        crate::project_docs::sync_for(&state.gateway, &project);
    }
    Ok(Json(project))
}

// ────────────────────────────────────────────────────────────────────────────
// DELETE /projects/:pid
// ────────────────────────────────────────────────────────────────────────────

/// 删除项目。
///
/// Query: `?cascade=true` 强制级联删除所有任务（默认 false，返回 409 若仍有任务）。
#[tracing::instrument(skip(state))]
pub async fn delete(
    State(state): State<ApiState>,
    Path(pid): Path<String>,
    headers: axum::http::HeaderMap,
    query: axum::extract::Query<DeleteProjectQuery>,
) -> Result<axum::http::StatusCode, crate::error::PmError> {
    let pid = pid.parse::<ProjectId>()?;
    let project = state
        .store
        .get_project(&pid)
        .await?
        .ok_or_else(|| crate::error::PmError::ProjectNotFound(pid.to_string()))?;
    require_governance(&headers, &project, "delete the project")?;
    // Design 27 §2.1 T2-a: deleting the project ends all its agent task
    // contexts (snapshot before the cascade removes the data).
    let closing = state
        .store
        .closing_project_contexts(&pid)
        .await
        .unwrap_or_default();
    state.store.delete_project(&pid, query.cascade).await?;
    super::tasks::close_task_contexts(
        &state.gateway,
        closing.into_iter().map(|t| (pid.clone(), t)),
    )
    .await;
    // The project is gone, so its group chat is now deletable by its owner
    // (design 27 §4.4). Nothing is deleted here — the chat is stamped, and a
    // human decides when the history goes. Best-effort: a project without its
    // mark still deleted correctly, the channel just stays undeletable.
    mark_group_deleted(&state, &pid);
    Ok(axum::http::StatusCode::NO_CONTENT)
}

#[derive(Debug, serde::Deserialize)]
pub struct DeleteProjectQuery {
    #[serde(default)]
    pub cascade: bool,
}

// ────────────────────────────────────────────────────────────────────────────
// POST /projects/:pid/members
// ────────────────────────────────────────────────────────────────────────────

/// 添加项目成员（Agent 实例或人类账号，ADR-076 §决策 11）。
///
/// `kind: "agent"`（缺省）时按 `AgentDirectory::agent_exists`
/// （设计 §9.1 / ADR-073，instance_id 维度）校验 Agent 存在；
/// `kind: "user"` 跳过该校验（PM 服务无用户目录，user_id 由前端从
/// 已认证的账号目录取得）。重复添加 → 409 `member_already_exists`。
#[tracing::instrument(skip(state, input))]
pub async fn add_member(
    State(state): State<ApiState>,
    Path(pid): Path<String>,
    headers: axum::http::HeaderMap,
    Json(input): Json<AddProjectMember>,
) -> Result<Json<Project>, crate::error::PmError> {
    let pid = pid.parse::<ProjectId>()?;
    // Inviting is a governance act, not a membership right: owner or admin
    // only (a member must not be able to widen a project they were invited to).
    let current = state
        .store
        .get_project(&pid)
        .await?
        .ok_or_else(|| crate::error::PmError::ProjectNotFound(pid.to_string()))?;
    require_governance(&headers, &current, "add a member")?;
    // 校验 Agent 存在（宽松目录跳过）。Agent 成员必须是真实存在的实例；
    // 人类成员只受“同一 instance_id 不能重复”约束（store 层）。
    if input.kind == MemberKind::Agent && !state.agent_dir.agent_exists(&input.instance_id).await {
        return Err(crate::error::PmError::BadRequest(format!(
            "agent instance not found in agent directory: {}",
            input.instance_id
        )));
    }
    let project = state
        .store
        .add_project_member(&pid, &input.instance_id, input.kind)
        .await?;
    // Design 27 Phase 2 + §8.3: a new project member joins the project
    // group chat too. `sync_group` converges the participant set to the
    // project's current members — the old `ensure_group` call was idempotent
    // on `project_id` but never actually added the newcomer.
    sync_group_chat(&state.gateway, &project);
    // The newcomer also gets `edit` on the project's document directory — the
    // two sets are the same roster, so they converge on the same push.
    crate::project_docs::sync_for(&state.gateway, &project);
    Ok(Json(project))
}

// ────────────────────────────────────────────────────────────────────────────
// DELETE /projects/:pid/members/:instance_id
// ────────────────────────────────────────────────────────────────────────────

/// 移除项目成员。
///
/// 成员名下仍有未完成任务 → 409 `member_has_open_tasks`（显式失败，
/// 任务要先转走或完成）。成员不存在 → 404 `member_not_found`。
#[tracing::instrument(skip(state))]
pub async fn remove_member(
    State(state): State<ApiState>,
    Path((pid, instance_id)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
) -> Result<Json<Project>, crate::error::PmError> {
    let pid = pid.parse::<ProjectId>()?;
    let current = state
        .store
        .get_project(&pid)
        .await?
        .ok_or_else(|| crate::error::PmError::ProjectNotFound(pid.to_string()))?;
    require_governance(&headers, &current, "remove a member")?;
    let project = state
        .store
        .remove_project_member(&pid, &instance_id)
        .await?;
    // Design 27 §8.3: the removed member leaves the project group chat
    // too — participant removal is what revokes their read access to the
    // group's execution sessions (the chat history itself is kept).
    sync_group_chat(&state.gateway, &project);
    // And loses the document ACL: the doc side replaces the roster instead of
    // merging, so a removed member must not keep write access to deliverables.
    crate::project_docs::sync_for(&state.gateway, &project);
    Ok(Json(project))
}

// ────────────────────────────────────────────────────────────────────────────
// POST /projects/:pid/transfer-owner
// ────────────────────────────────────────────────────────────────────────────

/// `POST /api/pm/projects/:pid/transfer-owner` 请求体。
#[derive(Debug, Clone, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TransferOwner {
    /// 新群主的 user_id（必须是当前成员里的人类账号）。
    pub new_owner: String,
}

/// 转让群主。原群主降级为普通成员（store 层），新群主必须是现有
/// 人类成员。只有**当前群主**或 **admin** 能发起：调用者身份取自网
/// 关注入的可信 `X-Actor`，是否 admin 取自可信 `x-actor-admin`（网
/// 关从 token 推导并覆盖客户端伪造值）。成功后走 `sync_group` 收敛
/// 群聊参与者（与加/减成员同一条路径）。
#[tracing::instrument(skip(state, input))]
pub async fn transfer_owner(
    State(state): State<ApiState>,
    Path(pid): Path<String>,
    headers: axum::http::HeaderMap,
    Json(input): Json<TransferOwner>,
) -> Result<Json<Project>, crate::error::PmError> {
    let pid = pid.parse::<ProjectId>()?;
    // 鉴权需要先拿到当前 owner。
    let current = state
        .store
        .get_project(&pid)
        .await?
        .ok_or_else(|| crate::error::PmError::ProjectNotFound(pid.to_string()))?;
    require_governance(&headers, &current, "transfer group ownership")?;

    let project = state.store.transfer_owner(&pid, &input.new_owner).await?;
    // Design 27 §8.3: owner moved + old owner demoted to member → converge
    // the group chat participant set and fire the doorbell (same as add/remove).
    // The new owner rides the same call, so the group's `chat.md` governance
    // moves with the project instead of staying on the demoted former owner.
    sync_group_chat(&state.gateway, &project);
    // The doc ACL reads the same owner ∪ members set, so it follows on the
    // same push (a demoted owner stays a member, the new owner gains edit).
    crate::project_docs::sync_for(&state.gateway, &project);
    Ok(Json(project))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ProjectMember, ProjectStatus};

    fn project(created_by: &str, members: &[&str]) -> Project {
        Project {
            id: "p-test0000".parse().unwrap(),
            title: "T".into(),
            description: String::new(),
            status: ProjectStatus::Active,
            created_by: created_by.into(),
            owner_id: None,
            created_at: chrono::Utc::now(),
            updated_at: chrono::Utc::now(),
            metadata: Default::default(),
            members: members
                .iter()
                .map(|id| ProjectMember {
                    instance_id: (*id).into(),
                    kind: crate::types::MemberKind::Agent,
                    added_at: chrono::Utc::now(),
                })
                .collect(),
        }
    }

    #[test]
    fn group_participants_always_include_the_owner() {
        // Regression: `sync_group` converges the participant set to
        // exactly what PM sends — a members-only list evicted the human
        // owner on the first member add.
        let p = project("u-owner", &["ag1", "ag2"]);
        let got = group_participants(&p);
        assert!(got.contains(&"u-owner".to_string()), "{got:?}");
        assert!(got.contains(&"ag1".to_string()) && got.contains(&"ag2".to_string()));
        // Creator seeded as a member (MCP face) must not appear twice.
        let p = project("u-owner", &["u-owner", "ag1"]);
        let got = group_participants(&p);
        assert_eq!(got.iter().filter(|x| *x == "u-owner").count(), 1);
        // No members yet: the owner alone is the set.
        assert_eq!(
            group_participants(&project("u-owner", &[])),
            vec!["u-owner".to_string()]
        );
    }

    // ── The governance gate (HTTP surface) ──────────────────────────────

    use crate::api::routes::pm_router;
    use crate::{NoopAgentDirectory, PmConfig};
    use axum::body::Body;
    use axum::http::{Method, Request, StatusCode, header};
    use std::sync::Arc;
    use tower::ServiceExt;

    async fn test_router() -> (axum::Router, tempfile::TempDir) {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = PmConfig {
            data_dir: tmp.path().to_path_buf(),
            ..Default::default()
        };
        let store = Arc::new(crate::SqlitePmStore::open(cfg.clone()).unwrap());
        (
            pm_router(store, cfg, Arc::new(NoopAgentDirectory), None),
            tmp,
        )
    }

    /// One call as `actor` (optionally an admin, per the trusted
    /// `x-actor-admin` the Gateway injects) → the status code.
    async fn call(
        router: &axum::Router,
        method: Method,
        uri: &str,
        actor: &str,
        admin: bool,
        body: &str,
    ) -> StatusCode {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("x-actor", actor);
        if admin {
            builder = builder.header("x-actor-admin", "true");
        }
        let resp = router
            .clone()
            .oneshot(
                builder
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(body.to_string()))
                    .unwrap(),
            )
            .await
            .unwrap();
        resp.status()
    }

    async fn create_project(router: &axum::Router, actor: &str, title: &str) -> String {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri("/projects")
                    .header("x-actor", actor)
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(format!(r#"{{"title":"{title}"}}"#)))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        v["id"].as_str().unwrap().to_string()
    }

    /// The project mutation gate. PM checked the caller only on ownership
    /// transfer, so any authenticated account could rename, delete or
    /// re-roster a project it had merely been invited to — the owner had no
    /// more say than a stranger. Now: owner or admin, on all four surfaces.
    #[tokio::test]
    async fn project_mutations_need_the_owner_or_an_admin() {
        let (router, _tmp) = test_router().await;
        let pid = create_project(&router, "u-owner", "T").await;
        assert_eq!(
            call(
                &router,
                Method::POST,
                &format!("/projects/{pid}/members"),
                "u-owner",
                false,
                r#"{"instance_id":"u-member","kind":"user"}"#,
            )
            .await,
            StatusCode::OK,
            "the owner may invite"
        );

        let mutations = [
            (
                "PATCH",
                format!("/projects/{pid}"),
                r#"{"title":"Hijacked"}"#,
            ),
            (
                "POST",
                format!("/projects/{pid}/members"),
                r#"{"instance_id":"u-second","kind":"user"}"#,
            ),
            ("DELETE", format!("/projects/{pid}/members/u-member"), ""),
            ("DELETE", format!("/projects/{pid}"), ""),
        ];
        for (label, uri, body) in mutations {
            let method: Method = label.parse().unwrap();
            assert_eq!(
                call(&router, method.clone(), &uri, "u-member", false, body).await,
                StatusCode::FORBIDDEN,
                "a plain member may not {label} {uri}"
            );
        }

        assert_eq!(
            call(
                &router,
                Method::PATCH,
                &format!("/projects/{pid}"),
                "u-admin",
                true,
                r#"{"title":"Renamed by admin"}"#
            )
            .await,
            StatusCode::OK,
            "an admin may (the flag is Gateway-injected, never client-claimed)"
        );
        assert_eq!(
            call(
                &router,
                Method::PATCH,
                &format!("/projects/{pid}"),
                "u-owner",
                false,
                r#"{"title":"Renamed by owner"}"#
            )
            .await,
            StatusCode::OK,
            "the owner may"
        );
    }

    /// `local` mode has no account store: every call carries the constant
    /// actor `"human"` (ADR-076 §决策 12), including on a project an agent
    /// created through `pm_create_project` — whose owner is an instance id no
    /// human header can match. Without this exemption a single-user install
    /// loses every project mutation as soon as an agent files one.
    #[tokio::test]
    async fn the_local_actor_governs_an_agent_created_project() {
        let (router, _tmp) = test_router().await;
        let pid = create_project(&router, "com.acowork.agent-instance", "Filed by an agent").await;
        assert_eq!(
            call(
                &router,
                Method::PATCH,
                &format!("/projects/{pid}"),
                "human",
                false,
                r#"{"title":"Renamed by the local human"}"#
            )
            .await,
            StatusCode::OK
        );
        assert_eq!(
            call(
                &router,
                Method::DELETE,
                &format!("/projects/{pid}"),
                "human",
                false,
                ""
            )
            .await,
            StatusCode::NO_CONTENT
        );
    }

    /// A rename has to reach the group chat's title — the chat domain refuses
    /// a user-side rename of a `project_group`, so PM's push is the only path.
    /// The handler converges on title change only, so a description edit does
    /// not fire a group refresh.
    #[tokio::test]
    async fn a_rename_reaches_the_group_title_only_when_the_title_changed() {
        let (router, _tmp) = test_router().await;
        let pid = create_project(&router, "u-owner", "Before").await;
        assert_eq!(
            call(
                &router,
                Method::PATCH,
                &format!("/projects/{pid}"),
                "u-owner",
                false,
                r#"{"description":"just a note"}"#
            )
            .await,
            StatusCode::OK
        );
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::GET)
                    .uri(format!("/projects/{pid}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(
            v["title"], "Before",
            "a description edit must not touch the title"
        );
        assert_eq!(v["description"], "just a note");
    }

    /// `GET /projects/counts` is a **static** segment living beside
    /// `/projects/{pid}`. `matchit` prefers a literal over a parameter, so the
    /// tally route must win, and the detail route must keep resolving for a
    /// real id. A collision here would surface as `400 invalid id: counts`
    /// from the detail handler, which is why this is asserted at the router
    /// level rather than only against the store.
    #[tokio::test]
    async fn project_counts_route_does_not_shadow_project_detail() {
        let (router, _tmp) = test_router().await;
        let pid = create_project(&router, "human", "P").await;
        for title in ["a", "b"] {
            assert_eq!(
                call(
                    &router,
                    Method::POST,
                    &format!("/projects/{pid}/tasks"),
                    "human",
                    false,
                    &format!(r#"{{"title":"{title}"}}"#),
                )
                .await,
                StatusCode::OK
            );
        }

        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/projects/counts")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            StatusCode::OK,
            "the literal route must not be read as {{pid}}"
        );
        let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(v[0]["project_id"], pid);
        assert_eq!(v[0]["total"], 2);
        assert_eq!(v[0]["submitted"], 0);

        // The parameterised route still resolves for an actual project id.
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/projects/{pid}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
    }

    /// The project list is the Desktop's discovery surface: a non-member used
    /// to receive every project on the machine and then stared at "Bot
    /// instance not found" rows, because the members are other people's
    /// agents. Visibility is membership now — admins and the local actor keep
    /// seeing everything.
    #[tokio::test]
    async fn project_list_only_shows_projects_the_caller_belongs_to() {
        let (router, _tmp) = test_router().await;
        let mine = create_project(&router, "u-owner", "Mine").await;

        // The ids a `GET /projects` as `actor` answers, in order.
        async fn visible(router: &axum::Router, actor: &str, admin: bool) -> Vec<String> {
            let mut builder = Request::builder().uri("/projects").header("x-actor", actor);
            if admin {
                builder = builder.header("x-actor-admin", "true");
            }
            let resp = router
                .clone()
                .oneshot(builder.body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(resp.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(resp.into_body(), 64 * 1024)
                .await
                .unwrap();
            let page: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            page["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|p| p["id"].as_str().unwrap().to_string())
                .collect()
        }

        assert_eq!(visible(&router, "u-owner", false).await, vec![mine.clone()]);
        assert!(visible(&router, "u-stranger", false).await.is_empty());
        assert_eq!(visible(&router, "u-admin", true).await, vec![mine.clone()]);

        // An invited member sees it; a plain human account that is not on the
        // roster does not.
        assert_eq!(
            call(
                &router,
                Method::POST,
                &format!("/projects/{mine}/members"),
                "u-owner",
                false,
                r#"{"instance_id":"u-friend","kind":"user"}"#,
            )
            .await,
            StatusCode::OK
        );
        assert_eq!(visible(&router, "u-friend", false).await, vec![mine.clone()]);
        assert!(visible(&router, "u-stranger", false).await.is_empty());
    }

    // ── §4.4 on the status change (archive ⇄ delete stamp) ──────────────

    /// A recording stand-in for the Gateway: every POST the PM makes is
    /// captured as `(path, body)` so a test can assert which pushes a status
    /// change produced.
    type Seen = Arc<std::sync::Mutex<Vec<(String, serde_json::Value)>>>;

    async fn record_push(
        axum::extract::State(sink): axum::extract::State<Seen>,
        uri: axum::http::Uri,
        body: String,
    ) -> axum::Json<serde_json::Value> {
        let parsed = serde_json::from_str(&body).unwrap_or(serde_json::Value::Null);
        sink.lock().unwrap().push((uri.path().to_string(), parsed));
        axum::Json(serde_json::json!({}))
    }

    async fn mock_gateway() -> (String, Seen) {
        let seen: Seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let app = axum::Router::new()
            .fallback(record_push)
            .with_state(seen.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://127.0.0.1:{}", addr.port()), seen)
    }

    /// The pushes are `tokio::spawn`ed, so wait for the expected path to show
    /// up instead of sleeping a fixed amount.
    async fn wait_for_path(
        seen: &Seen,
        path: &str,
    ) -> Vec<serde_json::Value> {
        for _ in 0..100 {
            let bodies: Vec<serde_json::Value> = seen
                .lock()
                .unwrap()
                .iter()
                .filter(|(p, _)| p == path)
                .map(|(_, b)| b.clone())
                .collect();
            if !bodies.is_empty() {
                return bodies;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        panic!("no push to {path}");
    }

    /// Design 27 §4.4 travels on the status change, not only on DELETE: an
    /// archived project's channel is the members' to delete, and PM's stamp is
    /// what puts that button in front of them — waiting for DELETE meant an
    /// archived project's channel was undeletable for good (PM kept the row, so
    /// nothing ever pushed, while `delete_session` refuses a live container).
    /// Un-archiving goes the other way, and an archived container is never
    /// re-provisioned: a roster push would resurrect a channel its members
    /// deleted and clear the stamp the chat domain stores.
    #[tokio::test]
    async fn archiving_pushes_the_delete_stamp_and_an_archived_project_stops_syncing() {
        let (gw, seen) = mock_gateway().await;
        let tmp = tempfile::tempdir().unwrap();
        let cfg = PmConfig {
            data_dir: tmp.path().to_path_buf(),
            ..Default::default()
        };
        let store = Arc::new(crate::SqlitePmStore::open(cfg.clone()).unwrap());
        let router = pm_router(
            store,
            cfg,
            Arc::new(NoopAgentDirectory),
            Some((gw, None)),
        );
        let pid = create_project(&router, "u-owner", "proj").await;
        // Creating a live project provisions its channel (`ensure`, the
        // create-time push) — that is the live signal this test starts from.
        wait_for_path(&seen, "/api/intents/project-group").await;
        seen.lock().unwrap().clear();

        // Archive → exactly the delete stamp, and no roster push.
        assert_eq!(
            call(
                &router,
                Method::PATCH,
                &format!("/projects/{pid}"),
                "u-owner",
                false,
                r#"{"status":"archived"}"#,
            )
            .await,
            StatusCode::OK
        );
        let stamped =
            wait_for_path(&seen, "/api/intents/project-group/deleted").await;
        assert_eq!(stamped[0]["project_id"], serde_json::json!(pid));
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .all(|(p, _)| !p.ends_with("/sync")),
            "archiving must not re-provision the channel"
        );

        // A member churn on the archived project stays silent too: the push
        // means "alive", and this container is not.
        seen.lock().unwrap().clear();
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .method(Method::POST)
                    .uri(format!("/projects/{pid}/members"))
                    .header("x-actor", "u-owner")
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(Body::from(r#"{"instance_id":"u-other","kind":"user"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
        // The document ACL still follows the roster (the project's documents
        // outlive its channel); the *chat* push is what must not happen, since
        // the chat domain reads any of them as "this container is alive".
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .all(|(p, _)| !p.starts_with("/api/intents/project-group")),
            "an archived container must not push a chat group: {:?}",
            *seen.lock().unwrap()
        );

        // Un-archive → the roster is re-pushed (the chat domain reads that as
        // "alive" and clears the stamp), and no second stamp goes out.
        seen.lock().unwrap().clear();
        assert_eq!(
            call(
                &router,
                Method::PATCH,
                &format!("/projects/{pid}"),
                "u-owner",
                false,
                r#"{"status":"active"}"#,
            )
            .await,
            StatusCode::OK
        );
        wait_for_path(&seen, "/api/intents/project-group/sync").await;
        assert!(
            seen.lock()
                .unwrap()
                .iter()
                .all(|(p, _)| !p.ends_with("/deleted")),
            "un-archiving must not stamp"
        );
    }
}
