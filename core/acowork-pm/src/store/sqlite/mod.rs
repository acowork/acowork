//! SQLite backend for PM (ADR-117): the sole storage authority.
//!
//! `SqlitePmStore` owns a `rusqlite::Connection` behind a `std::sync::Mutex`:
//! PM has a single writer and every statement is sub-millisecond, so a short
//! synchronous critical section is simpler and cheaper than an async SQL
//! stack. The lock is never held across an `await`, so a `#[async_trait]`
//! method cannot stall the executor on I/O it does not actually perform.
//!
//! The schema stores each entity's verbatim JSON in `props` plus projected
//! columns for filtering. Business mutations therefore load → mutate → save a
//! `Task` / `Project`, reusing the shared rule helpers in `store::rules` so
//! validation and state-machine logic have one definition. Attachment binaries
//! and project icons stay on the filesystem (ADR-061 decision 5);
//! `tasks.task_dir` holds the base path those relative asset paths are
//! resolved against.

mod business;
pub mod schema;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

use crate::config::PmConfig;
use crate::error::{PmError, Result};
use crate::types::{
    ActivityKind, DependencyKind, MemberKind, NodeTemplate, NodeTemplateId, Project, ProjectId,
    ReviewStatus, Task, TaskActivity, TaskId, TaskStatus, Workflow, WorkflowId, WorkflowRun,
    WorkflowRunId,
};

use crate::store::contract::PmMaintenance;
use crate::store::rules::{dependency_satisfied, edge_gate_allowed, parse_task_id, priority_rank};

/// `meta` 里的一次性标记键：依赖种类改写完成后置为 `done`（见
/// `PmMaintenance::migrate_dependency_kinds`）。
const DEPENDENCY_KIND_MIGRATION_KEY: &str = "migrate_dependency_kinds";
/// ADR-125 revision marker for [`PmMaintenance::migrate_restore_creation_review`].
const RESTORE_CREATION_REVIEW_KEY: &str = "migrate_restore_creation_review";

/// Convert a `rusqlite` failure into the PM error envelope without adding a
/// new `PmError` variant (which would ripple through `http_status` and
/// `error_code` for no client-visible benefit).
pub(super) fn db_err(err: rusqlite::Error) -> PmError {
    PmError::Internal(format!("sqlite: {err}"))
}

/// Translate a violation of [`super::schema::SINGLE_RUNNING_RUN_INDEX`] into
/// the same `Conflict` the spawn path returns for "already running".
///
/// `workflow_runs` has exactly two unique constraints — the `id` primary key
/// (a fresh UUID, so a collision is not a business outcome) and the partial
/// index on `(workflow_id) WHERE status = 'running'`. A plain `UNIQUE` failure
/// naming `workflow_runs` is therefore the running-run invariant.
///
/// This is what makes the invariant hold: `spawn_workflow_run`'s `COUNT(*)`
/// pre-check runs in its own transaction, so two concurrent spawns can both
/// pass it — the index is the only place the decision is atomic.
fn single_running_run_conflict(workflow_id: &WorkflowId, err: rusqlite::Error) -> PmError {
    if let rusqlite::Error::SqliteFailure(e, Some(msg)) = &err
        && e.code == rusqlite::ErrorCode::ConstraintViolation
        && e.extended_code == 2067 // SQLITE_CONSTRAINT_UNIQUE
        && msg.contains("workflow_runs")
    {
        return PmError::Conflict(format!(
            "workflow {workflow_id} already has a running run"
        ));
    }
    db_err(err)
}

/// Canonical asset root for a project-owned task:
/// `assets/projects/{pid}/tasks/{tid}`.
///
/// Icons already live at `assets/projects/{pid}/icon/`. Grouping task binaries
/// under the same `{pid}` keeps one project's entire binary footprint in a
/// single subtree, so deleting a project can clean it in one `remove_dir_all`
/// and a project scan can find every asset without touching the DB.
///
/// This is safe because a task's `project_id` never changes: both
/// `create_task_as` and `reparent_task` reject cross-project parents, so no
/// physical directory ever has to move between project subtrees.
pub(super) fn task_asset_rel(project_id: &str, task_id: &str) -> String {
    format!("assets/projects/{project_id}/tasks/{task_id}")
}

/// Canonical asset root for a workflow-run task (design 36 §3.1):
/// `assets/workflows/{wid}/runs/{rid}/tasks/{tid}`.
pub(super) fn workflow_task_asset_rel(workflow_id: &str, run_id: &str, task_id: &str) -> String {
    format!("assets/workflows/{workflow_id}/runs/{run_id}/tasks/{task_id}")
}

/// Only DB-owned asset roots may be physically deleted. The strict shape check
/// keeps sibling `icon/` directories and any non-canonical path out of the
/// deletable set, so a malformed `task_dir` can never turn a delete into an
/// arbitrary `remove_dir_all`.
///
/// Accepted shapes:
/// - `assets/projects/p-*/tasks/t-*`
/// - `assets/workflows/w-*/runs/wr-*/tasks/t-*`
pub(super) fn is_db_owned_asset_dir(rel_dir: &str) -> bool {
    let parts: Vec<&str> = rel_dir.split('/').collect();
    match parts.as_slice() {
        ["assets", "projects", pid, "tasks", tid]
            if pid.starts_with("p-") && tid.starts_with("t-") =>
        {
            true
        }
        ["assets", "workflows", wid, "runs", rid, "tasks", tid]
            if wid.starts_with("w-") && rid.starts_with("wr-") && tid.starts_with("t-") =>
        {
            true
        }
        _ => false,
    }
}

pub struct SqlitePmStore {
    pub(super) config: PmConfig,
    conn: Arc<Mutex<Connection>>,
    /// Serializes the read-check-write of `claim_task` so the assignee
    /// compare-and-set stays atomic across concurrent callers (G1-b / A5).
    claim_lock: tokio::sync::Mutex<()>,
}

impl SqlitePmStore {
    /// Open (or create) `pm.sqlite` and verify it before serving anything.
    pub fn open(config: PmConfig) -> Result<Self> {
        let conn = schema::open(&config.sqlite_path())?;
        schema::verify(&conn)?;
        Ok(Self {
            config,
            conn: Arc::new(Mutex::new(conn)),
            claim_lock: tokio::sync::Mutex::new(()),
        })
    }

    pub fn config(&self) -> &PmConfig {
        &self.config
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.conn
            .lock()
            .map_err(|e| PmError::Internal(format!("sqlite connection lock poisoned: {e}")))
    }

