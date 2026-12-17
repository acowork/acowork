//! PM 服务 HTTP server 启动入口。
//!
//! ADR-064：PM 作为**独立进程**运行，由 Gateway supervisor 管理生命周期
//! （spawn / monitor / restart）。本模块提供 [`PmService::serve`] 在独立端口
//! serve 全量路由（REST + MCP + `/health`）。
//!
//! 公开路径约定：PM router 内部路径**不带** `/api` 前缀（`/projects`、
//! `/tasks/...`、`/mcp`）；Gateway 反向代理 `/api/pm/*` → `127.0.0.1:{pm_port}/*`
//! 时自动剥离 `/api/pm` 前缀，公开路径统一为 `/api/pm/*`（设计文档 §21）。
//!
//! 设计参考：[`docs/design/zh/21-pm-project-management.md`](../../docs/design/zh/21-pm-project-management.md) §7

use std::net::SocketAddr;
use std::sync::Arc;

use crate::config::PmConfig;
use crate::error::Result;
use crate::mcp::{AgentDirectory, NoopAgentDirectory};
use crate::store::contract::PmStore;
use crate::store::sqlite::SqlitePmStore;

/// PM 服务运行实例。
///
/// 独立进程入口（`main.rs`）持有此句柄，用于：
/// - 启动时调用 [`PmService::serve`] 拉起 HTTP server（全量路由）
/// - 关闭时调用 [`PmService::shutdown`] 优雅停机（flush 写、关闭 store）
pub struct PmService {
    pub config: PmConfig,
    /// SQLite is the only backend; `build_store()` simply opens `pm.sqlite`.
    pub store: Arc<dyn PmStore>,
    /// Agent 目录契约（设计 §9.1）：`pm_create_task` 校验 assignee 存在。
    /// 默认 `Noop`（不校验）；Phase 3（ADR-064）将注入 HTTP 实现（查 Gateway
    /// `/api/agents`）。
    pub agent_dir: Arc<dyn AgentDirectory>,
    /// Design 27 Phase 2: Gateway base URL + internal-service token for
    /// project group chat provisioning (`None` = standalone/test mode,
    /// provisioning skipped).
    pub gateway: Option<(String, Option<String>)>,
}

/// SQLite is the only commit point. A fresh data directory gets an empty v1
/// database; a version-skewed database is refused by `schema::open()` before
/// any write. There is no import step, no archive and no second data source.
async fn build_store(config: &PmConfig) -> Result<Arc<dyn PmStore>> {
    Ok(Arc::new(SqlitePmStore::open(config.clone())?) as Arc<dyn PmStore>)
}

impl PmService {
    /// 构造服务实例（**不**启动 server，仅打开 SQLite 并回填 `start_at`）。
    ///
    /// 使用宽松 Agent 目录（不做 assignee 存在性校验）。生产环境建议用
    /// [`PmService::with_agent_directory`] 注入真实目录。
    pub async fn new(config: PmConfig) -> Result<Self> {
        Self::build(config, Arc::new(NoopAgentDirectory), None).await
    }

    /// 构造服务实例，并注入 Agent 目录（Gateway 基于其 `installed_agents` 提供）。
    pub async fn with_agent_directory(
        config: PmConfig,
        agent_dir: Arc<dyn AgentDirectory>,
    ) -> Result<Self> {
        Self::build(config, agent_dir, None).await
    }

    /// 构造服务实例，注入 Agent 目录 + Gateway 内部凭证（design 27 Phase 2:
    /// 项目群聊经 `POST /api/intents/project-group` 幂等创建）。
    pub async fn with_gateway(
        config: PmConfig,
        agent_dir: Arc<dyn AgentDirectory>,
        gateway: Option<(String, Option<String>)>,
    ) -> Result<Self> {
        Self::build(config, agent_dir, gateway).await
    }

