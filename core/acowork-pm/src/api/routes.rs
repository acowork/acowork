//! PM API 路由集中注册（[`pm_router`]）。
//!
//! ## Path 前缀约定
//!
//! **PM router 内部路径不带 `/api` 前缀**——由 Gateway 端
//! `nest_service("/api/pm", ...)` 挂载时自动加上，公开路径统一为
//! **`/api/pm/*`**（设计文档 §21：`{gw}/api/pm/...`，命名空间隔离，
//! 不与 Gateway 现有 `/api/*` 路由冲突）：
//!
//! | PM router 内部 | 公开 URL |
//! |---------------|----------|
//! | `GET /projects` | `GET /api/pm/projects` |
//! | `GET /tasks/{tid}` | `GET /api/pm/tasks/{tid}` |
//! | `GET /attachments/{aid}` | `GET /api/pm/attachments/{aid}` |
//!
//! 这种分离让 PM 既可以：
//! - 通过 Gateway nest 暴露（生产）→ 公开 `/api/pm/*` 路径
//! - 独立 dev server（开发）→ 占位 router 只 serve `/health`（P0 阶段）
//!
//! ## State 类型
//!
//! `Router`（即 `Router<()>`）—— PM 在内部用 `.with_state(ApiState)` 把 state
//! 注入并消耗掉，对外呈现为无 state 需求、可 serve 的 router。Gateway 端用
//! `nest_service("/api/pm", ...)` 挂载（axum 0.8 `nest`/`merge` 都要求内外 router
//! state 类型一致，PM 的 `()` 与 Gateway 的 `AppState` 不同，故只能用
//! `nest_service` 接受任意 `Service`）。

use std::sync::Arc;

use axum::Router;
use axum::routing::{delete, get, patch, post};

use crate::config::PmConfig;
use crate::mcp::AgentDirectory;
use crate::store::contract::PmStore;

use super::{ApiState, attachments, icon, node_templates, projects, search, stats, tasks, workflows};

/// 构建 PM API 路由树（内部路径**不带** `/api` 前缀）。
///
/// 返回 `Router`（`Router<()>`）—— 内部已 `.with_state(ApiState)` 注入 state，
/// 由 Gateway 端 `nest_service("/api/pm", ...)` 挂载。
///
/// `config` 当前未在 handlers 中直接使用（store 构造时已持有 config 副本），
/// 但保留在 [`ApiState`] 中供未来 P1+ 扩展使用（如 handlers 读取
/// `config.max_attachment_size` 做上传校验）。
pub fn pm_router(
    store: Arc<dyn PmStore>,
    config: PmConfig,
    agent_dir: Arc<dyn AgentDirectory>,
    gateway: Option<(String, Option<String>)>,
) -> Router {
    let state = ApiState {
        store,
        config,
        agent_dir,
        gateway,
    };

    Router::new()
        // ── Projects ─────────────────────────────────────────────
        .route("/projects", get(projects::list).post(projects::create))
        // Static segment, declared before the `{pid}` route for readability;
        // `matchit` prefers a literal over a parameter either way.
        .route("/projects/counts", get(projects::counts))
        // 工作台统计：跨 projects / workflows 两种容器，故挂在根上而不是
        // 某一种容器下面。
        .route("/stats", get(stats::stats))
        // Workbench: per-container window totals for the Projects / Workflows
        // cards. A distinct path, not a flag on `/stats` — the response shape
        // differs (container cross-section vs time series).
        .route("/stats/containers", get(stats::container_stats))
        .route(
            "/projects/{pid}",
            get(projects::get)
                .patch(projects::update)
                .delete(projects::delete),
        )
        .route("/projects/{pid}/members", post(projects::add_member))
        .route(
            "/projects/{pid}/members/{instance_id}",
            delete(projects::remove_member),
        )
        .route(
            "/projects/{pid}/transfer-owner",
            post(projects::transfer_owner),
        )
        // ── Project icons (custom upload) ──────────────────────────
        .route("/projects/{pid}/icon", post(icon::upload))
        .route("/projects/{pid}/icon-assets", get(icon::list_assets))
        .route("/projects/{pid}/icon-file", get(icon::serve))
        // ── Workflows (peer of Projects — design 36 M1) ───────────
        .route("/workflows", get(workflows::list).post(workflows::create))
        .route("/workflows/counts", get(workflows::counts))
        .route(
            "/workflows/{wid}",
            get(workflows::get)
                .patch(workflows::update)
                .delete(workflows::delete),
        )
        .route("/workflows/{wid}/members", post(workflows::add_member))
        .route(
            "/workflows/{wid}/members/{instance_id}",
            delete(workflows::remove_member),
        )
        .route(
            "/workflows/{wid}/transfer-owner",
            post(workflows::transfer_owner),
        )
        .route("/workflows/{wid}/icon", post(icon::upload_workflow))
        .route(
            "/workflows/{wid}/icon-assets",
            get(icon::list_workflow_assets),
        )
        .route("/workflows/{wid}/icon-file", get(icon::serve_workflow))
        .route(
            "/workflows/{wid}/definition",
            get(workflows::get_definition).put(workflows::put_definition),
        )
        .route("/workflows/{wid}/run", post(workflows::run_now))
        .route("/workflows/{wid}/runs", get(workflows::list_runs))
        .route(
            "/workflows/{wid}/runs/{rid}",
            get(workflows::get_run),
        )
        .route(
            "/workflows/{wid}/runs/{rid}/cancel",
            post(workflows::cancel_run),
        )
        // ── Shared node templates ────────────────────────────────
        .route(
            "/node-templates",
            get(node_templates::list).post(node_templates::create),
        )
        .route(
            "/node-templates/{id}",
            get(node_templates::get)
                .patch(node_templates::update)
                .delete(node_templates::delete),
        )
        // ── Tasks ────────────────────────────────────────────────
        .route(
            "/projects/{pid}/tasks",
            get(tasks::list).post(tasks::create),
        )
        // 跨项目列表（`?assignee=` 为主用法）。静态段，与 `/tasks/{tid}` 不冲突。
        .route("/tasks", get(tasks::list_all))
        .route(
            "/tasks/{tid}",
            get(tasks::get).patch(tasks::update).delete(tasks::delete),
        )
        .route("/tasks/{tid}/parent", patch(tasks::reparent))
        .route("/tasks/{tid}/claim", post(tasks::claim))
        .route("/tasks/{tid}/dispatch/retry", post(tasks::retry_dispatch))
        .route("/tasks/{tid}/submit", post(tasks::submit))
        .route("/tasks/{tid}/review", post(tasks::review))
        .route(
            "/tasks/{tid}/activity",
            get(tasks::list_activity).post(tasks::add_activity),
        )
        .route("/tasks/{tid}/children", get(tasks::list_children))
        // ── Attachments ──────────────────────────────────────────
        .route(
            "/tasks/{tid}/attachments",
            get(attachments::list).post(attachments::upload),
        )
        .route(
            "/attachments/{aid}",
            get(attachments::download).delete(attachments::delete),
        )
        // ── Search (ADR-081 P0-2) ────────────────────────────────
        .route("/search", get(search::search))
        .with_state(state)
}