    fn with_conn<T>(&self, f: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        let guard = self.lock()?;
        f(&guard)
    }

    /// Transactions need `&mut Connection`. Kept separate from `with_conn` so
    /// the common read path cannot accidentally take a write-capable handle.
    fn with_conn_mut<T>(&self, f: impl FnOnce(&mut Connection) -> Result<T>) -> Result<T> {
        let mut guard = self.lock()?;
        f(&mut guard)
    }

    // ── Entity primitives (used by `business`) ──────────────────────

    pub(super) fn load_task(&self, id: &TaskId) -> Result<Option<Task>> {
        self.with_conn(|c| load_task_from(c, id))
    }

    pub(super) fn load_project(&self, id: &ProjectId) -> Result<Option<Project>> {
        self.with_conn(|c| load_project_from(c, id))
    }

    pub(super) fn load_workflow(&self, id: &WorkflowId) -> Result<Option<Workflow>> {
        self.with_conn(|c| load_workflow_from(c, id))
    }

    pub(super) fn load_workflow_run(&self, id: &WorkflowRunId) -> Result<Option<WorkflowRun>> {
        self.with_conn(|c| load_workflow_run_from(c, id))
    }

    pub(super) fn load_node_template(&self, id: &NodeTemplateId) -> Result<Option<NodeTemplate>> {
        self.with_conn(|c| load_node_template_from(c, id))
    }

    /// Validate + scrub a definition before it is written onto a workflow.
    /// Clears dangling `template_id`s; rejects non-member assignees and cycles.
    pub(super) fn prepare_workflow_definition(
        &self,
        workflow: &Workflow,
        definition: crate::types::WorkflowDefinition,
    ) -> Result<crate::types::WorkflowDefinition> {
        self.with_conn(|conn| self.prepare_workflow_definition_conn(conn, workflow, definition))
    }

    /// [`Self::prepare_workflow_definition`] against an already-held
    /// connection.
    ///
    /// Exists so the incremental canvas edit can validate **inside** the same
    /// lock as its load → mutate → save: calling the public variant from there
    /// would take the connection lock a second time (a non-reentrant mutex —
    /// it deadlocks, it does not retry).
    pub(super) fn prepare_workflow_definition_conn(
        &self,
        conn: &Connection,
        workflow: &Workflow,
        mut definition: crate::types::WorkflowDefinition,
    ) -> Result<crate::types::WorkflowDefinition> {
        crate::store::rules::validate_workflow_definition(&definition)?;
        for node in &definition.nodes {
            if let Some(assignee) = node.assignee.as_deref()
                && !workflow.has_member(assignee)
            {
                return Err(PmError::BadRequest(format!(
                    "assignee `{assignee}` on node {} is not a member of workflow {}",
                    node.id, workflow.id
                )));
            }
        }
        for node in &mut definition.nodes {
            if let Some(tid) = &node.template_id
                && load_node_template_from(conn, tid)?.is_none()
            {
                node.template_id = None;
            }
        }
        Ok(definition)
    }

    /// Persist a task and keep every projected column in lockstep with `props`.
    /// A zero-row update means the caller worked on a task that is gone.
    pub(super) fn save_task(&self, task: &Task) -> Result<()> {
        self.with_conn(|conn| update_task_row(conn, task))
    }

    pub(super) fn save_project(&self, project: &Project) -> Result<()> {
        self.with_conn(|conn| {
            let affected = conn
                .execute(
                    "UPDATE projects SET status = ?2, updated_at = ?3, props = ?4 WHERE id = ?1",
                    params![
                        project.id.as_str(),
                        enum_text(&project.status)?,
                        project.updated_at.to_rfc3339(),
                        serde_json::to_string(project)?,
                    ],
                )
                .map_err(db_err)?;
            if affected == 0 {
                return Err(PmError::ProjectNotFound(project.id.to_string()));
            }
            Ok(())
        })
    }

    pub(super) fn save_workflow(&self, workflow: &Workflow) -> Result<()> {
        self.with_conn(|conn| update_workflow_row(conn, workflow))
    }

    /// Apply one incremental canvas edit under a **single** connection lock.
    ///
    /// load → mutate (pure rules) → validate (member/template IO) → save. The
    /// three steps must not be split across two `with_conn` calls: that is the
    /// read-modify-write race this method exists to remove (design 36 §6).
    pub(super) fn apply_definition_edit(
        &self,
        id: &WorkflowId,
        edit: crate::types::DefinitionEdit,
    ) -> Result<Workflow> {
        self.with_conn(|conn| {
            let mut workflow = load_workflow_from(conn, id)?
                .ok_or_else(|| PmError::WorkflowNotFound(id.to_string()))?;
            crate::store::rules::apply_definition_edit(&mut workflow.definition, edit)?;
            workflow.definition = self.prepare_workflow_definition_conn(
                conn,
                &workflow,
                workflow.definition.clone(),
            )?;
            workflow.updated_at = Utc::now();
            update_workflow_row(conn, &workflow)?;
            Ok(workflow)
        })
    }

    pub(super) fn save_workflow_run(&self, run: &WorkflowRun) -> Result<()> {
        self.with_conn(|conn| {
            let affected = conn
                .execute(
                    "UPDATE workflow_runs SET status = ?2, props = ?3 WHERE id = ?1",
                    params![
                        run.id.as_str(),
                        enum_text(&run.status)?,
                        serde_json::to_string(run)?,
                    ],
                )
                .map_err(db_err)?;
            if affected == 0 {
                return Err(PmError::WorkflowRunNotFound(run.id.to_string()));
            }
            Ok(())
        })
    }

    pub(super) fn save_node_template(&self, tpl: &NodeTemplate) -> Result<()> {
        self.with_conn(|conn| {
            let affected = conn
                .execute(
                    "UPDATE node_templates SET title = ?2, updated_at = ?3, props = ?4 WHERE id = ?1",
                    params![
                        tpl.id.as_str(),
                        tpl.title,
                        tpl.updated_at.to_rfc3339(),
                        serde_json::to_string(tpl)?,
                    ],
                )
                .map_err(db_err)?;
            if affected == 0 {
                return Err(PmError::NodeTemplateNotFound(tpl.id.to_string()));
            }
            Ok(())
        })
    }