    async fn build(
        config: PmConfig,
        agent_dir: Arc<dyn AgentDirectory>,
        gateway: Option<(String, Option<String>)>,
    ) -> Result<Self> {
        config.validate()?;

        let store = build_store(&config).await?;

        // 一次性回填 `start_at`：改动前建的任务该字段全是 null，而新规则
        // 「没有开始时间 = 不派发」会把它们整体冻住。回填成 `now`（旧缺省值
        // 的同一个含义），存量待办照常流动。幂等，第二次跑无事可做。
        match store.migrate_null_start_at().await {
            Ok(n) if n > 0 => {
                tracing::info!(count = n, "PM backfilled start_at on legacy tasks")
            }
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "PM start_at backfill failed"),
        }

        // 一次性把存量依赖改写为 `blocks`：`relates` / `duplicates` 从来不参与
        // 派发扫描与 claim 闸门，带着它们的任务"声明了依赖"却照跑。写入侧已经
        // 只接受 `blocks`，这一步是存量数据的对齐。幂等，第二次跑无事可做。
        match store.migrate_dependency_kinds().await {
            Ok(n) if n > 0 => {
                tracing::info!(count = n, "PM rewrote legacy dependency kinds to `blocks`")
            }
            Ok(_) => {}
            Err(e) => tracing::warn!(error = %e, "PM dependency-kind migration failed"),
        }

        Ok(Self {
            config,
            store,
            agent_dir,
            gateway,
        })
    }

    /// 构建 axum router（REST + MCP 合并，不含 `/health`）。
    ///
    /// 返回的 router 已包含全部 PM API 路由，**不**启动 listen socket。
    ///
    /// REST `pm_router`（`/projects`、`/tasks/...`）与 MCP JSON-RPC `mcp_router`
    /// （`/mcp`）在此合并。两者均为 `Router<()>`（内部已 `.with_state(...)`
    /// 注入 state）。
    pub fn router(&self) -> axum::Router {
        crate::api::routes::pm_router(
            self.store.clone(),
            self.config.clone(),
            self.agent_dir.clone(),
            self.gateway.clone(),
        )
        .merge(crate::mcp::mcp_router(
            self.store.clone(),
            self.agent_dir.clone(),
            self.gateway.clone(),
        ))
        // Design 36 §6: the workflow tool chain is its own MCP face, so an
        // agent can be given "build and run workflows" without also being
        // given the project/task participation surface (and vice versa).
        .merge(crate::workflow_mcp::router(
            self.store.clone(),
            self.agent_dir.clone(),
            self.gateway.clone(),
        ))
        // ADR-116: the app's own front end, reached through
        // `/api/apps/pm/ui/*`. PM owns this bundle, not the Desktop.
        .merge(crate::ui::ui_router())
    }

    /// 在给定地址上 serve 全量路由（REST + MCP + `/health`）。
    ///
    /// ADR-064：PM 独立进程入口。端口冲突时自动递增（默认 18082 起，最多
    /// +20），返回**实际**绑定的地址（供 `--port-file` 上报给 Gateway supervisor）。
    ///
    /// server 在后台 task 中运行；调用方负责在退出前调用 [`PmService::shutdown`]
    /// flush 待写。
    pub async fn serve(self: Arc<Self>, bind: SocketAddr) -> Result<SocketAddr> {
        let host = bind.ip();
        let mut port = bind.port();
        let max_port = port.saturating_add(acowork_core::addr::PORT_SCAN_WINDOW);

        loop {
            match tokio::net::TcpListener::bind(SocketAddr::new(host, port)).await {
                Ok(listener) => {
                    let addr = listener.local_addr()?;
                    let store = self.store.clone();
                    let diagnostics: Arc<dyn Fn() -> serde_json::Value + Send + Sync> =
                        Arc::new(move || store.storage_diagnostics());
                    let router = self.router().merge(crate::health::health_route(
                        self.config.data_dir.clone(),
                        diagnostics,
                    ));
                    tracing::info!(addr = %addr, "PM server listening (full router)");
                    tokio::spawn(async move {
                        if let Err(e) = axum::serve(listener, router).await {
                            tracing::error!(error = %e, "PM server exited with error");
                        }
                    });
                    return Ok(addr);
                }
                Err(_) if port < max_port => {
                    tracing::warn!(port, "PM port occupied — trying next");
                    port += 1;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }

    /// @deprecated 使用 [`PmService::serve`] 替代（ADR-064 独立进程）。
    pub async fn start_dev(self: Arc<Self>, bind: SocketAddr) -> Result<SocketAddr> {
        self.serve(bind).await
    }

    /// Startup backfill of container derived artefacts: each project's /
    /// workflow's unique group chat and its document directory
    /// (`Projects/<id>` / `Workflows/<id>`).
    ///
    /// Pushes are idempotent on the container id, so this is safe to run on
    /// every start — and it is what gives containers created before either
    /// feature their chat and doc directory without a migration. Retries
    /// with backoff because at PM start the Gateway / user service / doc
    /// service may still be warming up (the endpoints answer 503) — on a cold
    /// start the user service can take well over 30s to become ready, so the
    /// window is generous. Best-effort like the create-time provisioning: a
    /// container without its chat or its document directory still works.
    pub fn spawn_project_backfill(self: &Arc<Self>) {
        let Some((gw_url, token)) = self.gateway.clone() else {
            return; // standalone/test mode — no Gateway to provision through
        };
        let store = self.store.clone();
        tokio::spawn(async move {
            let client = crate::gateway_client::GatewayClient::new(gw_url.clone(), token.clone());
            // Retries at ~0/10/20/40/70/110s — cumulative ~2min warm-up window.
            let backoffs = [0u64, 10, 20, 30, 40];
            for (attempt, &delay) in backoffs.iter().enumerate() {
                if delay > 0 {
                    tokio::time::sleep(std::time::Duration::from_secs(delay)).await;
                }
                let projects = match store.list_projects().await {
                    Ok(p) => p,
                    Err(e) => {
                        tracing::warn!(error = %e, attempt, "container backfill: project list failed");
                        continue;
                    }
                };
                let workflows = match store.list_workflows().await {
                    Ok(w) => w,
                    Err(e) => {
                        tracing::warn!(error = %e, attempt, "container backfill: workflow list failed");
                        continue;
                    }
                };
                let mut failed = 0usize;
                // Archived containers are not provisioned here: their channel
                // belongs to its members now (design 27 §4.4), so re-pushing
                // one would resurrect a channel they deleted and clear the
                // delete stamp. They travel in the reconcile call below
                // instead — outside the live set, i.e. stamped.
                let live: Vec<String> = projects
                    .iter()
                    .filter(|p| p.status != crate::types::ProjectStatus::Archived)
                    .map(|p| p.id.as_str().to_string())
                    .chain(
                        workflows
                            .iter()
                            .filter(|w| w.status != crate::types::WorkflowStatus::Archived)
                            .map(|w| w.id.as_str().to_string()),
                    )
                    .collect();
                for p in &projects {
                    if p.status == crate::types::ProjectStatus::Archived {
                        continue;
                    }
                    let participants = crate::api::projects::group_participants(p);
                    // The owner travels too: `ensure_group` converges it onto
                    // an existing row, so a project group created before the
                    // chat domain carried an owner (or one whose ownership
                    // moved while the Gateway was down) heals here — that id
                    // is what governs the group's `chat.md` (ADR-098).
                    let owner = p.owner().to_string();
                    if client
                        .ensure_group(p.id.as_str(), &p.title, &participants, &owner)
                        .await
                        .is_none()
                    {
                        failed += 1;
                    }
                }
                for w in &workflows {
                    if w.status == crate::types::WorkflowStatus::Archived {
                        continue;
                    }
                    let participants = crate::api::workflows::group_participants(w);
                    let owner = w.owner().to_string();
                    if client
                        .ensure_group(w.id.as_str(), &w.title, &participants, &owner)
                        .await
                        .is_none()
                    {
                        failed += 1;
                    }
                }
                // One batched push for every project's document directory —
                // same roster, same convergence rule, so the doc ACL can never
                // disagree with the group chat's participant set.
                let project_specs: Vec<crate::project_docs::ProjectDocsSpec> = projects
                    .iter()
                    .map(crate::project_docs::ProjectDocsSpec::for_project)
                    .collect();
                if !crate::project_docs::push(
                    &Some((gw_url.clone(), token.clone())),
                    &project_specs,
                )
                .await
                {
                    failed += 1;
                }
                let workflow_specs: Vec<crate::workflow_docs::WorkflowDocsSpec> = workflows
                    .iter()
                    .map(crate::workflow_docs::WorkflowDocsSpec::for_workflow)
                    .collect();
                if !crate::workflow_docs::push(
                    &Some((gw_url.clone(), token.clone())),
                    &workflow_specs,
                )
                .await
                {
                    failed += 1;
                }
                // §4.4: every project channel whose container PM no longer has
                // (archived, or deleted by a `mark_group_deleted` push that
                // never landed) gets its delete stamp here. This is the repair
                // path, not the happy one: the push at delete time is the one
                // that usually sets it.
                // An empty set means PM has no live container at all (a fresh
                // install), not that every channel is an orphan — the chat
                // domain refuses an empty set for the same reason.
                if !live.is_empty() && !client.reconcile_groups(&live).await {
                    failed += 1;
                }
                if failed == 0 {
                    tracing::info!(
                        "container backfill complete (all projects/workflows have their group chat + doc directory)"
                    );
                    return;
                }
                tracing::warn!(
                    failed,
                    attempt,
                    "container backfill: some containers could not be provisioned"
                );
            }
        });
    }

    /// Start-time-driven task dispatch scanner (see [`crate::dispatch`]).
    /// No-op without a Gateway (standalone/test mode), same degradation
    /// rule as provisioning. The scanner stops between ticks once
    /// `shutdown` is requested.
    pub fn spawn_dispatch_scanner(
        self: &Arc<Self>,
        interval: std::time::Duration,
        per_tick: usize,
        shutdown: Arc<acowork_core::shutdown::Shutdown>,
    ) {
        let Some(gateway) = self.gateway.clone() else {
            return;
        };
        crate::dispatch::spawn_scanner(self.store.clone(), gateway, interval, per_tick, shutdown);
    }

    /// 优雅停机（flush 待写、关闭 store）。
    pub async fn shutdown(&self) -> Result<()> {
        self.store.shutdown().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{CreateProject, TaskId};

    fn test_config(data_dir: &std::path::Path) -> PmConfig {
        PmConfig {
            data_dir: data_dir.to_path_buf(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn fresh_install_builds_an_empty_sqlite_authority() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = test_config(tmp.path());
        let store = build_store(&cfg).await.unwrap();
        assert!(store.list_projects().await.unwrap().is_empty());
        assert_eq!(store.task_depth(&TaskId("t-nonexistent".into())), 0);
        assert!(cfg.sqlite_path().exists(), "opening must create pm.sqlite");
        assert!(
            !cfg.data_dir.join("projects").exists(),
            "no JSON tree is created"
        );
    }

    #[tokio::test]
    async fn storage_diagnostics_reflect_real_database_state() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = test_config(tmp.path());
        let store = build_store(&cfg).await.unwrap();
        let before = store.storage_diagnostics();
        assert_eq!(
            before["schema_version"],
            crate::store::sqlite::schema::SCHEMA_VERSION
        );
        assert_eq!(before["integrity"], "ok");
        assert_eq!(before["rows"]["projects"], 0);
        assert_eq!(before["props_decode_failures"], 0);

        store
            .create_project(
                CreateProject {
                    title: "diagnostics".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
            )
            .await
            .unwrap();
        let after = store.storage_diagnostics();
        assert_eq!(after["rows"]["projects"], 1, "diagnostics must be live");
    }

    #[tokio::test]
    async fn writes_survive_reopening_the_same_database() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = test_config(tmp.path());
        let first = build_store(&cfg).await.unwrap();
        first
            .create_project(
                CreateProject {
                    title: "persisted".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
            )
            .await
            .unwrap();
        drop(first);

        let second = build_store(&cfg).await.unwrap();
        let projects = second.list_projects().await.unwrap();
        assert_eq!(projects.len(), 1);
        assert_eq!(projects[0].title, "persisted");
    }
}