    pub(super) fn insert_project(&self, project: &Project) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO projects (id, status, created_at, updated_at, props)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    project.id.as_str(),
                    enum_text(&project.status)?,
                    project.created_at.to_rfc3339(),
                    project.updated_at.to_rfc3339(),
                    serde_json::to_string(project)?,
                ],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    pub(super) fn insert_workflow(&self, workflow: &Workflow) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO workflows (id, status, created_at, updated_at, props)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    workflow.id.as_str(),
                    enum_text(&workflow.status)?,
                    workflow.created_at.to_rfc3339(),
                    workflow.updated_at.to_rfc3339(),
                    serde_json::to_string(workflow)?,
                ],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    pub(super) fn insert_workflow_run(&self, run: &WorkflowRun) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO workflow_runs (id, workflow_id, status, scheduled_for, created_at, props)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    run.id.as_str(),
                    run.workflow_id.as_str(),
                    enum_text(&run.status)?,
                    run.scheduled_for.to_rfc3339(),
                    run.created_at.to_rfc3339(),
                    serde_json::to_string(run)?,
                ],
            )
            .map_err(|e| single_running_run_conflict(&run.workflow_id, e))?;
            Ok(())
        })
    }

    pub(super) fn insert_node_template(&self, tpl: &NodeTemplate) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO node_templates (id, title, created_at, updated_at, props)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    tpl.id.as_str(),
                    tpl.title,
                    tpl.created_at.to_rfc3339(),
                    tpl.updated_at.to_rfc3339(),
                    serde_json::to_string(tpl)?,
                ],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    pub(super) fn delete_workflow_row(&self, id: &WorkflowId) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute("DELETE FROM workflows WHERE id = ?1", params![id.as_str()])
                .map_err(db_err)?;
            Ok(())
        })
    }

    pub(super) fn delete_node_template_row(&self, id: &NodeTemplateId) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute(
                "DELETE FROM node_templates WHERE id = ?1",
                params![id.as_str()],
            )
            .map_err(db_err)?;
            Ok(())
        })
    }

    pub(super) fn insert_task(
        &self,
        task: &Task,
        parent_id: Option<&TaskId>,
        depth: u8,
        task_dir: &str,
    ) -> Result<()> {
        self.with_conn(|conn| insert_task_row(conn, task, parent_id, depth, task_dir))
    }

    pub(super) fn all_tasks(&self, sql: &str, args: &[&dyn rusqlite::ToSql]) -> Result<Vec<Task>> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(sql).map_err(db_err)?;
            let rows = stmt
                .query_map(args, |row| row.get::<_, String>(0))
                .map_err(db_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(db_err)?;
            rows.iter()
                .map(|json| Ok(serde_json::from_str(json)?))
                .collect()
        })
    }

    /// All tasks, verbatim. Used by filters whose predicates live in Rust so
    /// the tree and DB backends answer them with exactly the same rules.
    pub(super) fn every_task(&self) -> Result<Vec<Task>> {
        self.all_tasks("SELECT props FROM tasks", &[])
    }

    /// Tasks paired with the `parent_id` column. `find_tasks` needs the
    /// parent as a derived read; doing it in one query avoids a lookup per row.
    pub(super) fn every_task_with_parent(&self) -> Result<Vec<(Task, Option<TaskId>)>> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT props, parent_id FROM tasks")
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?))
                })
                .map_err(db_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(db_err)?;
            rows.iter()
                .map(|(json, parent)| {
                    Ok((
                        serde_json::from_str(json)?,
                        parent.as_deref().and_then(|p| parse_task_id(p).ok()),
                    ))
                })
                .collect()
        })
    }

    pub(super) fn task_meta(&self, id: &TaskId) -> Result<Option<(Option<TaskId>, u8, String)>> {
        self.with_conn(|conn| {
            let row: Option<(Option<String>, i64, String)> = conn
                .query_row(
                    "SELECT parent_id, depth, task_dir FROM tasks WHERE id = ?1",
                    params![id.as_str()],
                    |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
                )
                .optional()
                .map_err(db_err)?;
            Ok(row.map(|(parent, depth, dir)| {
                (
                    parent.and_then(|p| parse_task_id(&p).ok()),
                    depth as u8,
                    dir,
                )
            }))
        })
    }

    /// Stable asset root for a task. Project tasks live under
    /// `assets/projects/{pid}/tasks/{tid}`; workflow-run tasks under
    /// `assets/workflows/{wid}/runs/{rid}/tasks/{tid}` (design 36 §3.1).
    pub(super) fn new_task_asset_dir(
        &self,
        project_id: Option<&ProjectId>,
        workflow_id: Option<&WorkflowId>,
        run_id: Option<&WorkflowRunId>,
        id: &TaskId,
    ) -> Result<String> {
        match (project_id, workflow_id, run_id) {
            (Some(pid), None, None) => Ok(task_asset_rel(pid.as_str(), id.as_str())),
            (None, Some(wid), Some(rid)) => Ok(workflow_task_asset_rel(
                wid.as_str(),
                rid.as_str(),
                id.as_str(),
            )),
            _ => Err(PmError::Internal(
                "task asset dir requires either project_id or workflow_id+run_id".into(),
            )),
        }
    }

    /// Row ids of `id` plus its whole descendant subtree, parents first.
    /// `visited` guards against a corrupted `parent_id` cycle: without it a
    /// single bad row would hang delete / reparent / dispatch indefinitely.
    pub(super) fn subtree_ids(&self, id: &TaskId) -> Result<Vec<TaskId>> {
        self.with_conn(|conn| {
            let mut out = Vec::new();
            let mut visited = std::collections::HashSet::new();
            let mut frontier = vec![id.as_str().to_string()];
            while let Some(current) = frontier.pop() {
                if !visited.insert(current.clone()) {
                    continue;
                }
                if let Ok(tid) = parse_task_id(&current) {
                    out.push(tid);
                }
                let mut stmt = conn
                    .prepare("SELECT id FROM tasks WHERE parent_id = ?1")
                    .map_err(db_err)?;
                let children = stmt
                    .query_map(params![current], |row| row.get::<_, String>(0))
                    .map_err(db_err)?
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(db_err)?;
                frontier.extend(children);
            }
            Ok(out)
        })
    }

    /// Every DB-owned asset root referenced by these tasks, from **both**
    /// `tasks.task_dir` and `attachments.task_dir`; either table may carry the
    /// only reference to a directory, so reading just one would leave orphaned
    /// binaries behind after a subtree delete.
    pub(super) fn db_owned_asset_dirs(&self, ids: &[TaskId]) -> Result<Vec<String>> {
        self.with_conn(|conn| {
            let mut out = std::collections::BTreeSet::new();
            let mut stmt = conn
                .prepare(
                    "SELECT task_dir FROM tasks WHERE id = ?1
                     UNION SELECT task_dir FROM attachments WHERE task_id = ?1",
                )
                .map_err(db_err)?;
            for id in ids {
                let rows = stmt
                    .query_map(params![id.as_str()], |row| row.get::<_, String>(0))
                    .map_err(db_err)?
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(db_err)?;
                for rel in rows {
                    if is_db_owned_asset_dir(&rel) {
                        out.insert(rel);
                    }
                }
            }
            Ok(out.into_iter().collect())
        })
    }

    pub(super) fn delete_task_rows(&self, ids: &[TaskId]) -> Result<()> {
        self.with_conn_mut(|conn| {
            let tx = conn.transaction().map_err(db_err)?;
            for id in ids {
                tx.execute("DELETE FROM tasks WHERE id = ?1", params![id.as_str()])
                    .map_err(db_err)?;
            }
            tx.commit().map_err(db_err)?;
            Ok(())
        })
    }

    pub(super) fn delete_project_row(&self, id: &ProjectId) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute("DELETE FROM projects WHERE id = ?1", params![id.as_str()])
                .map_err(db_err)?;
            Ok(())
        })
    }

    /// Icon root: `assets/projects/{pid}/icon/` — the one physical location
    /// for a project's icons.
    fn icon_dir(&self, project_id: &ProjectId) -> PathBuf {
        self.config
            .data_dir
            .join("assets/projects")
            .join(project_id.as_str())
            .join("icon")
    }

    /// Icon root: `assets/workflows/{wid}/icon/` — peer of project icons.
    fn workflow_icon_dir(&self, workflow_id: &WorkflowId) -> PathBuf {
        self.config
            .data_dir
            .join("assets/workflows")
            .join(workflow_id.as_str())
            .join("icon")
    }
}

fn load_task_from(conn: &Connection, id: &TaskId) -> Result<Option<Task>> {
    let json: Option<String> = conn
        .query_row(
            "SELECT props FROM tasks WHERE id = ?1",
            params![id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_err)?;
    json.map(|j| Ok(serde_json::from_str(&j)?)).transpose()
}

/// 依赖图校验里需要 IO 的那一半：**目标必须存在**，且新边不能闭成环。
///
/// 纯规则那一半在 `store::rules::normalize_dependencies`（格式 / 种类 / 自引用 /
/// 去重）。两条写路径（create / update）都必须过这一关，否则依赖就是一句没人
/// 校验的话 —— 这正是这批卡出事的方式。
///
/// 为什么目标存在是一条硬规则：`dispatch_blocked` 对悬挂引用是 **fail-closed**
/// （永远拦着），所以放一条指向已删除任务的边进来，等于给这张卡挂了一把打不开
/// 的锁，而且报错里只有"被某个任务拦着"，看不出是幽灵。
///
/// 这是**写入前**的校验，不与被校验的那次写入共享临界区：两个并发请求各自通过
/// 校验、再各自写入，理论上仍能闭出一个环。接受这个窗口的理由是后果形状 ——
/// 环上每张卡都被 fail-closed 拦住（不丢数据、不误派发），人一改依赖就恢复；
/// 而要做到真正原子，得把 `insert_task` / `save_task` 的临界区一起重构，那是
/// 另一件事，不该混在这次语义收敛里。
fn validate_dependency_graph(
    conn: &Connection,
    task_id: &TaskId,
    deps: &[crate::types::Dependency],
) -> Result<()> {
    for dep in deps {
        let Some(upstream) = load_task_from(conn, &dep.task_id)? else {
            return Err(PmError::DependencyTargetNotFound(dep.task_id.to_string()));
        };
        // ADR-125 D7: `checkpoint` / `bug` exist because a human must look at
        // them, so no edge may release a consumer on their raw submission.
        edge_gate_allowed(&upstream, dep.unblocks_on)?;
        // 环：新边 dep → 我，而 dep 已经（传递地）依赖我。
        if dependency_reaches(conn, &dep.task_id, task_id)? {
            return Err(PmError::DependencyCycle(task_id.to_string()));
        }
    }
    Ok(())
}

/// 依赖图（`blocks` 边）上，`from` 能否**传递地**到达 `target`。
///
/// 旧实现只有"不能依赖自己"这一条自引用检查 —— 那是最短的环，不是全部的环。
/// A→B、B→C、C→A 三条边过去能被收下，结果是三张卡互相拦死，谁都派不出去，
/// 而服务端自认为校验通过了。这里沿 `blocks` 边做一次 DFS（依赖的唯一语义），
/// `visited` 保证**已经存在**的环也能终止而不是把扫描器卡死。
fn dependency_reaches(conn: &Connection, from: &TaskId, target: &TaskId) -> Result<bool> {
    let mut visited: std::collections::HashSet<TaskId> = std::collections::HashSet::new();
    let mut stack: Vec<TaskId> = vec![from.clone()];
    while let Some(current) = stack.pop() {
        if &current == target {
            return Ok(true);
        }
        if !visited.insert(current.clone()) {
            continue;
        }
        let Some(task) = load_task_from(conn, &current)? else {
            continue;
        };
        // 同样不看 `kind`：图论意义上一条边就是一条边，按标签过滤会让
        // 一条 `relates` 边悄悄逃出环检测。
        for dep in &task.depends_on {
            stack.push(dep.task_id.clone());
        }
    }
    Ok(false)
}

fn load_project_from(conn: &Connection, id: &ProjectId) -> Result<Option<Project>> {
    let json: Option<String> = conn
        .query_row(
            "SELECT props FROM projects WHERE id = ?1",
            params![id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_err)?;
    json.map(|j| Ok(serde_json::from_str(&j)?)).transpose()
}

fn load_workflow_from(conn: &Connection, id: &WorkflowId) -> Result<Option<Workflow>> {
    let json: Option<String> = conn
        .query_row(
            "SELECT props FROM workflows WHERE id = ?1",
            params![id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_err)?;
    json.map(|j| Ok(serde_json::from_str(&j)?)).transpose()
}

/// Project a workflow back to its row (`props` + the two projected columns).
///
/// Split out of [`SqlitePmStore::save_workflow`] so the incremental canvas edit
/// can persist inside the connection lock it already holds.
fn update_workflow_row(conn: &Connection, workflow: &Workflow) -> Result<()> {
    let affected = conn
        .execute(
            "UPDATE workflows SET status = ?2, updated_at = ?3, props = ?4 WHERE id = ?1",
            params![
                workflow.id.as_str(),
                enum_text(&workflow.status)?,
                workflow.updated_at.to_rfc3339(),
                serde_json::to_string(workflow)?,
            ],
        )
        .map_err(db_err)?;
    if affected == 0 {
        return Err(PmError::WorkflowNotFound(workflow.id.to_string()));
    }
    Ok(())
}

fn load_workflow_run_from(conn: &Connection, id: &WorkflowRunId) -> Result<Option<WorkflowRun>> {
    let json: Option<String> = conn
        .query_row(
            "SELECT props FROM workflow_runs WHERE id = ?1",
            params![id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_err)?;
    json.map(|j| Ok(serde_json::from_str(&j)?)).transpose()
}

fn load_node_template_from(conn: &Connection, id: &NodeTemplateId) -> Result<Option<NodeTemplate>> {
    let json: Option<String> = conn
        .query_row(
            "SELECT props FROM node_templates WHERE id = ?1",
            params![id.as_str()],
            |row| row.get(0),
        )
        .optional()
        .map_err(db_err)?;
    json.map(|j| Ok(serde_json::from_str(&j)?)).transpose()
}

/// Works on both `&Connection` and `&Transaction` (which derefs to it), so
/// activity commits can update the record and its history in one transaction.
fn update_task_row(conn: &Connection, task: &Task) -> Result<()> {
    let affected = conn
        .execute(
            "UPDATE tasks SET project_id = ?2, workflow_id = ?3, run_id = ?4,
                              definition_node_id = ?5,
                              status = ?6, review_status = ?7, priority = ?8,
                              task_type = ?9, title = ?10, assignee = ?11,
                              start_at = ?12, due_at = ?13, dispatched_at = ?14,
                              updated_at = ?15, props = ?16
             WHERE id = ?1",
            params![
                task.id.as_str(),
                task.project_id.as_ref().map(|p| p.as_str()),
                task.workflow_id.as_ref().map(|w| w.as_str()),
                task.run_id.as_ref().map(|r| r.as_str()),
                task.definition_node_id,
                enum_text(&task.status)?,
                enum_text(&task.review_status)?,
                enum_text(&task.priority)?,
                enum_text(&task.task_type)?,
                task.title,
                task.assignee,
                task.start_at.map(|d| d.to_rfc3339()),
                task.due_at.map(|d| d.to_rfc3339()),
                task.dispatched_at.map(|d| d.to_rfc3339()),
                task.updated_at.to_rfc3339(),
                serde_json::to_string(task)?,
            ],
        )
        .map_err(db_err)?;
    if affected == 0 {
        return Err(PmError::TaskNotFound(task.id.to_string()));
    }
    Ok(())
}

fn insert_task_row(
    conn: &Connection,
    task: &Task,
    parent_id: Option<&TaskId>,
    depth: u8,
    task_dir: &str,
) -> Result<()> {
    conn.execute(
        "INSERT INTO tasks (id, project_id, workflow_id, run_id, definition_node_id,
                            parent_id, depth, task_dir, status,
                            review_status, priority, task_type, title, assignee,
                            start_at, due_at, dispatched_at, created_at, updated_at, props)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14,
                 ?15, ?16, ?17, ?18, ?19, ?20)",
        params![
            task.id.as_str(),
            task.project_id.as_ref().map(|p| p.as_str()),
            task.workflow_id.as_ref().map(|w| w.as_str()),
            task.run_id.as_ref().map(|r| r.as_str()),
            task.definition_node_id,
            parent_id.map(|p| p.as_str()),
            depth,
            task_dir,
            enum_text(&task.status)?,
            enum_text(&task.review_status)?,
            enum_text(&task.priority)?,
            enum_text(&task.task_type)?,
            task.title,
            task.assignee,
            task.start_at.map(|d| d.to_rfc3339()),
            task.due_at.map(|d| d.to_rfc3339()),
            task.dispatched_at.map(|d| d.to_rfc3339()),
            task.created_at.to_rfc3339(),
            task.updated_at.to_rfc3339(),
            serde_json::to_string(task)?,
        ],
    )
    .map_err(db_err)?;
    Ok(())
}

fn enum_text<T: serde::Serialize>(value: &T) -> Result<String> {
    match serde_json::to_value(value)? {
        serde_json::Value::String(s) => Ok(s),
        other => Ok(other.to_string()),
    }
}

fn icon_content_type(name: &str) -> Option<&'static str> {
    match Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .as_deref()
    {
        Some("png") => Some("image/png"),
        Some("jpg") | Some("jpeg") => Some("image/jpeg"),
        Some("gif") => Some("image/gif"),
        Some("webp") => Some("image/webp"),
        Some("svg") => Some("image/svg+xml"),
        _ => None,
    }
}

/// Dependency gate over an already-loaded task: **every** `depends_on` edge blocks
/// until its target is `done` / `cancelled`, and a dangling blocker blocks too
/// (fail-closed).
///
/// It deliberately does not look at [`DependencyKind`]. The gate's question is
/// "is the prerequisite satisfied?", never "what did the author call this edge?".
/// Branching on `kind` here is precisely how a `relates` edge became a declared
/// dependency that nobody enforced. `kind` is a legacy field the write path no
/// longer accepts (`store::rules::normalize_dependencies`); **enforcement must be
/// correct even when stored data still carries one**, so it reads edges, not labels.
///
/// Takes the connection explicitly so the dispatch scan can stay inside one
/// critical section instead of re-entering the connection `Mutex`.
fn dispatch_blocked(conn: &Connection, task: &Task) -> Result<bool> {
    for dep in &task.depends_on {
        let upstream = load_task_from(conn, &dep.task_id)?;
        if !dependency_satisfied(upstream.as_ref(), dep.unblocks_on) {
            return Ok(true);
        }
    }
    Ok(false)
}

#[async_trait]
impl PmMaintenance for SqlitePmStore {
    /// Backfill `start_at` on legacy pending rows, updating `props` and the
    /// projected column together. Idempotent by construction.
    async fn migrate_null_start_at(&self) -> Result<usize> {
        self.with_conn_mut(|conn| {
            let tx = conn.transaction().map_err(db_err)?;
            let mut stmt = tx
                .prepare(
                    "SELECT id, props FROM tasks WHERE status = 'pending' AND start_at IS NULL",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(db_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(db_err)?;
            drop(stmt);
            let now = Utc::now();
            for (id, json) in &rows {
                let mut task: Task = serde_json::from_str(json)?;
                task.start_at = Some(now);
                tx.execute(
                    "UPDATE tasks SET start_at = ?2, props = ?3 WHERE id = ?1",
                    params![id, now.to_rfc3339(), serde_json::to_string(&task)?],
                )
                .map_err(db_err)?;
            }
            tx.commit().map_err(db_err)?;
            Ok(rows.len())
        })
    }

    /// 存量依赖对齐：把每一条 `relates` / `duplicates` 边改写为 `blocks`。
    ///
    /// 只改数据、不动 schema，所以不参与 `SCHEMA_VERSION`；靠"第二次跑无事可做"
    /// 保证幂等（与 `migrate_null_start_at` 同一形态）。返回**被改写的任务数**，
    /// 不是边数 —— 运维读日志时要的是"有多少张卡受影响"。
    ///
    /// 不写 activity：一次迁移可能命中上百张卡，逐卡留痕只会把真正的事件淹掉。
    /// 汇总条数进服务日志（`server.rs`），审计从这里看。
    async fn migrate_dependency_kinds(&self) -> Result<usize> {
        self.with_conn_mut(|conn| {
            let tx = conn.transaction().map_err(db_err)?;
            // 标记位：没有它，这条迁移每次启动都要把**全库** `props` 解析一遍
            // （`depends_on` 没有投影列，只能读 JSON）。它是纯数据订正，一旦完成
            // 就不会再有历史值出现 —— 写入侧只收 `blocks`，闸门也不读 `kind`
            // （`dispatch_blocked`），所以即使有人回滚到旧二进制后再升回来，
            // 漏掉一次重扫也只是数据不整齐，不会让依赖失效。
            let done: Option<String> = tx
                .query_row(
                    "SELECT value FROM meta WHERE key = ?1",
                    params![DEPENDENCY_KIND_MIGRATION_KEY],
                    |row| row.get(0),
                )
                .optional()
                .map_err(db_err)?;
            if done.as_deref() == Some("done") {
                return Ok(0);
            }
            let mut stmt = tx.prepare("SELECT id, props FROM tasks").map_err(db_err)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(db_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(db_err)?;
            drop(stmt);
            let mut rewritten = 0usize;
            for (id, json) in &rows {
                let mut task: Task = serde_json::from_str(json)?;
                let mut changed = false;
                for dep in &mut task.depends_on {
                    if dep.kind != DependencyKind::Blocks {
                        dep.kind = DependencyKind::Blocks;
                        changed = true;
                    }
                }
                if !changed {
                    continue;
                }
                tx.execute(
                    "UPDATE tasks SET props = ?2 WHERE id = ?1",
                    params![id, serde_json::to_string(&task)?],
                )
                .map_err(db_err)?;
                rewritten += 1;
            }
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, 'done')
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![DEPENDENCY_KIND_MIGRATION_KEY],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            Ok(rewritten)
        })
    }

    /// See [`PmMaintenance::migrate_restore_creation_review`] (ADR-125 修订,
    /// 2026-12).
    ///
    /// Marker-guarded for the same reason as the dependency-kind rewrite: it
    /// can only be needed once. The projected columns `status` /
    /// `review_status` pre-filter the scan; the authoritative record (the
    /// `props` JSON) is rewritten together with the projection.
    async fn migrate_restore_creation_review(&self) -> Result<usize> {
        self.with_conn_mut(|conn| {
            let tx = conn.transaction().map_err(db_err)?;
            let done: Option<String> = tx
                .query_row(
                    "SELECT value FROM meta WHERE key = ?1",
                    params![RESTORE_CREATION_REVIEW_KEY],
                    |row| row.get(0),
                )
                .optional()
                .map_err(db_err)?;
            if done.as_deref() == Some("done") {
                return Ok(0);
            }
            let mut stmt = tx
                .prepare(
                    "SELECT id, props FROM tasks
                     WHERE status = 'pending' AND review_status = 'not_required'",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })
                .map_err(db_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(db_err)?;
            drop(stmt);
            let mut fixed = 0usize;
            for (id, json) in &rows {
                let mut task: Task = serde_json::from_str(json)?;
                // Only agent-created cards re-enter the gate: a human's own
                // card was never meant to be approved by anyone, and
                // `create_task_as` records humans as `NotRequired` too.
                if MemberKind::from_actor(&task.created_by) != MemberKind::Agent {
                    continue;
                }
                task.review_status = ReviewStatus::Pending;
                tx.execute(
                    "UPDATE tasks SET review_status = ?2, props = ?3 WHERE id = ?1",
                    params![
                        id,
                        enum_text(&task.review_status)?,
                        serde_json::to_string(&task)?
                    ],
                )
                .map_err(db_err)?;
                fixed += 1;
            }
            tx.execute(
                "INSERT INTO meta (key, value) VALUES (?1, 'done')
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![RESTORE_CREATION_REVIEW_KEY],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            Ok(fixed)
        })
    }

    async fn shutdown(&self) -> Result<()> {
        self.with_conn(|conn| {
            conn.execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
                .map_err(db_err)?;
            Ok(())
        })
    }

    /// Same candidate rules as the tree scanner, answered from projected
    /// columns + the verbatim `props`. Everything happens inside one lock
    /// acquisition: calling `self.is_dispatch_blocked()` here would re-enter
    /// the non-reentrant `Mutex` and deadlock.
    fn dispatch_due_ids(&self, now: DateTime<Utc>, limit: usize) -> Vec<TaskId> {
        self.with_conn(|conn| {
            let mut due: Vec<Task> = {
                let mut stmt = conn
                    .prepare(
                        "SELECT props FROM tasks
                         WHERE status = 'pending' AND dispatched_at IS NULL
                           AND start_at IS NOT NULL AND start_at <= ?1
                           AND assignee IS NOT NULL AND assignee <> 'human'",
                    )
                    .map_err(db_err)?;
                let rows = stmt
                    .query_map(params![now.to_rfc3339()], |row| row.get::<_, String>(0))
                    .map_err(db_err)?
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(db_err)?;
                rows.iter()
                    .map(|json| Ok(serde_json::from_str(json)?))
                    .collect::<Result<Vec<_>>>()?
            };
            due.retain(|task| {
                // ADR-125 revision (2026-12): the creation-approval gate is
                // back. `status = pending` is already the SQL predicate, so a
                // pending row with `review_status = pending` is an
                // agent-created card no human has approved — it must not be
                // dispatched. (A `review_status = pending` on a *submitted*
                // card is the acceptance queue, a different thing, and never
                // reaches this candidate set.)
                task.review_status != ReviewStatus::Pending
                    && task.dispatch_attempts < crate::dispatch::MAX_DISPATCH_ATTEMPTS
                    && !dispatch_blocked(conn, task).unwrap_or(true)
            });
            due.sort_by_key(|t| {
                (
                    priority_rank(t.priority),
                    t.start_at.unwrap_or(DateTime::<Utc>::MIN_UTC),
                )
            });
            due.truncate(limit);
            Ok(due.into_iter().map(|t| t.id).collect())
        })
        .unwrap_or_else(|e| {
            tracing::warn!(error = %e, "sqlite dispatch scan failed — empty tick");
            Vec::new()
        })
    }

    fn task_depth(&self, task_id: &TaskId) -> u8 {
        self.with_conn(|conn| {
            let depth: Option<u8> = conn
                .query_row(
                    "SELECT depth FROM tasks WHERE id = ?1",
                    params![task_id.as_str()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(db_err)?;
            Ok(depth.unwrap_or(0))
        })
        .unwrap_or(0)
    }

    fn parent_of(&self, task_id: &TaskId) -> Option<TaskId> {
        self.task_meta(task_id)
            .ok()
            .flatten()
            .and_then(|(parent, _, _)| parent)
    }

    fn storage_diagnostics(&self) -> Value {
        let conn = match self.conn.lock() {
            Ok(guard) => guard,
            Err(e) => {
                return json!({ "error": format!("sqlite connection lock poisoned: {e}") });
            }
        };
        let schema_version: i64 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap_or(-1);
        let integrity: String = conn
            .query_row("PRAGMA integrity_check", [], |r| r.get(0))
            .unwrap_or_else(|_| "unavailable".to_string());

        let mut rows = serde_json::Map::new();
        let mut decode_failures = 0u64;
        for table in ["projects", "tasks", "attachments", "activity"] {
            let count: i64 = conn
                .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
                .unwrap_or(-1);
            rows.insert(table.to_string(), json!(count));
            // A corrupt `props` blob is the SQLite equivalent of an
            // unparseable task.json: surface it instead of returning a
            // permanently-empty health counter.
            let mut stmt = match conn.prepare(&format!("SELECT props FROM {table}")) {
                Ok(s) => s,
                Err(_) => continue,
            };
            let blobs = match stmt.query_map([], |r| r.get::<_, String>(0)) {
                Ok(b) => b,
                Err(_) => continue,
            };
            for blob in blobs {
                match blob {
                    Ok(s) if serde_json::from_str::<Value>(&s).is_ok() => {}
                    _ => decode_failures += 1,
                }
            }
        }
        json!({
            "schema_version": schema_version,
            "integrity": integrity,
            "rows": rows,
            "props_decode_failures": decode_failures,
        })
    }

    fn project_task_count(&self, project_id: &ProjectId) -> usize {
        self.with_conn(|conn| {
            let n: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM tasks WHERE project_id = ?1",
                    params![project_id.as_str()],
                    |row| row.get(0),
                )
                .map_err(db_err)?;
            Ok(n as usize)
        })
        .unwrap_or(0)
    }

    async fn list_project_icons(&self, project_id: &ProjectId) -> Result<Vec<String>> {
        let mut out = std::collections::BTreeSet::new();
        let entries = match std::fs::read_dir(self.icon_dir(project_id)) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("icon-") && icon_content_type(&name).is_some() {
                out.insert(name);
            }
        }
        Ok(out.into_iter().collect())
    }

    async fn write_project_icon(
        &self,
        project_id: &ProjectId,
        name: &str,
        bytes: &[u8],
    ) -> Result<()> {
        if name.contains('/') || name.contains('\\') || name.contains("..") {
            return Err(PmError::PathTraversal(name.to_string()));
        }
        let dir = self.icon_dir(project_id);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(name), bytes)?;
        Ok(())
    }

    async fn read_project_icon(
        &self,
        project_id: &ProjectId,
        name: &str,
    ) -> Result<Option<(String, Vec<u8>)>> {
        if name.contains('/') || name.contains('\\') || name.contains("..") {
            return Err(PmError::PathTraversal(name.to_string()));
        }
        match std::fs::read(self.icon_dir(project_id).join(name)) {
            Ok(bytes) => Ok(icon_content_type(name).map(|ct| (ct.to_string(), bytes))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    async fn list_workflow_icons(&self, workflow_id: &WorkflowId) -> Result<Vec<String>> {
        let mut out = std::collections::BTreeSet::new();
        let entries = match std::fs::read_dir(self.workflow_icon_dir(workflow_id)) {
            Ok(e) => e,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(e.into()),
        };
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with("icon-") && icon_content_type(&name).is_some() {
                out.insert(name);
            }
        }
        Ok(out.into_iter().collect())
    }

    async fn write_workflow_icon(
        &self,
        workflow_id: &WorkflowId,
        name: &str,
        bytes: &[u8],
    ) -> Result<()> {
        if name.contains('/') || name.contains('\\') || name.contains("..") {
            return Err(PmError::PathTraversal(name.to_string()));
        }
        let dir = self.workflow_icon_dir(workflow_id);
        std::fs::create_dir_all(&dir)?;
        std::fs::write(dir.join(name), bytes)?;
        Ok(())
    }

    async fn read_workflow_icon(
        &self,
        workflow_id: &WorkflowId,
        name: &str,
    ) -> Result<Option<(String, Vec<u8>)>> {
        if name.contains('/') || name.contains('\\') || name.contains("..") {
            return Err(PmError::PathTraversal(name.to_string()));
        }
        match std::fs::read(self.workflow_icon_dir(workflow_id).join(name)) {
            Ok(bytes) => Ok(icon_content_type(name).map(|ct| (ct.to_string(), bytes))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn is_dispatch_blocked(&self, task: &Task) -> bool {
        // Fail closed: an unreadable blocker blocks, exactly like a dangling
        // dependency reference.
        self.with_conn(|conn| dispatch_blocked(conn, task))
            .unwrap_or(true)
    }

    async fn dispatch_identity(&self, id: &TaskId) -> Result<Option<String>> {
        let Some(mut task) = self.load_task(id)? else {
            return Ok(None);
        };
        // A persisted generation identity is returned verbatim with NO write.
        // persisted generation identity is returned verbatim with NO write.
        // Re-saving it on every scanner tick would bump `updated_at` forever
        // for a task that has not changed.
        if let Some(existing) = task.dispatch_message_id.clone() {
            return Ok(Some(existing));
        }
        if task.status != TaskStatus::Pending || task.dispatched_at.is_some() {
            return Ok(None);
        }
        let minted = format!("pm-{}", uuid::Uuid::new_v4());
        task.dispatch_message_id = Some(minted.clone());
        task.updated_at = Utc::now();
        self.save_task(&task)?;
        Ok(Some(minted))
    }

    async fn mark_dispatched(&self, id: &TaskId) -> Result<()> {
        let Some(mut task) = self.load_task(id)? else {
            return Ok(());
        };
        if task.status != TaskStatus::Pending || task.dispatched_at.is_some() {
            return Ok(());
        }
        let now = Utc::now();
        task.dispatched_at = Some(now);
        task.updated_at = now;
        task.dispatch_attempts = 0;
        task.dispatch_error = None;
        self.save_task(&task)
    }

    async fn record_dispatch_failure(&self, id: &TaskId, reason: &str) -> Result<u32> {
        let Some(mut task) = self.load_task(id)? else {
            return Ok(0);
        };
        if task.status != TaskStatus::Pending || task.dispatched_at.is_some() {
            return Ok(task.dispatch_attempts);
        }
        task.dispatch_attempts = task.dispatch_attempts.saturating_add(1);
        task.dispatch_error = Some(reason.to_string());
        self.save_task(&task)?;
        Ok(task.dispatch_attempts)
    }

    async fn retry_dispatch(&self, id: &TaskId, actor: &str) -> Result<Task> {
        let mut task = self
            .load_task(id)?
            .ok_or_else(|| PmError::TaskNotFound(id.to_string()))?;
        // Only a task the scanner is still responsible for has a dispatch to
        // re-arm. An already-dispatched row would be sent twice, and anything
        // outside `pending` is out of the scanner's reach anyway — say so
        // instead of returning a success that changed nothing.
        if task.status != TaskStatus::Pending || task.dispatched_at.is_some() {
            return Err(PmError::Conflict(format!(
                "task {id} is not awaiting dispatch (status {}, dispatched_at {})",
                task.status.board_column(),
                task.dispatched_at.is_some(),
            )));
        }
        let before = task.clone();
        task.clear_dispatch_generation();
        task.updated_at = Utc::now();
        // Same transaction as the reset: the generation that is about to be
        // thrown away is described by the row we clear, so a re-arm whose
        // audit entry failed would be a dispatch nobody can explain later.
        let activity = TaskActivity::new(
            ActivityKind::Comment,
            actor,
            "dispatch retried (attempts reset)",
        );
        self.commit_task_activity(id, &task, &before, activity)?;
        Ok(task)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_config(dir: &Path) -> PmConfig {
        PmConfig {
            data_dir: dir.to_path_buf(),
            ..Default::default()
        }
    }

    #[tokio::test]
    async fn opening_a_fresh_db_is_idempotent_and_verified() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = test_config(tmp.path());
        {
            let store = SqlitePmStore::open(cfg.clone()).unwrap();
            // Assert the *current* version, not a literal: the literal drifted
            // (this test kept demanding 1 long after schema v2 landed) and a
            // stale expectation here reads exactly like a migration failure.
            assert_eq!(
                schema::user_version(&store.conn.lock().unwrap()).unwrap(),
                schema::SCHEMA_VERSION
            );
            assert_eq!(
                store.storage_diagnostics()["rows"]["projects"],
                0,
                "a fresh database must be empty"
            );
            store.shutdown().await.unwrap();
        }
        // Reopening converges without downgrading or duplicating tables.
        let store = SqlitePmStore::open(cfg).unwrap();
        schema::verify(&store.conn.lock().unwrap()).unwrap();
        let diag = store.storage_diagnostics();
        assert_eq!(diag["props_decode_failures"], 0);
        assert_eq!(diag["integrity"], "ok");
    }

    #[tokio::test]
    async fn a_newer_schema_is_refused_instead_of_migrated_silently() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = test_config(tmp.path());
        {
            let store = SqlitePmStore::open(cfg.clone()).unwrap();
            store
                .conn
                .lock()
                .unwrap()
                .pragma_update(None, "user_version", 99)
                .unwrap();
        }
        let err = match SqlitePmStore::open(cfg) {
            Ok(_) => panic!("a newer schema must be refused"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("not understood"), "error was: {err}");
    }

    /// Icons live in the DB-owned `assets/projects/{pid}/icon/` root; no
    /// legacy directory is ever created.
    #[tokio::test]
    async fn icons_live_in_the_project_asset_root() {
        let tmp = tempfile::tempdir().unwrap();
        let cfg = test_config(tmp.path());
        let store = SqlitePmStore::open(cfg.clone()).unwrap();
        let pid = ProjectId("p-icons".into());

        store
            .write_project_icon(&pid, "icon-new.png", b"fresh")
            .await
            .unwrap();
        assert!(
            store.icon_dir(&pid).join("icon-new.png").exists(),
            "new icon must land in the DB-owned asset root"
        );
        assert!(
            !store.config.data_dir.join("projects").exists(),
            "no legacy JSON tree directory must be created"
        );

        let listed = store.list_project_icons(&pid).await.unwrap();
        assert_eq!(listed, vec!["icon-new.png"]);

        let (ct, bytes) = store
            .read_project_icon(&pid, "icon-new.png")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ct, "image/png");
        assert_eq!(bytes, b"fresh");

        // Files that are not icons are not listed, and a traversal name is
        // rejected on both write and read.
        std::fs::write(store.icon_dir(&pid).join("notes.txt"), b"x").unwrap();
        assert_eq!(store.list_project_icons(&pid).await.unwrap().len(), 1);
        assert!(
            store
                .read_project_icon(&pid, "../project.json")
                .await
                .is_err()
        );
        assert!(
            store
                .write_project_icon(&pid, "..\\escape.png", b"x")
                .await
                .is_err()
        );
    }
}
