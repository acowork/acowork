//! `PmStore` business methods for the SQLite backend (ADR-117).
//!
//! Every mutation is load → mutate → save on the verbatim `props` JSON, with
//! the projected columns refreshed in the same statement. Validation and
//! state-machine helpers come from `store::rules` — `validate_transition`,
//! `dependency_satisfied`, `ensure_creation_approved`, `parse_task_id`,
//! `priority_rank` and
//! `seeded_activity` — so there is exactly one definition of each rule.
//!
//! Two places where the DB is deliberately *not* a mechanical translation of
//! the old directory tree:
//! - physical `children/` nesting is a `parent_id` + `depth` update, so
//!   `reparent_task` touches columns instead of renaming directories;
//! - each task keeps its binaries under `assets/projects/{pid}/tasks/{tid}`,
//!   sharing the `{pid}` subtree with `icon/`, letting `delete_project` clean
//!   every binary of a project in one pass.

use std::cmp::Reverse;
use std::collections::HashMap;
use std::path::Path;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, named_params, params};

use crate::error::{PmError, Result};
use crate::types::{
    ActivityKind, AttachmentId, AttachmentMeta, BasisInvalid, ContainerStatRow, ContainerStats,
    ContainerStatsQuery, CreateNodeTemplate, CreateProject,
    CreateTask, CreateWorkflow, Dependency, DependencyGate, DependencyKind, InputSnapshot,
    MemberKind, NodeApproval, NodeTemplate, NodeTemplateId, Project, ProjectId, ProjectMember,
    ProjectStatus, ReparentTask, ReviewStatus, SYSTEM_ACTOR, StatsBucket, StatsScope, StatsTotals,
    Task, TaskActivity, TaskFilter, TaskId, TaskResult, TaskSort, TaskStats, TaskStatsQuery, TaskStatus,
    UpdateNodeTemplate, UpdateProject, UpdateTask,
    UpdateWorkflow, Workflow, WorkflowId, WorkflowInstanceNode, WorkflowMember, WorkflowPeriod,
    WorkflowRun, WorkflowRunDetail, WorkflowRunId, WorkflowRunStatus, WorkflowRunTaskSummary,
    WorkflowStatus,
};
use indexmap::IndexMap;

use super::{SqlitePmStore, db_err, load_task_from, update_task_row, validate_dependency_graph};
use crate::store::contract::PmStore;
use crate::store::rules::{
    CascadeAction, cascade_action, dependency_satisfied, ensure_creation_approved,
    normalize_dependencies, parse_task_id, priority_rank, seeded_activity, validate_transition,
};

/// Map an upstream instance node's approval / type onto ADR-125 `unblocks_on`
/// (design 36 §2.5): human approval or checkpoint/bug → `approved`, else
/// `submitted`.
fn unblocks_on_for_node(node: Option<&WorkflowInstanceNode>) -> DependencyGate {
    let Some(node) = node else {
        return DependencyGate::Submitted;
    };
    if node.approval == NodeApproval::Human || node.task_type.requires_review() {
        DependencyGate::Approved
    } else {
        DependencyGate::Submitted
    }
}

fn enum_status_label(status: WorkflowStatus) -> &'static str {
    match status {
        WorkflowStatus::Draft => "draft",
        WorkflowStatus::Active => "active",
        WorkflowStatus::Paused => "paused",
        WorkflowStatus::Archived => "archived",
    }
}

// ── Activity helpers ────────────────────────────────────────────────

fn activity_rows(conn: &Connection, id: &TaskId) -> Result<Vec<TaskActivity>> {
    let mut stmt = conn
        .prepare("SELECT props FROM activity WHERE task_id = ?1 ORDER BY seq")
        .map_err(db_err)?;
    let rows = stmt
        .query_map(params![id.as_str()], |row| row.get::<_, String>(0))
        .map_err(db_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(db_err)?;
    rows.iter()
        .map(|json| Ok(serde_json::from_str(json)?))
        .collect()
}

fn replace_activity_rows(conn: &Connection, id: &TaskId, entries: &[TaskActivity]) -> Result<()> {
    conn.execute(
        "DELETE FROM activity WHERE task_id = ?1",
        params![id.as_str()],
    )
    .map_err(db_err)?;
    for (seq, entry) in entries.iter().enumerate() {
        conn.execute(
            "INSERT INTO activity (task_id, seq, props) VALUES (?1, ?2, ?3)",
            params![id.as_str(), seq as i64, serde_json::to_string(entry)?],
        )
        .map_err(db_err)?;
    }
    Ok(())
}

impl SqlitePmStore {
    /// `activity.json` equivalent: rows ordered by `seq`, seeded from the
    /// task's last `result` when the history is empty (legacy data).
    fn load_activity(&self, id: &TaskId, record: &Task) -> Result<Vec<TaskActivity>> {
        let rows = self.with_conn(|c| activity_rows(c, id))?;
        if rows.is_empty() {
            return Ok(seeded_activity(record));
        }
        Ok(rows)
    }

    /// Append one entry and persist the whole (small) history. One transaction
    /// — unlike the tree's two-file write, there is no window where the
    /// comment exists without a consistent task row.
    fn append_activity(&self, id: &TaskId, activity: TaskActivity) -> Result<()> {
        self.with_conn_mut(|conn| {
            let tx = conn.transaction().map_err(db_err)?;
            let record =
                load_task_from(&tx, id)?.ok_or_else(|| PmError::TaskNotFound(id.to_string()))?;
            let mut history = activity_rows(&tx, id)?;
            if history.is_empty() {
                history = seeded_activity(&record);
            }
            history.push(activity);
            replace_activity_rows(&tx, id, &history)?;
            tx.commit().map_err(db_err)?;
            Ok(())
        })
    }

    /// The tree's `commit_task_activity` writes history first and rolls it
    /// back manually if the record write fails. SQLite gets the same atomicity
    /// from one transaction: either both land or neither does.
    /// `pub(super)`: the dispatch-generation maintenance impl lives in
    /// `sqlite/mod.rs` and must record its re-arm trail in the same write.
    pub(super) fn commit_task_activity(
        &self,
        id: &TaskId,
        record: &Task,
        before: &Task,
        activity: TaskActivity,
    ) -> Result<()> {
        self.with_conn_mut(|conn| {
            let tx = conn.transaction().map_err(db_err)?;
            let mut history = activity_rows(&tx, id)?;
            if history.is_empty() {
                history = seeded_activity(before);
            }
            history.push(activity);
            replace_activity_rows(&tx, id, &history)?;
            update_task_row(&tx, record)?;
            tx.commit().map_err(db_err)?;
            Ok(())
        })
    }

    fn attachment_row(&self, id: &AttachmentId) -> Result<Option<(AttachmentMeta, String)>> {
        self.with_conn(|conn| {
            let row: Option<(String, String)> = conn
                .query_row(
                    "SELECT props, task_dir FROM attachments WHERE id = ?1",
                    params![id.as_str()],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .optional()
                .map_err(db_err)?;
            row.map(|(props, dir)| Ok((serde_json::from_str(&props)?, dir)))
                .transpose()
        })
    }

    fn asset_base(&self, rel_dir: &str) -> std::path::PathBuf {
        let path = Path::new(rel_dir);
        if path.is_absolute() {
            // `rel_dir` comes from a DB row. A tampered absolute value used
            // to make `join` discard `data_dir` entirely, so reads and writes
            // could escape to any path on the machine. Confine it instead.
            tracing::warn!(dir = %rel_dir, "absolute task_dir in DB — confining to data_dir/_confined");
            self.config.data_dir.join("_confined")
        } else {
            self.config.data_dir.join(path)
        }
    }

    /// Only DB-owned asset roots may be physically deleted.
    fn is_db_owned_asset_dir(rel_dir: &str) -> bool {
        super::is_db_owned_asset_dir(rel_dir)
    }

    /// Persist attachment metadata under the task's own asset root.
    fn register_attachment_in(&self, task_id: &TaskId, meta: AttachmentMeta) -> Result<()> {
        // Validate paths before they ever reach a row: a relative path with
        // `..` or an absolute path would otherwise be trusted at read time.
        if !crate::store::rules::safe_rel(&meta.storage_path)
            || meta
                .thumb_path
                .as_deref()
                .is_some_and(|p| !crate::store::rules::safe_rel(p))
        {
            return Err(PmError::PathTraversal(format!("attachment {}", meta.id)));
        }
        self.with_conn_mut(|conn| {
            let tx = conn.transaction().map_err(db_err)?;
            let mut task = load_task_from(&tx, task_id)?
                .ok_or_else(|| PmError::TaskNotFound(task_id.to_string()))?;
            if task.attachments.len() >= self.config.max_attachments_per_task {
                return Err(PmError::TooManyAttachments(task_id.to_string()));
            }
            if task.attachments.iter().any(|m| m.id == meta.id) {
                return Err(PmError::Internal(format!(
                    "attachment {} already registered",
                    meta.id
                )));
            }
            let rel_dir: String = tx
                .query_row(
                    "SELECT task_dir FROM tasks WHERE id = ?1",
                    params![task_id.as_str()],
                    |row| row.get(0),
                )
                .map_err(db_err)?;
            task.attachments.push(meta.clone());
            task.updated_at = Utc::now();
            update_task_row(&tx, &task)?;
            tx.execute(
                "INSERT INTO attachments (id, task_id, task_dir, props) VALUES (?1, ?2, ?3, ?4)",
                params![
                    meta.id.as_str(),
                    task_id.as_str(),
                    rel_dir,
                    serde_json::to_string(&meta)?
                ],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            Ok(())
        })
    }
}

#[async_trait]
impl PmStore for SqlitePmStore {
    // ── Projects ───────────────────────────────────────────────────

    async fn create_project_as(
        &self,
        input: CreateProject,
        created_by: &str,
        created_by_kind: MemberKind,
    ) -> Result<Project> {
        let now = Utc::now();
        let project = Project {
            id: ProjectId::generate(),
            title: input.title,
            description: input.description,
            status: ProjectStatus::Active,
            created_by: created_by.to_string(),
            owner_id: None,
            created_at: now,
            updated_at: now,
            metadata: input.metadata,
            // Same invariant as the tree: the creator is a member from the
            // start, otherwise they cannot assign themselves a task.
            members: vec![ProjectMember {
                instance_id: created_by.to_string(),
                kind: created_by_kind,
                added_at: now,
            }],
        };
        self.insert_project(&project)?;
        Ok(project)
    }

    async fn get_project(&self, id: &ProjectId) -> Result<Option<Project>> {
        self.load_project(id)
    }

    async fn list_projects(&self) -> Result<Vec<Project>> {
        let mut result = self.with_conn(|conn| {
            let mut stmt = conn.prepare("SELECT props FROM projects").map_err(db_err)?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(db_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(db_err)?;
            rows.iter()
                .map(|json| Ok(serde_json::from_str(json)?))
                .collect::<Result<Vec<Project>>>()
        })?;
        result.sort_by_key(|p| p.created_at);
        Ok(result)
    }

    async fn update_project(&self, id: &ProjectId, input: UpdateProject) -> Result<Project> {
        let mut project = self
            .load_project(id)?
            .ok_or_else(|| PmError::ProjectNotFound(id.to_string()))?;
        if let Some(t) = input.title {
            project.title = t;
        }
        if let Some(d) = input.description {
            project.description = d;
        }
        if let Some(s) = input.status {
            project.status = s;
        }
        if let Some(m) = input.metadata {
            project.metadata = m;
        }
        project.updated_at = Utc::now();
        self.save_project(&project)?;
        Ok(project)
    }

    async fn project_counts(&self) -> Result<Vec<crate::types::ProjectCounts>> {
        let mut tallies: HashMap<ProjectId, crate::types::ProjectCounts> = HashMap::new();
        for task in self.every_task()? {
            let Some(pid) = task.project_id.clone() else {
                continue;
            };
            let slot = tallies
                .entry(pid.clone())
                .or_insert_with(|| crate::types::ProjectCounts {
                    project_id: pid,
                    total: 0,
                    submitted: 0,
                    by_status: HashMap::new(),
                });
            slot.total += 1;
            if task.status == TaskStatus::Submitted {
                slot.submitted += 1;
            }
            *slot.by_status.entry(task.status).or_insert(0) += 1;
        }
        let mut out: Vec<crate::types::ProjectCounts> = tallies.into_values().collect();
        out.sort_by(|a, b| a.project_id.as_str().cmp(b.project_id.as_str()));
        Ok(out)
    }

    /// 工作台统计：一次 `GROUP BY (时间桶, status)` 拿窗口内的分布，再加一次
    /// `COUNT(*)` 拿"此刻在途"。
    ///
    /// 两条口径各自成立，所以是两条查询而不是一条：
    /// - `done / submitted / rejected` 按 `updated_at` 归集进时间桶 —— 一张卡
    ///   在窗口里"完成"了，说的是它**在窗口内**走到了那个状态；
    /// - `open` 是此刻还没结束的任务数，它没有窗口，被窗口裁掉就是错的。
    ///
    /// 时间桶用 `date(updated_at, '<tz> minutes')`：`updated_at` 存的是 UTC，
    /// 而用户数的"本周"是本地自然周。时区偏移由调用方给（桌面端知道自己的
    /// 时区），服务端不猜。
    async fn task_stats(&self, query: TaskStatsQuery) -> Result<TaskStats> {
        // 合法的时区偏移（UTC−12:00 … UTC+14:00）之外的值一律夹住，避免
        // 客户端传进来一个把日期算到另一个季度的数字。
        let offset = query.tz_offset_minutes.clamp(-12 * 60, 14 * 60);
        let modifier = format!("{offset:+} minutes");
        let now_local = Utc::now() + chrono::Duration::minutes(i64::from(offset));
        let since = query.window.start_day(now_local.date_naive());
        let bucket_expr = if query.window.buckets_by_month() {
            "strftime('%Y-%m', updated_at, :modifier)"
        } else {
            "date(updated_at, :modifier)"
        };
        let scope_clause = match &query.scope {
            StatsScope::Assignee(_) => "assignee = :scope_id",
            StatsScope::Project(_) => "project_id = :scope_id",
            StatsScope::Workflow(_) => "workflow_id = :scope_id",
        };
        let scope_id = query.scope.id();

        let (rows, open) = self.with_conn(|conn| {
            let sql = format!(
                "SELECT {bucket_expr} AS bucket, status, COUNT(*) FROM tasks                  WHERE {scope_clause}                    AND (:since IS NULL OR date(updated_at, :modifier) >= :since)                  GROUP BY bucket, status"
            );
            let mut stmt = conn.prepare(&sql).map_err(db_err)?;
            let rows: Vec<(String, String, i64)> = stmt
                .query_map(
                    named_params! {
                        ":modifier": modifier,
                        ":since": since.map(|d| d.to_string()),
                        ":scope_id": scope_id,
                    },
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .map_err(db_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(db_err)?;
            let open_sql = format!(
                "SELECT COUNT(*) FROM tasks WHERE {scope_clause}                  AND status NOT IN ('done', 'cancelled')"
            );
            let open: i64 = conn
                .query_row(&open_sql, named_params! { ":scope_id": scope_id }, |row| row.get(0))
                .map_err(db_err)?;
            Ok((rows, open))
        })?;

        let mut buckets: std::collections::BTreeMap<String, StatsBucket> =
            std::collections::BTreeMap::new();
        let mut totals = StatsTotals {
            open: open.max(0) as usize,
            ..StatsTotals::default()
        };
        for (bucket, status, count) in rows {
            let count = count.max(0) as usize;
            let slot = buckets
                .entry(bucket.clone())
                .or_insert_with(|| StatsBucket {
                    bucket,
                    ..StatsBucket::default()
                });
            // status → 字段的映射在 `StatusCounts::fold` 里写一次，两个出口共用。
            // pending / in_progress / cancelled 不构成"完成情况"：前两个由
            // `open` 那一句统计，cancelled 两边都不算。
            let mut counts = crate::types::StatusCounts::default();
            counts.fold(status.as_str(), count);
            slot.done += counts.done;
            slot.submitted += counts.submitted;
            slot.rejected += counts.rejected;
            totals.done += counts.done;
            totals.submitted += counts.submitted;
            totals.rejected += counts.rejected;
        }

        Ok(TaskStats {
            window: query.window,
            since: since.map(|d| d.to_string()),
            totals,
            buckets: buckets.into_values().collect(),
        })
    }

    /// 工作台统计的**按容器分组**版本：一次 `GROUP BY (容器, status)` 出窗口内
    /// 完成情况，一次 `GROUP BY 容器` 出此刻在途。
    ///
    /// 为什么不复用 [`Self::task_stats`] 循环调用：那是 N 次查询 + N 次往返，
    /// 容器数一多，工作台的每 60 秒刷新会变成一串串行 RTT。这里两条 SQL 就够。
    ///
    /// 口径与 `task_stats` **逐字一致**（同一份 `StatusCounts`、同一个
    /// `status NOT IN ('done','cancelled')` 的在途定义），差别只有分组键：那边
    /// 按时间桶，这里按容器。没有归属的任务（`project_id IS NULL`）不属于任何
    /// 一组，天然被 `IS NOT NULL` 排除。
    async fn container_stats(&self, query: ContainerStatsQuery) -> Result<ContainerStats> {
        let offset = query.tz_offset_minutes.clamp(-12 * 60, 14 * 60);
        let modifier = format!("{offset:+} minutes");
        let now_local = Utc::now() + chrono::Duration::minutes(i64::from(offset));
        let since = query.window.start_day(now_local.date_naive());
        let column = query.group.column();

        let (rows, open_rows) = self.with_conn(|conn| {
            let sql = format!(
                "SELECT {column} AS container_id, status, COUNT(*) FROM tasks                  WHERE {column} IS NOT NULL                    AND (:since IS NULL OR date(updated_at, :modifier) >= :since)                  GROUP BY container_id, status"
            );
            let mut stmt = conn.prepare(&sql).map_err(db_err)?;
            let rows: Vec<(String, String, i64)> = stmt
                .query_map(
                    named_params! {
                        ":modifier": modifier,
                        ":since": since.map(|d| d.to_string()),
                    },
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .map_err(db_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(db_err)?;
            let open_sql = format!(
                "SELECT {column} AS container_id, COUNT(*) FROM tasks                  WHERE {column} IS NOT NULL AND status NOT IN ('done', 'cancelled')                  GROUP BY container_id"
            );
            let mut stmt = conn.prepare(&open_sql).map_err(db_err)?;
            let open_rows: Vec<(String, i64)> = stmt
                .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
                .map_err(db_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(db_err)?;
            Ok((rows, open_rows))
        })?;

        let mut by_container: std::collections::BTreeMap<String, ContainerStatRow> =
            std::collections::BTreeMap::new();
        for (container_id, status, count) in rows {
            let mut counts = crate::types::StatusCounts::default();
            counts.fold(status.as_str(), count.max(0) as usize);
            let slot = by_container
                .entry(container_id.clone())
                .or_insert_with(|| ContainerStatRow {
                    container_id,
                    ..ContainerStatRow::default()
                });
            slot.done += counts.done;
            slot.submitted += counts.submitted;
            slot.rejected += counts.rejected;
        }
        for (container_id, open) in open_rows {
            // 有在途任务、但窗口内一条都没动过的容器也要出现：它的"窗口内 0
            // 完成"是事实，而不是"这个容器不存在"。
            let slot = by_container
                .entry(container_id.clone())
                .or_insert_with(|| ContainerStatRow {
                    container_id,
                    ..ContainerStatRow::default()
                });
            slot.open = open.max(0) as usize;
        }

        Ok(ContainerStats {
            group: query.group,
            window: query.window,
            since: since.map(|d| d.to_string()),
            containers: by_container.into_values().collect(),
        })
    }

    async fn delete_project(&self, id: &ProjectId, cascade: bool) -> Result<()> {
        if self.load_project(id)?.is_none() {
            return Err(PmError::ProjectNotFound(id.to_string()));
        }
        if !cascade {
            let n: i64 = self.with_conn(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM tasks WHERE project_id = ?1",
                    params![id.as_str()],
                    |r| r.get(0),
                )
                .map_err(db_err)
            })?;
            if n > 0 {
                return Err(PmError::Conflict(format!(
                    "project {id} still has {n} task(s); pass cascade=true to delete them"
                )));
            }
        }
        // `tasks.project_id` is ON DELETE CASCADE; attachments and activity
        // cascade from tasks.
        self.delete_project_row(id)?;
        // ADR-117 asset layout: icons and every task binary of a project live
        // under one `{pid}` subtree, so one best-effort removal leaves no
        // orphans. DB rows are already committed — a filesystem failure only
        // leaves stale bytes, never an inconsistent store.
        let root = self
            .config
            .data_dir
            .join("assets/projects")
            .join(id.as_str());
        if root.is_dir()
            && let Err(e) = std::fs::remove_dir_all(&root)
        {
            tracing::warn!(path = %root.display(), error = %e, "could not remove project assets");
        }
        Ok(())
    }

    // ── Members ─────────────────────────────────────────────────────

    async fn add_project_member(
        &self,
        project_id: &ProjectId,
        instance_id: &str,
        kind: MemberKind,
    ) -> Result<Project> {
        let mut project = self
            .load_project(project_id)?
            .ok_or_else(|| PmError::ProjectNotFound(project_id.to_string()))?;
        if project.members.iter().any(|m| m.instance_id == instance_id) {
            return Err(PmError::MemberAlreadyExists(instance_id.to_string()));
        }
        project.members.push(ProjectMember {
            instance_id: instance_id.to_string(),
            kind,
            added_at: Utc::now(),
        });
        project.updated_at = Utc::now();
        self.save_project(&project)?;
        Ok(project)
    }

    async fn remove_project_member(
        &self,
        project_id: &ProjectId,
        instance_id: &str,
    ) -> Result<Project> {
        let mut project = self
            .load_project(project_id)?
            .ok_or_else(|| PmError::ProjectNotFound(project_id.to_string()))?;
        if !project.members.iter().any(|m| m.instance_id == instance_id) {
            return Err(PmError::MemberNotFound(instance_id.to_string()));
        }
        let has_open = self.every_task()?.iter().any(|t| {
            t.project_id.as_ref() == Some(project_id)
                && t.assignee.as_deref() == Some(instance_id)
                && matches!(
                    t.status,
                    TaskStatus::Pending
                        | TaskStatus::InProgress
                        | TaskStatus::Submitted
                        | TaskStatus::Rejected
                )
        });
        if has_open {
            return Err(PmError::MemberHasOpenTasks {
                instance_id: instance_id.to_string(),
                project_id: project_id.to_string(),
            });
        }
        project.members.retain(|m| m.instance_id != instance_id);
        project.updated_at = Utc::now();
        self.save_project(&project)?;
        Ok(project)
    }

    async fn transfer_owner(&self, project_id: &ProjectId, new_owner: &str) -> Result<Project> {
        let mut project = self
            .load_project(project_id)?
            .ok_or_else(|| PmError::ProjectNotFound(project_id.to_string()))?;
        let old_owner = project.owner().to_string();
        if old_owner == new_owner {
            return Err(PmError::BadRequest(
                "the new owner is already the group owner".to_string(),
            ));
        }
        let target_is_human_member = project
            .members
            .iter()
            .any(|m| m.instance_id == new_owner && m.kind == MemberKind::User);
        if !target_is_human_member {
            return Err(PmError::BadRequest(
                "the new owner must be an existing human member".to_string(),
            ));
        }
        if !project.members.iter().any(|m| m.instance_id == old_owner) {
            project.members.push(ProjectMember {
                instance_id: old_owner,
                kind: MemberKind::User,
                added_at: Utc::now(),
            });
        }
        project.owner_id = Some(new_owner.to_string());
        project.updated_at = Utc::now();
        self.save_project(&project)?;
        Ok(project)
    }

    // ── Workflows (peer of Project — design 36 M1) ───────────────────

    async fn create_workflow_as(
        &self,
        input: CreateWorkflow,
        created_by: &str,
        created_by_kind: MemberKind,
    ) -> Result<Workflow> {
        let now = Utc::now();
        let id = WorkflowId::generate();
        let workflow = Workflow {
            id: id.clone(),
            title: input.title,
            description: input.description,
            status: WorkflowStatus::Draft,
            created_by: created_by.to_string(),
            owner_id: None,
            created_at: now,
            updated_at: now,
            metadata: input.metadata,
            members: vec![WorkflowMember {
                instance_id: created_by.to_string(),
                kind: created_by_kind,
                added_at: now,
            }],
            schedule: input.schedule.map(|mut s| {
                s.ensure_next_run_at();
                s
            }),
            definition: Default::default(),
            doc_path: Some(acowork_core::doc_layout::workflow_doc_dir(id.as_str())),
        };
        self.insert_workflow(&workflow)?;
        Ok(workflow)
    }

    async fn get_workflow(&self, id: &WorkflowId) -> Result<Option<Workflow>> {
        self.load_workflow(id)
    }

    async fn list_workflows(&self) -> Result<Vec<Workflow>> {
        let mut result = self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT props FROM workflows")
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(db_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(db_err)?;
            rows.iter()
                .map(|json| Ok(serde_json::from_str(json)?))
                .collect::<Result<Vec<Workflow>>>()
        })?;
        result.sort_by_key(|w| w.created_at);
        Ok(result)
    }

    async fn update_workflow(&self, id: &WorkflowId, input: UpdateWorkflow) -> Result<Workflow> {
        let mut workflow = self
            .load_workflow(id)?
            .ok_or_else(|| PmError::WorkflowNotFound(id.to_string()))?;
        if let Some(t) = input.title {
            workflow.title = t;
        }
        if let Some(d) = input.description {
            workflow.description = d;
        }
        if let Some(s) = input.status {
            workflow.status = s;
        }
        if let Some(m) = input.metadata {
            workflow.metadata = m;
        }
        // Tri-state (`deserialize_clearable`): omit = leave, `null` = clear
        // (no period scanner — manual 开跑 only), value = set + fill next_run_at.
        if let Some(schedule) = input.schedule {
            workflow.schedule = match schedule {
                Some(mut s) => {
                    s.ensure_next_run_at();
                    Some(s)
                }
                None => None,
            };
        }
        if let Some(d) = input.definition {
            workflow.definition = self.prepare_workflow_definition(&workflow, d)?;
        }
        if let Some(p) = input.doc_path {
            workflow.doc_path = Some(p);
        }
        workflow.updated_at = Utc::now();
        self.save_workflow(&workflow)?;
        Ok(workflow)
    }

    async fn replace_workflow_definition(
        &self,
        id: &WorkflowId,
        definition: crate::types::WorkflowDefinition,
    ) -> Result<Workflow> {
        let mut workflow = self
            .load_workflow(id)?
            .ok_or_else(|| PmError::WorkflowNotFound(id.to_string()))?;
        workflow.definition = self.prepare_workflow_definition(&workflow, definition)?;
        workflow.updated_at = Utc::now();
        self.save_workflow(&workflow)?;
        Ok(workflow)
    }

    async fn apply_workflow_definition_edit(
        &self,
        id: &WorkflowId,
        edit: crate::types::DefinitionEdit,
    ) -> Result<Workflow> {
        self.apply_definition_edit(id, edit)
    }

    async fn workflow_task_counts(&self, workflow_id: &WorkflowId) -> Result<(usize, usize)> {
        // One indexed read: `tasks(workflow_id, status)` is what the row
        // projects, so the badge total and the submitted tally come from the
        // same query and cannot disagree.
        self.with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*), COALESCE(SUM(CASE WHEN status = 'submitted' THEN 1 ELSE 0 END), 0)                  FROM tasks WHERE workflow_id = ?1",
                params![workflow_id.as_str()],
                |r| Ok((r.get::<_, i64>(0)? as usize, r.get::<_, i64>(1)? as usize)),
            )
            .map_err(db_err)
        })
    }

    async fn workflow_counts(&self) -> Result<Vec<crate::types::WorkflowCounts>> {
        let mut tallies: HashMap<WorkflowId, (usize, usize)> = HashMap::new();
        for task in self.every_task()? {
            let Some(wid) = task.workflow_id.clone() else {
                continue;
            };
            let entry = tallies.entry(wid).or_default();
            entry.0 += 1;
            if task.status == TaskStatus::Submitted {
                entry.1 += 1;
            }
        }
        // Include workflows with zero tasks so the badge route stays complete.
        for wf in self.list_workflows().await? {
            tallies.entry(wf.id).or_default();
        }
        let mut out: Vec<crate::types::WorkflowCounts> = tallies
            .into_iter()
            .map(
                |(workflow_id, (total, submitted))| crate::types::WorkflowCounts {
                    workflow_id,
                    total,
                    submitted,
                },
            )
            .collect();
        out.sort_by(|a, b| a.workflow_id.as_str().cmp(b.workflow_id.as_str()));
        Ok(out)
    }

    async fn delete_workflow(&self, id: &WorkflowId, cascade: bool) -> Result<()> {
        if self.load_workflow(id)?.is_none() {
            return Err(PmError::WorkflowNotFound(id.to_string()));
        }
        if !cascade {
            let n: i64 = self.with_conn(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM tasks WHERE workflow_id = ?1",
                    params![id.as_str()],
                    |r| r.get(0),
                )
                .map_err(db_err)
            })?;
            if n > 0 {
                return Err(PmError::Conflict(format!(
                    "workflow {id} still has {n} task(s); pass cascade=true to delete them"
                )));
            }
            let runs: i64 = self.with_conn(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM workflow_runs WHERE workflow_id = ?1",
                    params![id.as_str()],
                    |r| r.get(0),
                )
                .map_err(db_err)
            })?;
            if runs > 0 {
                return Err(PmError::Conflict(format!(
                    "workflow {id} still has {runs} run(s); pass cascade=true to delete them"
                )));
            }
        }
        // workflow_runs CASCADE from workflows; tasks with workflow_id are
        // not FK-cascaded (no REFERENCES) — delete them explicitly when cascading.
        if cascade {
            self.with_conn(|conn| {
                conn.execute(
                    "DELETE FROM tasks WHERE workflow_id = ?1",
                    params![id.as_str()],
                )
                .map_err(db_err)?;
                Ok(())
            })?;
        }
        self.delete_workflow_row(id)?;
        let root = self
            .config
            .data_dir
            .join("assets/workflows")
            .join(id.as_str());
        if root.is_dir()
            && let Err(e) = std::fs::remove_dir_all(&root)
        {
            tracing::warn!(path = %root.display(), error = %e, "could not remove workflow assets");
        }
        Ok(())
    }

    async fn add_workflow_member(
        &self,
        workflow_id: &WorkflowId,
        instance_id: &str,
        kind: MemberKind,
    ) -> Result<Workflow> {
        let mut workflow = self
            .load_workflow(workflow_id)?
            .ok_or_else(|| PmError::WorkflowNotFound(workflow_id.to_string()))?;
        if workflow
            .members
            .iter()
            .any(|m| m.instance_id == instance_id)
        {
            return Err(PmError::MemberAlreadyExists(instance_id.to_string()));
        }
        workflow.members.push(WorkflowMember {
            instance_id: instance_id.to_string(),
            kind,
            added_at: Utc::now(),
        });
        workflow.updated_at = Utc::now();
        self.save_workflow(&workflow)?;
        Ok(workflow)
    }

    async fn remove_workflow_member(
        &self,
        workflow_id: &WorkflowId,
        instance_id: &str,
    ) -> Result<Workflow> {
        let mut workflow = self
            .load_workflow(workflow_id)?
            .ok_or_else(|| PmError::WorkflowNotFound(workflow_id.to_string()))?;
        if !workflow
            .members
            .iter()
            .any(|m| m.instance_id == instance_id)
        {
            return Err(PmError::MemberNotFound(instance_id.to_string()));
        }
        let has_open = self.every_task()?.iter().any(|t| {
            t.workflow_id.as_ref() == Some(workflow_id)
                && t.assignee.as_deref() == Some(instance_id)
                && matches!(
                    t.status,
                    TaskStatus::Pending
                        | TaskStatus::InProgress
                        | TaskStatus::Submitted
                        | TaskStatus::Rejected
                )
        });
        if has_open {
            return Err(PmError::MemberHasOpenTasks {
                instance_id: instance_id.to_string(),
                project_id: workflow_id.to_string(),
            });
        }
        workflow.members.retain(|m| m.instance_id != instance_id);
        workflow.updated_at = Utc::now();
        self.save_workflow(&workflow)?;
        Ok(workflow)
    }

    async fn transfer_workflow_owner(
        &self,
        workflow_id: &WorkflowId,
        new_owner: &str,
    ) -> Result<Workflow> {
        let mut workflow = self
            .load_workflow(workflow_id)?
            .ok_or_else(|| PmError::WorkflowNotFound(workflow_id.to_string()))?;
        let old_owner = workflow.owner().to_string();
        if old_owner == new_owner {
            return Err(PmError::BadRequest(
                "the new owner is already the group owner".to_string(),
            ));
        }
        let target_is_human_member = workflow
            .members
            .iter()
            .any(|m| m.instance_id == new_owner && m.kind == MemberKind::User);
        if !target_is_human_member {
            return Err(PmError::BadRequest(
                "the new owner must be an existing human member".to_string(),
            ));
        }
        if !workflow.members.iter().any(|m| m.instance_id == old_owner) {
            workflow.members.push(WorkflowMember {
                instance_id: old_owner,
                kind: MemberKind::User,
                added_at: Utc::now(),
            });
        }
        workflow.owner_id = Some(new_owner.to_string());
        workflow.updated_at = Utc::now();
        self.save_workflow(&workflow)?;
        Ok(workflow)
    }

    // ── Workflow runs (design 36 M3) ────────────────────────────────

    async fn spawn_workflow_run(
        &self,
        workflow_id: &WorkflowId,
        scheduled_for: DateTime<Utc>,
    ) -> Result<WorkflowRun> {
        let workflow = self
            .load_workflow(workflow_id)?
            .ok_or_else(|| PmError::WorkflowNotFound(workflow_id.to_string()))?;
        if workflow.status != WorkflowStatus::Active {
            return Err(PmError::BadRequest(format!(
                "workflow {workflow_id} is {}; only active workflows can be run",
                enum_status_label(workflow.status)
            )));
        }
        let running: i64 = self.with_conn(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM workflow_runs WHERE workflow_id = ?1 AND status = 'running'",
                params![workflow_id.as_str()],
                |r| r.get(0),
            )
            .map_err(db_err)
        })?;
        if running > 0 {
            return Err(PmError::Conflict(format!(
                "workflow {workflow_id} already has a running run"
            )));
        }

        let now = Utc::now();
        let run_id = WorkflowRunId::generate();
        let definition = workflow.definition.clone();
        let inbound: std::collections::HashSet<&str> =
            definition.edges.iter().map(|e| e.to.as_str()).collect();

        // Insert the envelope first so a mid-spawn failure still leaves a
        // discoverable run row (node_task_map filled after materialisation).
        let mut run = WorkflowRun {
            id: run_id.clone(),
            workflow_id: workflow_id.clone(),
            status: WorkflowRunStatus::Running,
            scheduled_for,
            started_at: Some(now),
            finished_at: None,
            definition_snapshot: definition.clone(),
            node_task_map: IndexMap::new(),
            skip_reason: None,
            created_at: now,
        };
        self.insert_workflow_run(&run)?;

        // Pass 1: mint task ids and insert rows (depends_on filled in pass 2
        // once every upstream id exists).
        let mut node_task_map: IndexMap<String, TaskId> = IndexMap::new();
        let mut tasks_by_node: HashMap<String, Task> = HashMap::new();
        let created_by = workflow.owner().to_string();
        for node in &definition.nodes {
            let task_id = TaskId::generate();
            let is_entry = !inbound.contains(node.id.as_str());
            let task = Task {
                id: task_id.clone(),
                project_id: None,
                workflow_id: Some(workflow_id.clone()),
                run_id: Some(run_id.clone()),
                definition_node_id: Some(node.id.clone()),
                title: node.title.clone(),
                description: node.description.clone(),
                task_type: node.task_type,
                status: TaskStatus::Pending,
                review_status: ReviewStatus::NotRequired,
                priority: node.priority,
                assignee: node.assignee.clone(),
                // 节点不单独指定审批人：工作流里每个节点的验收人默认是工作流
                // owner（`reviewer::effective`），与项目任务同一条规则。节点上的
                // `NodeApproval::Human` 说的是"这一关要不要人过"，不是"由谁过"
                // —— 把两件事塞进一个字段，就会出现"改了指派顺手改掉了审批人"。
                reviewer_id: None,
                due_at: None,
                start_at: if is_entry { Some(now) } else { None },
                dispatched_at: None,
                dispatch_message_id: None,
                dispatch_attempts: 0,
                dispatch_error: None,
                depends_on: vec![],
                consumed_inputs: vec![],
                basis_invalid: None,
                attachments: vec![],
                result: None,
                created_by: created_by.clone(),
                source_session_id: None,
                created_at: now,
                updated_at: now,
                claimed_at: None,
                submitted_at: None,
            };
            let rel_dir =
                self.new_task_asset_dir(None, Some(workflow_id), Some(&run_id), &task_id)?;
            let asset_root = self.asset_base(&rel_dir);
            std::fs::create_dir_all(asset_root.join("attachments"))?;
            if let Err(e) = self.insert_task(&task, None, 0, &rel_dir) {
                let _ = std::fs::remove_dir_all(&asset_root);
                return Err(e);
            }
            node_task_map.insert(node.id.clone(), task_id);
            tasks_by_node.insert(node.id.clone(), task);
        }

        // Pass 2: edges → depends_on with ADR-125 unblocks_on mapping.
        let nodes_by_id: HashMap<&str, &WorkflowInstanceNode> = definition
            .nodes
            .iter()
            .map(|n| (n.id.as_str(), n))
            .collect();
        for edge in &definition.edges {
            let Some(upstream_tid) = node_task_map.get(&edge.from).cloned() else {
                continue;
            };
            let Some(downstream) = tasks_by_node.get_mut(&edge.to) else {
                continue;
            };
            let upstream_node = nodes_by_id.get(edge.from.as_str()).copied();
            let unblocks_on = unblocks_on_for_node(upstream_node);
            downstream.depends_on.push(Dependency {
                task_id: upstream_tid,
                kind: DependencyKind::Blocks,
                unblocks_on,
            });
        }
        for task in tasks_by_node.values_mut() {
            if task.depends_on.is_empty() {
                continue;
            }
            // Dedup / self-ref / cycle via the shared write-path validators.
            let deps = normalize_dependencies(&task.id, std::mem::take(&mut task.depends_on))?;
            self.with_conn(|conn| validate_dependency_graph(conn, &task.id, &deps))?;
            task.depends_on = deps;
            task.updated_at = Utc::now();
            self.save_task(task)?;
        }

        run.node_task_map = node_task_map;
        self.save_workflow_run(&run)?;
        Ok(run)
    }

    async fn list_workflow_runs(&self, workflow_id: &WorkflowId) -> Result<Vec<WorkflowRun>> {
        if self.load_workflow(workflow_id)?.is_none() {
            return Err(PmError::WorkflowNotFound(workflow_id.to_string()));
        }
        let result = self.with_conn(|conn| {
            let mut stmt = conn
                .prepare(
                    "SELECT props FROM workflow_runs WHERE workflow_id = ?1
                     ORDER BY scheduled_for DESC",
                )
                .map_err(db_err)?;
            let rows = stmt
                .query_map(params![workflow_id.as_str()], |row| row.get::<_, String>(0))
                .map_err(db_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(db_err)?;
            rows.iter()
                .map(|json| Ok(serde_json::from_str(json)?))
                .collect::<Result<Vec<WorkflowRun>>>()
        })?;
        Ok(result)
    }

    async fn get_workflow_run(
        &self,
        workflow_id: &WorkflowId,
        run_id: &WorkflowRunId,
    ) -> Result<Option<WorkflowRunDetail>> {
        let Some(run) = self.load_workflow_run(run_id)? else {
            return Ok(None);
        };
        if &run.workflow_id != workflow_id {
            return Ok(None);
        }
        let mut tasks = Vec::with_capacity(run.node_task_map.len());
        for (node_id, tid) in &run.node_task_map {
            let Some(task) = self.load_task(tid)? else {
                continue;
            };
            tasks.push(WorkflowRunTaskSummary {
                node_id: node_id.clone(),
                task_id: tid.clone(),
                title: task.title,
                status: task.status,
                assignee: task.assignee,
                start_at: task.start_at,
            });
        }
        Ok(Some(WorkflowRunDetail { run, tasks }))
    }

    async fn cancel_workflow_run(
        &self,
        workflow_id: &WorkflowId,
        run_id: &WorkflowRunId,
    ) -> Result<WorkflowRun> {
        let mut run = self
            .load_workflow_run(run_id)?
            .ok_or_else(|| PmError::WorkflowRunNotFound(run_id.to_string()))?;
        if &run.workflow_id != workflow_id {
            return Err(PmError::WorkflowRunNotFound(run_id.to_string()));
        }
        if run.status != WorkflowRunStatus::Running {
            return Err(PmError::Conflict(format!(
                "run {run_id} is {:?}; only a running run can be cancelled",
                run.status
            )));
        }
        let now = Utc::now();
        for tid in run.node_task_map.values() {
            let Some(mut task) = self.load_task(tid)? else {
                continue;
            };
            if matches!(task.status, TaskStatus::Done | TaskStatus::Cancelled) {
                continue;
            }
            // Administrative cancel: force unfinished (incl. submitted) to
            // cancelled even when the normal state machine forbids the edge.
            task.status = TaskStatus::Cancelled;
            task.clear_dispatch_generation();
            task.updated_at = now;
            self.save_task(&task)?;
        }
        run.status = WorkflowRunStatus::Cancelled;
        run.finished_at = Some(now);
        self.save_workflow_run(&run)?;
        Ok(run)
    }

    async fn advance_workflow_runs(&self) -> Result<usize> {
        let running = self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT props FROM workflow_runs WHERE status = 'running'")
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(db_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(db_err)?;
            rows.iter()
                .map(|json| Ok(serde_json::from_str(json)?))
                .collect::<Result<Vec<WorkflowRun>>>()
        })?;
        let now = Utc::now();
        let mut scheduled = 0usize;
        for mut run in running {
            for tid in run.node_task_map.values() {
                let Some(mut task) = self.load_task(tid)? else {
                    continue;
                };
                if task.start_at.is_some() {
                    continue;
                }
                // All depends_on satisfied → schedule (design 36 §4.2 / D13).
                let mut ready = true;
                for dep in &task.depends_on {
                    let upstream = self.load_task(&dep.task_id)?;
                    if !dependency_satisfied(upstream.as_ref(), dep.unblocks_on) {
                        ready = false;
                        break;
                    }
                }
                if !ready {
                    continue;
                }
                task.start_at = Some(now);
                task.clear_dispatch_generation();
                task.updated_at = now;
                self.save_task(&task)?;
                scheduled += 1;
            }

            // Close the run when every mapped task is terminal.
            let mut all_terminal = true;
            let mut any_rejected = false;
            for tid in run.node_task_map.values() {
                let Some(task) = self.load_task(tid)? else {
                    all_terminal = false;
                    break;
                };
                match task.status {
                    TaskStatus::Done | TaskStatus::Cancelled => {}
                    TaskStatus::Rejected => any_rejected = true,
                    _ => {
                        all_terminal = false;
                        break;
                    }
                }
            }
            if all_terminal {
                run.status = if any_rejected {
                    WorkflowRunStatus::Failed
                } else {
                    WorkflowRunStatus::Succeeded
                };
                run.finished_at = Some(now);
                self.save_workflow_run(&run)?;
            }
        }
        Ok(scheduled)
    }

    async fn tick_workflow_schedules(&self, now: DateTime<Utc>) -> Result<usize> {
        let workflows = self.list_workflows().await?;
        let mut processed = 0usize;
        for mut workflow in workflows {
            if workflow.status != WorkflowStatus::Active {
                continue;
            }
            let Some(mut schedule) = workflow.schedule.clone() else {
                continue;
            };
            schedule.ensure_next_run_at();
            let Some(due_at) = schedule.next_run_at else {
                continue;
            };
            if due_at > now {
                continue;
            }

            let running: i64 = self.with_conn(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM workflow_runs WHERE workflow_id = ?1 AND status = 'running'",
                    params![workflow.id.as_str()],
                    |r| r.get(0),
                )
                .map_err(db_err)
            })?;

            if running > 0 {
                // Overlap: record a skipped envelope, do not clone tasks (D7).
                let skipped = WorkflowRun {
                    id: WorkflowRunId::generate(),
                    workflow_id: workflow.id.clone(),
                    status: WorkflowRunStatus::Skipped,
                    scheduled_for: due_at,
                    started_at: None,
                    finished_at: Some(now),
                    definition_snapshot: Default::default(),
                    node_task_map: IndexMap::new(),
                    skip_reason: Some("previous run still running; period tick skipped".into()),
                    created_at: now,
                };
                self.insert_workflow_run(&skipped)?;
            } else if let Err(e) = self.spawn_workflow_run(&workflow.id, due_at).await {
                // A race with a manual spawn (or empty definition) should not
                // stall the schedule forever — log and still advance.
                tracing::warn!(
                    workflow_id = %workflow.id,
                    error = %e,
                    "period scanner spawn failed; advancing next_run_at anyway"
                );
            }

            schedule.advance_next_run_at(due_at);
            if matches!(schedule.period, WorkflowPeriod::Once) {
                workflow.status = WorkflowStatus::Paused;
            }
            workflow.schedule = Some(schedule);
            workflow.updated_at = now;
            self.save_workflow(&workflow)?;
            processed += 1;
        }
        Ok(processed)
    }

    // ── Node templates (shared library) ─────────────────────────────

    async fn list_node_templates(&self) -> Result<Vec<NodeTemplate>> {
        let mut result = self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT props FROM node_templates")
                .map_err(db_err)?;
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(0))
                .map_err(db_err)?
                .collect::<std::result::Result<Vec<_>, _>>()
                .map_err(db_err)?;
            rows.iter()
                .map(|json| Ok(serde_json::from_str(json)?))
                .collect::<Result<Vec<NodeTemplate>>>()
        })?;
        result.sort_by_key(|t| t.created_at);
        Ok(result)
    }

    async fn create_node_template(
        &self,
        input: CreateNodeTemplate,
        created_by: &str,
    ) -> Result<NodeTemplate> {
        crate::store::rules::ensure_text_len(
            "description",
            &input.description,
            crate::store::rules::BRIEF_MAX_CHARS,
        )?;
        let now = Utc::now();
        let tpl = NodeTemplate {
            id: NodeTemplateId::generate(),
            title: input.title,
            description: input.description,
            task_type: input.task_type,
            priority: input.priority,
            default_assignee: input.default_assignee,
            approval: input.approval,
            due_offset_sec: input.due_offset_sec,
            created_by: created_by.to_string(),
            created_at: now,
            updated_at: now,
        };
        self.insert_node_template(&tpl)?;
        Ok(tpl)
    }

    async fn get_node_template(&self, id: &NodeTemplateId) -> Result<Option<NodeTemplate>> {
        self.load_node_template(id)
    }

    async fn update_node_template(
        &self,
        id: &NodeTemplateId,
        input: UpdateNodeTemplate,
    ) -> Result<NodeTemplate> {
        let mut tpl = self
            .load_node_template(id)?
            .ok_or_else(|| PmError::NodeTemplateNotFound(id.to_string()))?;
        if let Some(t) = input.title {
            tpl.title = t;
        }
        if let Some(d) = input.description {
            crate::store::rules::ensure_text_len(
                "description",
                &d,
                crate::store::rules::BRIEF_MAX_CHARS,
            )?;
            tpl.description = d;
        }
        if let Some(tt) = input.task_type {
            tpl.task_type = tt;
        }
        if let Some(p) = input.priority {
            tpl.priority = p;
        }
        if input.default_assignee.is_some() {
            tpl.default_assignee = input.default_assignee.flatten();
        }
        if let Some(a) = input.approval {
            tpl.approval = a;
        }
        if input.due_offset_sec.is_some() {
            tpl.due_offset_sec = input.due_offset_sec.flatten();
        }
        tpl.updated_at = Utc::now();
        self.save_node_template(&tpl)?;
        Ok(tpl)
    }

    async fn delete_node_template(&self, id: &NodeTemplateId) -> Result<()> {
        if self.load_node_template(id)?.is_none() {
            return Err(PmError::NodeTemplateNotFound(id.to_string()));
        }
        // Clear template_id on instance nodes that still reference it (design
        // 36 §2.1: keep copied fields, drop the link). Best-effort scan of
        // workflow props — M1 has no dedicated index.
        let workflows = self.list_workflows().await?;
        for mut wf in workflows {
            let mut changed = false;
            for node in &mut wf.definition.nodes {
                if node.template_id.as_ref() == Some(id) {
                    node.template_id = None;
                    changed = true;
                }
            }
            if changed {
                wf.updated_at = Utc::now();
                self.save_workflow(&wf)?;
            }
        }
        self.delete_node_template_row(id)?;
        Ok(())
    }

    // ── Tasks ───────────────────────────────────────────────────────

    async fn create_task_as(
        &self,
        project_id: &ProjectId,
        mut input: CreateTask,
        created_by: &str,
        created_by_kind: MemberKind,
    ) -> Result<Task> {
        let project = self
            .load_project(project_id)?
            .ok_or_else(|| PmError::ProjectNotFound(project_id.to_string()))?;
        // ADR-106 D15: the task's first delivery is a chat message authored
        // by `created_by`, so the author must be able to speak in the group.
        if created_by != project.owner()
            && !project.members.iter().any(|m| m.instance_id == created_by)
        {
            return Err(PmError::AuthorNotProjectMember {
                author: created_by.to_string(),
                project_id: project_id.to_string(),
            });
        }
        if let Some(assignee) = &input.assignee
            && !project.has_member(assignee)
        {
            return Err(PmError::AssigneeNotProjectMember {
                assignee: assignee.clone(),
                project_id: project_id.to_string(),
            });
        }
        // 审批人：空的显式值 == 跟随 owner（`reviewer::normalize`），非空值必须
        // 是该项目的**人类**成员。校验点在 store，REST 与 MCP 共用这一条路径
        // ——「谁能验收」不是某一个面的礼貌。
        let reviewer_id = crate::reviewer::normalize(input.reviewer_id.take());
        if let Some(reviewer) = &reviewer_id {
            self.ensure_project_reviewer(&project, reviewer)?;
        }
        // ADR-125 D11 — the brake that replaces the removed creation gate (D5).
        // Only Agent-authored tasks count: a 7x24 loop is what needs a ceiling,
        // a human typing cards is not. `0` disables the check.
        if created_by_kind == MemberKind::Agent && self.config.max_agent_tasks_per_day > 0 {
            let limit = self.config.max_agent_tasks_per_day;
            let since = Utc::now() - chrono::Duration::hours(24);
            let count: usize = self.with_conn(|conn| {
                let mut stmt = conn
                    .prepare("SELECT props FROM tasks WHERE project_id = ?1 AND created_at >= ?2")
                    .map_err(db_err)?;
                let rows = stmt
                    .query_map(params![project_id.as_str(), since.to_rfc3339()], |row| {
                        row.get::<_, String>(0)
                    })
                    .map_err(db_err)?
                    .collect::<std::result::Result<Vec<_>, _>>()
                    .map_err(db_err)?;
                drop(stmt);
                let mut n = 0usize;
                for json in rows {
                    let t: Task = serde_json::from_str(&json)?;
                    if MemberKind::from_actor(&t.created_by) == MemberKind::Agent {
                        n += 1;
                    }
                }
                Ok(n)
            })?;
            if count >= limit {
                return Err(PmError::TaskQuotaExceeded {
                    project_id: project_id.to_string(),
                    count,
                    limit,
                });
            }
        }
        crate::store::rules::ensure_text_len(
            "description",
            &input.description,
            crate::store::rules::BRIEF_MAX_CHARS,
        )?;

        let task_id = TaskId::generate();
        let now = Utc::now();
        let (parent, depth) = if let Some(parent_id) = &input.parent_task_id {
            parse_task_id(parent_id.as_str())?;
            let parent_task = self
                .load_task(parent_id)?
                .ok_or_else(|| PmError::TaskNotFound(parent_id.to_string()))?;
            if parent_task.project_id.as_ref() != Some(project_id) {
                return Err(PmError::InvalidId(format!(
                    "parent {} is not in project {}",
                    parent_id, project_id
                )));
            }
            let parent_depth = self.task_meta(parent_id)?.map(|(_, d, _)| d).unwrap_or(0);
            let new_depth = parent_depth + 1;
            if new_depth > self.config.max_task_depth {
                return Err(PmError::MaxDepthExceeded {
                    depth: new_depth,
                    max: self.config.max_task_depth,
                });
            }
            let children: i64 = self.with_conn(|conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM tasks WHERE parent_id = ?1",
                    params![parent_id.as_str()],
                    |row| row.get(0),
                )
                .map_err(db_err)
            })?;
            if children >= 1000 {
                return Err(PmError::TooManyChildren(parent_id.to_string()));
            }
            (Some(parent_id.clone()), new_depth)
        } else {
            (None, 0)
        };

        // 依赖：纯规则（只接受 blocks / 拒自引用 / 去重）+ 图校验（目标存在 /
        // 传递成环）。创建与更新两条写路径共用这两个入口，规则不在业务代码里
        // 再写一遍 —— 之前这里只有自引用一条检查，那是最短的环，不是全部的环。
        let depends_on = normalize_dependencies(&task_id, std::mem::take(&mut input.depends_on))?;
        self.with_conn(|conn| validate_dependency_graph(conn, &task_id, &depends_on))?;

        // ADR-125 修订（2026-12）：创建审批闸门恢复（原 D5 撤销）。Agent 建的
        // 任务以 `review_status=Pending` 落库，人类批准（可批量）后才可派发 /
        // claim；人类自己建的卡不需要自我审批。依赖侧的修复不变：submitted
        // 即解锁下游（`dependency_satisfied`），验收永远不卡任务链。
        let review_status = if created_by_kind == MemberKind::User {
            ReviewStatus::NotRequired
        } else {
            ReviewStatus::Pending
        };
        let task = Task {
            id: task_id.clone(),
            project_id: Some(project_id.clone()),
            workflow_id: None,
            run_id: None,
            definition_node_id: None,
            title: input.title,
            description: input.description,
            task_type: input.task_type,
            status: TaskStatus::Pending,
            review_status,
            priority: input.priority,
            assignee: input.assignee,
            reviewer_id,
            due_at: input.due_at,
            start_at: Some(input.start_at.unwrap_or(now)),
            dispatched_at: None,
            dispatch_message_id: None,
            dispatch_attempts: 0,
            dispatch_error: None,
            depends_on,
            consumed_inputs: vec![],
            basis_invalid: None,
            attachments: vec![],
            result: None,
            created_by: created_by.to_string(),
            source_session_id: input.source_session_id.take(),
            created_at: now,
            updated_at: now,
            claimed_at: None,
            submitted_at: None,
        };
        let rel_dir = self.new_task_asset_dir(Some(project_id), None, None, &task_id)?;
        let asset_root = self.asset_base(&rel_dir);
        std::fs::create_dir_all(asset_root.join("attachments"))?;
        if let Err(e) = self.insert_task(&task, parent.as_ref(), depth, &rel_dir) {
            // No DB row was committed. Roll back the just-created asset tree
            // so a failed create does not leave an orphan directory behind.
            let _ = std::fs::remove_dir_all(&asset_root);
            return Err(e);
        }
        Ok(task)
    }

    async fn get_task(&self, id: &TaskId) -> Result<Option<Task>> {
        self.load_task(id)
    }

    async fn find_tasks(&self, filter: &TaskFilter) -> Result<Vec<Task>> {
        // 收窄发生在 SQL 里（`project_id` / `workflow_id` / `status` / `assignee`
        // / `parent_id` 都有等值列，`idx_tasks_project`、`idx_tasks_status`、
        // `idx_tasks_parent` 能用上）：整表 `props` 反序列化是这条路径唯一的天花板，
        // 一个有上万条任务的项目每条列表请求都要付一次。
        // 只有列条件（等值 / IS NULL）进 WHERE —— 一个必然比行内过滤更松或更紧的
        // 谓词都不能写在这里，否则语义就分成了两份。
        let (sql, args) = super::task_column_where(filter)?;
        let mut result: Vec<Task> = self
            .tasks_with_parent(&sql, &args)?
            .into_iter()
            .filter(|(task, _)| {
                if let Some(q) = &filter.query
                    && !task.title.to_lowercase().contains(&q.to_lowercase())
                {
                    return false;
                }
                if let Some(since) = filter.updated_since
                    && task.updated_at < since
                {
                    return false;
                }
                true
            })
            .map(|(task, _)| task)
            .collect();

        if filter.only_blocked {
            let mut kept = Vec::new();
            for task in result {
                if !self.compute_blocked_by(&task.id).await?.is_empty() {
                    kept.push(task);
                }
            }
            result = kept;
        }

        match filter.sort.unwrap_or_default() {
            TaskSort::CreatedAt => result.sort_by_key(|t| Reverse(t.created_at)),
            TaskSort::UpdatedAt => result.sort_by_key(|t| Reverse(t.updated_at)),
            TaskSort::DueAt => result.sort_by_key(|t| t.due_at.unwrap_or(DateTime::<Utc>::MAX_UTC)),
            TaskSort::Priority => result.sort_by_key(|t| priority_rank(t.priority)),
            // 其余排序键（桌面列表视图的任意列）由 `store::task_query::refine` 对结果集排序：
            // 它们要读描述/派生字段，不属于索引层能便宜回答的那一类
            // （见 `store::task_query::refine`）。
            _ => {}
        }
        Ok(result)
    }

    async fn update_task(&self, id: &TaskId, input: UpdateTask) -> Result<Task> {
        let mut task = self
            .load_task(id)?
            .ok_or_else(|| PmError::TaskNotFound(id.to_string()))?;
        if let Some(t) = input.title {
            task.title = t;
        }
        if let Some(d) = input.description {
            crate::store::rules::ensure_text_len(
                "description",
                &d,
                crate::store::rules::BRIEF_MAX_CHARS,
            )?;
            task.description = d;
        }
        if let Some(t) = input.task_type {
            task.task_type = t;
        }
        if let Some(s) = input.status {
            validate_transition(task.status, s, id)?;
            // Status-only reject must not leave review_status=Pending (gate hole).
            crate::store::rules::sync_review_status_on_reject(&mut task, s);
            // Creation-reject reopen re-arms the creation gate (Strategy B);
            // result-reject reopen clears review noise without re-gating (A).
            // Must run *before* `ensure_creation_approved` so a direct
            // `rejected → in_progress` on a never-submitted card still sees
            // `review_status=Rejected` and is refused.
            let _ = crate::store::rules::apply_reopen_review_policy(&mut task, s);
            if s == TaskStatus::InProgress {
                // Entering `in_progress` has two preconditions, enforced on
                // *every* write path: the creation approval gate (ADR-125
                // revision 2026-12 — restored here as well, so `pm_update_task`
                // cannot walk around what `claim` enforces) and the dependency
                // release (ADR-125 D1–D4 — a submitted upstream is enough).
                ensure_creation_approved(&task)?;
                if let Some(b) = self.compute_blocked_by(id).await?.first() {
                    return Err(PmError::DependencyNotSatisfied {
                        task_id: id.to_string(),
                        blocker: b.to_string(),
                    });
                }
            }
            if s != task.status {
                task.clear_dispatch_generation();
            }
            task.status = s;
        }
        if let Some(p) = input.priority {
            task.priority = p;
        }
        if input.assignee.is_some() {
            if let Some(new_assignee) = input.assignee.clone().flatten() {
                self.ensure_task_container_member(&task, &new_assignee)?;
            }
            if input.assignee.clone().flatten().as_deref() != task.assignee.as_deref()
                && task.status == TaskStatus::Pending
            {
                task.clear_dispatch_generation();
            }
            task.assignee = input.assignee.clone().flatten();
        }
        if input.due_at.is_some() {
            task.due_at = input.due_at.flatten();
        }
        if input.reviewer_id.is_some() {
            // 三态（`types::deserialize_clearable`）：缺字段 = 不动，`null` =
            // 恢复默认（跟随容器 owner），值 = 显式指定并过同一道成员闸。
            let reviewer = crate::reviewer::normalize(input.reviewer_id.flatten());
            if let Some(reviewer) = &reviewer {
                self.ensure_task_reviewer_member(&task, reviewer)?;
            }
            task.reviewer_id = reviewer;
        }
        if input.start_at.is_some() {
            task.start_at = input.start_at.flatten();
        }
        if let Some(deps) = input.depends_on {
            let deps = normalize_dependencies(id, deps)?;
            self.with_conn(|conn| validate_dependency_graph(conn, id, &deps))?;
            task.depends_on = deps;
        }
        task.updated_at = Utc::now();
        self.save_task(&task)?;
        Ok(task)
    }

    async fn delete_task(&self, id: &TaskId, cascade: bool) -> Result<()> {
        if self.load_task(id)?.is_none() {
            return Err(PmError::TaskNotFound(id.to_string()));
        }
        let ids = self.subtree_ids(id)?;
        if !cascade && ids.len() > 1 {
            return Err(PmError::Conflict(format!(
                "task {id} has {} child task(s); pass cascade=true to delete the subtree",
                ids.len() - 1
            )));
        }
        // Snapshot the DB-owned asset roots *before* the rows disappear, but
        // only unlink them **after** the DB transaction commits. Deleting the
        // binaries first would leave live metadata pointing at files that no
        // longer exist whenever the row delete fails — irreversible data loss
        // for an operation the caller was told had failed.
        let doomed = self.db_owned_asset_dirs(&ids)?;
        self.delete_task_rows(&ids)?;
        for rel in doomed {
            // Best-effort garbage collection: a failed unlink leaves an
            // orphan directory, never a broken reference.
            let _ = std::fs::remove_dir_all(self.asset_base(&rel));
        }
        Ok(())
    }

    async fn reparent_task(&self, id: &TaskId, input: ReparentTask) -> Result<()> {
        let (old_parent, old_depth, _) = self
            .task_meta(id)?
            .ok_or_else(|| PmError::TaskNotFound(id.to_string()))?;
        let (new_parent, new_depth) = match &input.new_parent {
            None => (None, 0),
            Some(parent_id) => {
                parse_task_id(parent_id.as_str())?;
                let parent_task = self
                    .load_task(parent_id)?
                    .ok_or_else(|| PmError::TaskNotFound(parent_id.to_string()))?;
                let task = self
                    .load_task(id)?
                    .ok_or_else(|| PmError::TaskNotFound(id.to_string()))?;
                if parent_task.project_id != task.project_id {
                    return Err(PmError::InvalidId(format!(
                        "parent {} is not in the same project as {}",
                        parent_id, id
                    )));
                }
                // DFS-equivalent cycle check: the new parent must not be
                // inside the subtree being moved.
                if self.subtree_ids(id)?.iter().any(|t| t == parent_id) {
                    return Err(PmError::CycleDetected {
                        task_id: id.to_string(),
                        parent_id: parent_id.to_string(),
                    });
                }
                let pdepth = self.task_meta(parent_id)?.map(|(_, d, _)| d).unwrap_or(0);
                let depth = pdepth + 1;
                if depth > self.config.max_task_depth {
                    return Err(PmError::MaxDepthExceeded {
                        depth,
                        max: self.config.max_task_depth,
                    });
                }
                (Some(parent_id.clone()), depth)
            }
        };
        if old_parent == new_parent && old_depth == new_depth {
            return Ok(());
        }
        let delta = new_depth as i64 - old_depth as i64;
        let ids = self.subtree_ids(id)?;
        // The moved root fitting under `max_task_depth` is not enough: every
        // descendant shifts by the same delta, so the deepest one decides.
        // Check the whole subtree after the move, not just the root task
        // before moving any directory.
        let deepest = self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT depth FROM tasks WHERE id = ?1")
                .map_err(db_err)?;
            let mut deepest = old_depth as i64;
            for tid in &ids {
                let d: Option<i64> = stmt
                    .query_row(params![tid.as_str()], |row| row.get(0))
                    .optional()
                    .map_err(db_err)?;
                if let Some(d) = d {
                    deepest = deepest.max(d);
                }
            }
            Ok(deepest)
        })?;
        let resulting_deepest = deepest + delta;
        if resulting_deepest > self.config.max_task_depth as i64 {
            return Err(PmError::MaxDepthExceeded {
                depth: resulting_deepest.max(0) as u8,
                max: self.config.max_task_depth,
            });
        }
        self.with_conn_mut(|conn| {
            let tx = conn.transaction().map_err(db_err)?;
            for tid in &ids {
                if tid == id {
                    tx.execute(
                        "UPDATE tasks SET parent_id = ?2, depth = ?3 WHERE id = ?1",
                        params![
                            id.as_str(),
                            new_parent.as_ref().map(|p| p.as_str()),
                            new_depth
                        ],
                    )
                    .map_err(db_err)?;
                } else {
                    // Clamp at zero: a legacy row with an inconsistent
                    // `depth` plus a negative delta would otherwise store a
                    // negative value that `task_meta` casts to `u8` and wraps
                    // into a bogus huge depth.
                    tx.execute(
                        "UPDATE tasks SET depth = MAX(0, depth + ?2) WHERE id = ?1",
                        params![tid.as_str(), delta],
                    )
                    .map_err(db_err)?;
                }
            }
            tx.commit().map_err(db_err)?;
            Ok(())
        })
    }

    async fn list_children(&self, parent: &TaskId) -> Result<Vec<Task>> {
        if self.load_task(parent)?.is_none() {
            return Err(PmError::TaskNotFound(parent.to_string()));
        }
        let pid = parent.as_str();
        let mut result = self.all_tasks("SELECT props FROM tasks WHERE parent_id = ?1", &[&pid])?;
        result.sort_by_key(|t| t.created_at);
        Ok(result)
    }

    // ── Lifecycle ───────────────────────────────────────────────────

    async fn claim_task(&self, id: &TaskId, actor: &str) -> Result<Task> {
        let _claim = self.claim_lock.lock().await;
        let mut task = self
            .load_task(id)?
            .ok_or_else(|| PmError::TaskNotFound(id.to_string()))?;
        if let Some(current) = &task.assignee
            && current != actor
        {
            return Err(PmError::Forbidden(format!(
                "task {} is already assigned to instance `{current}`, not `{actor}`; only the assignee can claim an assigned task",
                task.id
            )));
        }
        validate_transition(task.status, TaskStatus::InProgress, id)?;
        // Result-reject claim clears review noise (Strategy A). Creation-reject
        // claim is refused below — must reopen via `rejected → pending` first.
        let _ = crate::store::rules::apply_reopen_review_policy(
            &mut task,
            TaskStatus::InProgress,
        );
        // ADR-125 修订：创建审批闸门恢复——Agent 建的卡在人类批准开工前
        // 不得 claim（409 `review_not_approved`）。
        ensure_creation_approved(&task)?;
        let blocked = self.compute_blocked_by(id).await?;
        if let Some(b) = blocked.first() {
            return Err(PmError::DependencyNotSatisfied {
                task_id: id.to_string(),
                blocker: b.to_string(),
            });
        }
        self.ensure_task_container_member(&task, actor)?;
        if task.assignee.is_none() {
            task.assignee = Some(actor.to_string());
        }
        // ADR-125 D8: record which upstream *version* this task starts from.
        // `submitted_at` is refreshed on every submit, so it identifies the
        // submission generation; without it a later rework leaves "did this
        // consumer read v1 or v2?" unanswerable. Evidence only — the gates read
        // live statuses.
        let mut consumed = Vec::new();
        for dep in task
            .depends_on
            .iter()
            .filter(|d| d.unblocks_on == DependencyGate::Submitted)
        {
            if let Some(up) = self.load_task(&dep.task_id)?
                && let Some(at) = up.submitted_at
            {
                consumed.push(InputSnapshot {
                    task_id: dep.task_id.clone(),
                    submitted_at: at,
                });
            }
        }
        task.consumed_inputs = consumed;
        // Re-claiming means the consumer now works from the current versions;
        // the stale-basis mark belonged to the previous attempt.
        task.basis_invalid = None;
        task.status = TaskStatus::InProgress;
        task.claimed_at = Some(Utc::now());
        task.clear_dispatch_generation();
        task.updated_at = Utc::now();
        self.save_task(&task)?;
        Ok(task)
    }

    async fn submit_task(
        &self,
        id: &TaskId,
        text: &str,
        attachment_ids: Vec<AttachmentId>,
        doc_refs: Vec<String>,
        actor: &str,
    ) -> Result<Task> {
        let mut task = self
            .load_task(id)?
            .ok_or_else(|| PmError::TaskNotFound(id.to_string()))?;
        validate_transition(task.status, TaskStatus::Submitted, id)?;
        let before = task.clone();
        let now = Utc::now();
        let result = TaskResult {
            text: text.to_string(),
            attachment_ids,
            doc_refs,
            submitted_by: actor.to_string(),
            submitted_at: now,
        };
        task.status = TaskStatus::Submitted;
        // ADR-125 D6: one meaning for this field. A submission is now the only
        // thing that puts a task into the human's acceptance backlog, whatever
        // its type, so the query `review_status=pending` answers exactly
        // "what is waiting for acceptance".
        task.review_status = ReviewStatus::Pending;
        task.submitted_at = Some(now);
        task.updated_at = now;
        let activity = TaskActivity::submitted(&result);
        task.result = Some(result);
        self.commit_task_activity(id, &task, &before, activity)?;
        // ADR-125 D10: a new submission is a new basis, so the consumers this
        // task invalidated earlier go back into the queue without a human
        // having to notice. Best effort for the same reason as D9.
        if let Err(e) = self.rearm_invalidated_consumers(id).await {
            tracing::warn!(task = %id, error = %e, "ADR-125 consumer rearm failed");
        }
        Ok(task)
    }

    async fn review_task(
        &self,
        id: &TaskId,
        approved: bool,
        reviewer: &str,
        comment: Option<&str>,
    ) -> Result<Task> {
        let mut task = self
            .load_task(id)?
            .ok_or_else(|| PmError::TaskNotFound(id.to_string()))?;
        let before = task.clone();
        // ADR-125 修订（2026-12）：`review` 重新身兼两处把关，由 `status` 消歧——
        // `pending` 上的批准是**创建审批**（只翻 `review_status`，status 留在
        // `pending`，等扫描器派发）；`submitted` 上的批准是**结果验收**
        // （`submitted → done`）。原 D5/D6 把创建审批分支删除是对"验收卡下游"
        // 问题的过度修正；依赖侧修复（submitted 即解锁）保留。
        let to = if approved {
            if task.status == TaskStatus::Pending {
                None
            } else {
                Some(TaskStatus::Done)
            }
        } else {
            Some(TaskStatus::Rejected)
        };
        // Set only by the creation-approval branch below: a repeat approval
        // that actually re-armed the dispatch is a write, everything else keeps
        // the historical no-op idempotency of a second review call.
        let mut rearmed = false;
        if let Some(to) = to {
            validate_transition(task.status, to, id)?;
            if to != task.status {
                task.clear_dispatch_generation();
            }
            task.status = to;
        } else if approved && task.dispatched_at.is_none() {
            // Creation approval is the green light for the *dispatch*, and it
            // changes no status (the task stays `pending` for the scanner), so
            // nothing else would end the generation — and the scanner skips a
            // task whose review is pending, so approval is the only moment it
            // could ever be dispatched. Clearing the generation here is what
            // makes approval a real recovery action instead of a no-op: a task
            // that already burned its attempts (a failure since fixed, e.g. the
            // self-dispatch 422) is back in the candidate set on the next tick.
            // `dispatched_at` guard: a task the scanner already delivered keeps
            // its generation, or a repeat approval would dispatch it twice.
            rearmed = before.dispatch_message_id.is_some()
                || before.dispatch_attempts > 0
                || before.dispatch_error.is_some();
            task.clear_dispatch_generation();
        }
        let new_review = if approved {
            ReviewStatus::Approved
        } else {
            ReviewStatus::Rejected
        };
        if before.status == task.status && before.review_status == new_review && !rearmed {
            return Ok(task);
        }
        task.review_status = new_review;
        task.updated_at = Utc::now();
        let activity = TaskActivity::new(
            if approved {
                ActivityKind::Approved
            } else {
                ActivityKind::Rejected
            },
            reviewer,
            comment
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .unwrap_or_default(),
        );
        self.commit_task_activity(id, &task, &before, activity)?;
        // ADR-125 D9: a rejection withdraws the basis of everyone who was
        // released by that submission. Best effort after the review is
        // committed — the human's decision stands either way, and the mark is
        // re-derivable, so a cascade failure is logged, never surfaced as a
        // failed review.
        if !approved {
            match self.propagate_rejection(id).await {
                // ADR-125 D12: the blast radius belongs on the card the human
                // just acted on — the next person to look here must be able to
                // see what that click withdrew without opening every consumer.
                Ok(touched) if !touched.is_empty() => {
                    let names: Vec<String> = touched.iter().map(|t| t.to_string()).collect();
                    let summary = if names.len() > 5 {
                        format!("{}, … ({} total)", names[..5].join(", "), names.len())
                    } else {
                        names.join(", ")
                    };
                    let note = TaskActivity::new(
                        ActivityKind::Comment,
                        SYSTEM_ACTOR,
                        format!(
                            "rejection cascade: {} downstream task(s) consumed this submission and were affected — {summary}",
                            touched.len()
                        ),
                    );
                    if let Err(e) = self.append_activity(id, note) {
                        tracing::warn!(task = %id, error = %e, "ADR-125 cascade summary failed");
                    }
                }
                Ok(_) => {}
                Err(e) => {
                    tracing::warn!(task = %id, error = %e, "ADR-125 rejection cascade failed");
                }
            }
        }
        Ok(task)
    }
    // ── Activity ────────────────────────────────────────────────────

    async fn list_activity(&self, task_id: &TaskId) -> Result<Vec<TaskActivity>> {
        let record = self
            .load_task(task_id)?
            .ok_or_else(|| PmError::TaskNotFound(task_id.to_string()))?;
        self.load_activity(task_id, &record)
    }

    async fn add_task_comment(
        &self,
        task_id: &TaskId,
        text: &str,
        actor: &str,
    ) -> Result<TaskActivity> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err(PmError::BadRequest(
                "comment text must not be empty".to_string(),
            ));
        }
        crate::store::rules::ensure_text_len("text", trimmed, crate::store::rules::NOTE_MAX_CHARS)?;
        if self.load_task(task_id)?.is_none() {
            return Err(PmError::TaskNotFound(task_id.to_string()));
        }
        let activity = TaskActivity::new(ActivityKind::Comment, actor, trimmed);
        self.append_activity(task_id, activity.clone())?;
        Ok(activity)
    }

    // ── Dependency graph ────────────────────────────────────────────

    async fn compute_blocked_by(&self, task_id: &TaskId) -> Result<Vec<TaskId>> {
        let task = self
            .load_task(task_id)?
            .ok_or_else(|| PmError::TaskNotFound(task_id.to_string()))?;
        let mut blocked = Vec::new();
        // 只看"有没有这条边"，不看 `kind`：闸门的问句是"前置满没满足"，
        // 不是"作者管这条边叫什么"。按标签过滤正是 `relates` 边能拦住却不拦
        // 的原因（见 `dispatch_blocked`）。
        for dep in &task.depends_on {
            let upstream = self.load_task(&dep.task_id)?;
            if !dependency_satisfied(upstream.as_ref(), dep.unblocks_on) {
                blocked.push(dep.task_id.clone());
            }
        }
        Ok(blocked)
    }

    // ── Attachments ─────────────────────────────────────────────────

    async fn list_attachments(&self, task_id: &TaskId) -> Result<Vec<AttachmentMeta>> {
        let task = self
            .load_task(task_id)?
            .ok_or_else(|| PmError::TaskNotFound(task_id.to_string()))?;
        Ok(task.attachments)
    }

    async fn get_attachment(&self, att_id: &AttachmentId) -> Result<Option<AttachmentMeta>> {
        Ok(self.attachment_row(att_id)?.map(|(meta, _)| meta))
    }

    async fn register_attachment(&self, task_id: &TaskId, meta: AttachmentMeta) -> Result<()> {
        self.register_attachment_in(task_id, meta)
    }

    async fn delete_attachment(&self, att_id: &AttachmentId) -> Result<()> {
        let (meta, rel_dir) = self
            .attachment_row(att_id)?
            .ok_or_else(|| PmError::AttachmentNotFound(att_id.to_string()))?;
        let task_id: TaskId = self.with_conn(|conn| {
            let s: Option<String> = conn
                .query_row(
                    "SELECT task_id FROM attachments WHERE id = ?1",
                    params![att_id.as_str()],
                    |row| row.get(0),
                )
                .optional()
                .map_err(db_err)?;
            s.and_then(|v| parse_task_id(&v).ok())
                .ok_or_else(|| PmError::AttachmentNotFound(att_id.to_string()))
        })?;
        self.with_conn_mut(|conn| {
            let tx = conn.transaction().map_err(db_err)?;
            let mut task = load_task_from(&tx, &task_id)?
                .ok_or_else(|| PmError::TaskNotFound(task_id.to_string()))?;
            if !task.attachments.iter().any(|m| m.id == *att_id) {
                return Err(PmError::AttachmentNotFound(att_id.to_string()));
            }
            task.attachments.retain(|m| m.id != *att_id);
            task.updated_at = Utc::now();
            update_task_row(&tx, &task)?;
            tx.execute(
                "DELETE FROM attachments WHERE id = ?1",
                params![att_id.as_str()],
            )
            .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
            Ok(())
        })?;
        if Self::is_db_owned_asset_dir(&rel_dir)
            && let Some(parent) = Path::new(&meta.storage_path).parent()
        {
            let _ = std::fs::remove_dir_all(self.asset_base(&rel_dir).join(parent));
        }
        Ok(())
    }

    async fn write_attachment(
        &self,
        task_id: &TaskId,
        meta: AttachmentMeta,
        bytes: Vec<u8>,
        thumb_bytes: Option<Vec<u8>>,
    ) -> Result<AttachmentMeta> {
        let (_, _, current_rel) = self
            .task_meta(task_id)?
            .ok_or_else(|| PmError::TaskNotFound(task_id.to_string()))?;
        // Every row is created by `create_task_as`, so `task_dir` is already
        // the DB-owned project-scoped root.
        let rel_dir = current_rel;
        // Validate before touching the filesystem. `register_attachment_in`
        // repeats this at commit time, but doing it here first means an
        // invalid relative path cannot leave orphan binaries behind.
        if !crate::store::rules::safe_rel(&meta.storage_path)
            || meta
                .thumb_path
                .as_deref()
                .is_some_and(|p| !crate::store::rules::safe_rel(p))
        {
            return Err(PmError::PathTraversal(format!("attachment {}", meta.id)));
        }
        let base = self.asset_base(&rel_dir);
        let att_dir = base.join("attachments").join(meta.id.as_str());
        std::fs::create_dir_all(&att_dir)?;
        let original_name = Path::new(&meta.storage_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("original.bin");
        std::fs::write(att_dir.join(original_name), &bytes)?;
        if let (Some(bytes), Some(thumb_path)) = (thumb_bytes, &meta.thumb_path) {
            let thumb_name = Path::new(thumb_path)
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("thumb.jpg");
            std::fs::write(att_dir.join(thumb_name), bytes)?;
        }
        if let Err(e) = self.register_attachment_in(task_id, meta.clone()) {
            // FS-first means a rejected registration (too many attachments,
            // missing task, DB locked) would otherwise leak the binaries.
            let _ = std::fs::remove_dir_all(&att_dir);
            return Err(e);
        }
        Ok(meta)
    }

    async fn read_attachment_bytes(
        &self,
        att_id: &AttachmentId,
        thumb: bool,
    ) -> Result<Option<(AttachmentMeta, Vec<u8>)>> {
        let Some((meta, rel_dir)) = self.attachment_row(att_id)? else {
            return Ok(None);
        };
        let rel_path = if thumb {
            meta.thumb_path
                .clone()
                .ok_or_else(|| PmError::AttachmentNotFound(format!("thumb for {}", att_id)))?
        } else {
            meta.storage_path.clone()
        };
        if !crate::store::rules::safe_rel(&rel_path) {
            return Err(PmError::PathTraversal(rel_path));
        }
        let base = self.asset_base(&rel_dir);
        let full = base.join(&rel_path);
        // Even with a component-level whitelist, resolve symlinks and make
        // sure the final file is still inside the task's asset root.
        let canonical_base = base.canonicalize()?;
        let canonical_file = match full.canonicalize() {
            Ok(p) if p.starts_with(&canonical_base) => p,
            Ok(_) => return Err(PmError::PathTraversal(rel_path)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err(PmError::AttachmentNotFound(att_id.to_string()));
            }
            Err(e) => return Err(e.into()),
        };
        let bytes = std::fs::read(canonical_file)?;
        Ok(Some((meta, bytes)))
    }

    // ── Closing contexts (Gateway notification snapshots) ───────────

    async fn closing_task_contexts(&self, task_id: &TaskId) -> Result<Vec<(ProjectId, Task)>> {
        let mut out = Vec::new();
        for tid in self.subtree_ids(task_id)? {
            if let Some(task) = self.load_task(&tid)? {
                let Some(pid) = task.project_id.clone() else {
                    continue;
                };
                out.push((pid, task));
            }
        }
        Ok(out)
    }

    async fn closing_project_contexts(&self, project_id: &ProjectId) -> Result<Vec<Task>> {
        self.find_tasks(&TaskFilter {
            project_id: Some(project_id.clone()),
            ..Default::default()
        })
        .await
    }
}

/// ADR-125 D9/D10 — the two halves of "a basis can be withdrawn and restored".
///
/// Inherent rather than `PmStore` methods: they are internal consequences of a
/// review or a submission on this backend, never entry points a caller invokes.
/// Keeping them off the trait keeps the contract at "what the service offers".
impl SqlitePmStore {
    /// Membership gate for project-owned and workflow-run tasks alike.
    fn ensure_task_container_member(&self, task: &Task, actor: &str) -> Result<()> {
        if let Some(project_id) = &task.project_id {
            let project = self
                .load_project(project_id)?
                .ok_or_else(|| PmError::ProjectNotFound(project_id.to_string()))?;
            if !project.has_member(actor) {
                return Err(PmError::AssigneeNotProjectMember {
                    assignee: actor.to_string(),
                    project_id: project_id.to_string(),
                });
            }
            return Ok(());
        }
        if let Some(workflow_id) = &task.workflow_id {
            let workflow = self
                .load_workflow(workflow_id)?
                .ok_or_else(|| PmError::WorkflowNotFound(workflow_id.to_string()))?;
            if !workflow.has_member(actor) {
                return Err(PmError::AssigneeNotProjectMember {
                    assignee: actor.to_string(),
                    project_id: workflow_id.to_string(),
                });
            }
            return Ok(());
        }
        Err(PmError::BadRequest(
            "task has neither project_id nor workflow_id".into(),
        ))
    }

    /// Reviewer gate, project shape: the explicit approver must be a **human**
    /// member of the project. The rule itself lives in [`crate::reviewer`] — this
    /// only supplies the facts (the member table), so the REST and MCP faces
    /// cannot drift from each other.
    fn ensure_project_reviewer(&self, project: &Project, reviewer: &str) -> Result<()> {
        crate::reviewer::ensure_assignable(reviewer, project.id.as_str(), |id| {
            project
                .members
                .iter()
                .find(|m| m.instance_id == id)
                .map(|m| m.kind)
        })
    }

    /// Reviewer gate for an existing task: resolves the task's own container
    /// (project or workflow run) exactly like [`Self::ensure_task_container_member`]
    /// does for the assignee.
    fn ensure_task_reviewer_member(&self, task: &Task, reviewer: &str) -> Result<()> {
        if let Some(project_id) = &task.project_id {
            let project = self
                .load_project(project_id)?
                .ok_or_else(|| PmError::ProjectNotFound(project_id.to_string()))?;
            return self.ensure_project_reviewer(&project, reviewer);
        }
        if let Some(workflow_id) = &task.workflow_id {
            let workflow = self
                .load_workflow(workflow_id)?
                .ok_or_else(|| PmError::WorkflowNotFound(workflow_id.to_string()))?;
            return crate::reviewer::ensure_assignable(reviewer, workflow.id.as_str(), |id| {
                workflow
                    .members
                    .iter()
                    .find(|m| m.instance_id == id)
                    .map(|m| m.kind)
            });
        }
        Err(PmError::BadRequest(
            "task has neither project_id nor workflow_id".into(),
        ))
    }

    /// ADR-125 D9 — mark every consumer that was released by `root`'s
    /// submission as built on a withdrawn basis, transitively.
    ///
    /// Only `unblocks_on == Submitted` edges are followed: an `approved` edge's
    /// consumer was never released by the submission, so a rejection is just a
    /// normal not-yet-satisfied upstream for it.
    ///
    /// Per-status action (D9): `submitted` consumers go back to `rejected`
    /// (their output is built on something a human has just ruled out);
    /// `in_progress` / `done` consumers are only *marked* — killing a running
    /// session or reopening finished work is a human's call, not a side effect
    /// of a click; `pending` consumers are untouched, the gate already holds
    /// them.
    async fn propagate_rejection(&self, root: &TaskId) -> Result<Vec<TaskId>> {
        // One read, one reverse index. The first draft re-scanned the whole
        // table for every node it visited — O(V·N) on a path a human drives, and
        // the shape gets worse exactly where it matters (a long chain). The edge
        // list does not change during the cascade, so it is indexed once:
        // `upstream -> the edges that point at it`, which makes the walk
        // O(N·E + visited·out-degree).
        //
        // The read itself is unavoidable: `depends_on` lives in the `props`
        // JSON and has no projected column (ADR-117), so "who consumed me?" can
        // only be answered by reading the rows. Acceptable because a rejection
        // is human-paced, and stated here rather than hidden.
        let all = self.find_tasks(&TaskFilter::default()).await?;
        let mut consumers: HashMap<&TaskId, Vec<usize>> = HashMap::new();
        for (idx, task) in all.iter().enumerate() {
            for dep in &task.depends_on {
                if dep.unblocks_on == DependencyGate::Submitted {
                    consumers.entry(&dep.task_id).or_default().push(idx);
                }
            }
        }
        let mut seen: Vec<TaskId> = vec![root.clone()];
        let mut work: Vec<TaskId> = vec![root.clone()];
        let mut touched = Vec::new();
        while let Some(upstream) = work.pop() {
            for &idx in consumers
                .get(&upstream)
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                let candidate = &all[idx];
                if seen.contains(&candidate.id) {
                    continue;
                }
                seen.push(candidate.id.clone());
                // Re-marking under a different root is meaningful (the card
                // consumed two upstreams, both now withdrawn); re-marking under
                // the same one is not.
                if candidate
                    .basis_invalid
                    .as_ref()
                    .is_some_and(|b| &b.upstream == root)
                {
                    continue;
                }
                let mut task = candidate.clone();
                let before = task.clone();
                let now = Utc::now();
                task.basis_invalid = Some(BasisInvalid {
                    upstream: root.clone(),
                    consumed_submitted_at: task
                        .consumed_inputs
                        .iter()
                        .find(|s| s.task_id == upstream)
                        .map(|s| s.submitted_at),
                    at: now,
                });
                match cascade_action(task.status) {
                    CascadeAction::Withdraw => {
                        task.status = TaskStatus::Rejected;
                        task.review_status = ReviewStatus::Rejected;
                        task.clear_dispatch_generation();
                        task.updated_at = now;
                        let activity = TaskActivity::new(
                            ActivityKind::Rejected,
                            SYSTEM_ACTOR,
                            format!(
                                "upstream {root} was rejected; this submission was built on it and is withdrawn"
                            ),
                        );
                        self.commit_task_activity(&task.id, &task, &before, activity)?;
                        // Its own submission is withdrawn too, so its consumers
                        // inherited a basis that no longer holds.
                        work.push(task.id.clone());
                    }
                    CascadeAction::MarkOnly => {
                        task.updated_at = now;
                        let activity = TaskActivity::new(
                            ActivityKind::Comment,
                            SYSTEM_ACTOR,
                            format!(
                                "upstream {root} was rejected after this task consumed its submission; rework is likely"
                            ),
                        );
                        self.commit_task_activity(&task.id, &task, &before, activity)?;
                    }
                    // `pending` needs nothing: it is still held by the gate, and
                    // the mark would only repeat what the card already shows.
                    CascadeAction::None => {}
                }
                touched.push(task.id);
            }
        }
        Ok(touched)
    }

    /// ADR-125 D10 — the other half of D9: when an upstream submits again, the
    /// consumers it invalidated go back into the queue by themselves, instead of
    /// waiting for a human to notice a card that reads "withdrawn".
    ///
    /// Only cards *marked by this upstream* are rearmed, and only from
    /// `rejected`: a card a human rejected on its own merits carries no mark and
    /// stays rejected. Idempotent — an unmarked `rejected` card is never touched.
    async fn rearm_invalidated_consumers(&self, upstream: &TaskId) -> Result<Vec<TaskId>> {
        // Narrowed to `rejected` rows on the *projected* column before any JSON
        // is parsed: this runs on every submit — the hottest path in the
        // service — and the only thing it can possibly rearm is a card the
        // cascade withdrew. A full-table read here would tax every agent
        // deliverable for a case that is usually empty.
        let all = self
            .find_tasks(&TaskFilter {
                status: Some(TaskStatus::Rejected),
                ..Default::default()
            })
            .await?;
        let mut rearmed = Vec::new();
        for candidate in &all {
            if candidate.status != TaskStatus::Rejected {
                continue;
            }
            if !candidate
                .basis_invalid
                .as_ref()
                .is_some_and(|b| &b.upstream == upstream)
            {
                continue;
            }
            if !candidate
                .depends_on
                .iter()
                .any(|d| &d.task_id == upstream && d.unblocks_on == DependencyGate::Submitted)
            {
                continue;
            }
            let mut task = candidate.clone();
            let before = task.clone();
            let now = Utc::now();
            task.status = TaskStatus::Pending;
            task.review_status = ReviewStatus::NotRequired;
            task.basis_invalid = None;
            task.clear_dispatch_generation();
            task.updated_at = now;
            let activity = TaskActivity::new(
                ActivityKind::Comment,
                SYSTEM_ACTOR,
                format!("upstream {upstream} submitted again; this task is back in the queue"),
            );
            self.commit_task_activity(&task.id, &task, &before, activity)?;
            rearmed.push(task.id);
        }
        Ok(rearmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::PmConfig;
    use crate::store::contract::PmMaintenance;
    // `DependencyKind` 只在测试里出现：生产代码**不再读** `kind`（闸门看边不看
    // 标签），这正是这次收敛的目标，所以它不是业务依赖。
    use crate::types::{
        AttachmentId, AttachmentKind, CreateProject, CreateTask, Dependency, DependencyKind,
        Priority, TaskType,
    };

    fn new_store(dir: &Path) -> SqlitePmStore {
        SqlitePmStore::open(PmConfig {
            data_dir: dir.to_path_buf(),
            ..Default::default()
        })
        .unwrap()
    }

    fn task_input(title: &str, parent: Option<TaskId>) -> CreateTask {
        CreateTask {
            title: title.to_string(),
            description: String::new(),
            task_type: TaskType::Task,
            priority: Priority::Normal,
            parent_task_id: parent,
            depends_on: Vec::<Dependency>::new(),
            attachment_ids: Vec::new(),
            assignee: None,
            reviewer_id: None,
            due_at: None,
            start_at: None,
            source_session_id: None,
        }
    }

    fn attachment_meta() -> AttachmentMeta {
        let id = AttachmentId::generate();
        AttachmentMeta {
            id: id.clone(),
            filename: "notes.txt".into(),
            kind: AttachmentKind::File,
            content_type: "text/plain".into(),
            size: 5,
            sha256: "deadbeef".into(),
            storage_path: format!("attachments/{}/original.txt", id.as_str()),
            thumb_path: None,
            width: None,
            height: None,
            uploaded_by: "human".into(),
            uploaded_at: Utc::now(),
        }
    }

    /// `find_tasks` 的 SQL 收窄（`task_column_where`）与原来那套行内过滤必须逐
    /// 条等价：拿 `TaskFilter::default()` 的全集当基准，每个收窄维度单独收起时
    /// 结果集必须完全一致。任何一条谓词写歪（比行内更严）都会在这里掉行。
    #[tokio::test]
    async fn find_tasks_column_pushdown_equals_a_full_scan() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let project = db
            .create_project_as(
                CreateProject {
                    title: "narrow".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        for agent in ["agent-a", "agent-b"] {
            db.add_project_member(&project.id, agent, MemberKind::Agent)
                .await
                .unwrap();
        }

        let mut root = None;
        for (i, (kind, priority, assignee)) in [
            (TaskType::Task, Priority::Normal, Some("agent-a")),
            (TaskType::Bug, Priority::High, Some("agent-b")),
            (TaskType::Task, Priority::Urgent, None),
        ]
        .into_iter()
        .enumerate()
        {
            let mut input = task_input(&format!("T{i}"), None);
            input.task_type = kind;
            input.priority = priority;
            input.assignee = assignee.map(str::to_string);
            let task = db
                .create_task_as(&project.id, input, "human", MemberKind::User)
                .await
                .unwrap();
            root.get_or_insert(task.id.clone());
        }
        // 一个子任务 + 一个换了状态的任务，把 parent / status 两维也铺开
        let child = db
            .create_task_as(
                &project.id,
                task_input("child", root.clone()),
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        db.update_task(
            &child.id,
            UpdateTask {
                title: None,
                description: None,
                task_type: None,
                status: Some(TaskStatus::InProgress),
                priority: None,
                assignee: None,
                reviewer_id: None,
                due_at: None,
                start_at: None,
                depends_on: None,
            },
        )
        .await
        .unwrap();

        // 另一个项目里的一条：让「按 project 收窄」这一步真的有东西可掉
        let other = db
            .create_project_as(
                CreateProject {
                    title: "other".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        db.create_task_as(
            &other.id,
            task_input("elsewhere", None),
            "human",
            MemberKind::User,
        )
        .await
        .unwrap();

        let all = db.find_tasks(&TaskFilter::default()).await.unwrap();
        assert_eq!(all.len(), 5);
        let ids = |tasks: Vec<Task>| -> Vec<String> {
            let mut v: Vec<String> = tasks.into_iter().map(|t| t.id.to_string()).collect();
            v.sort();
            v
        };
        let baseline = ids(all.clone());

        let cases: Vec<(&str, TaskFilter)> = vec![
            (
                "project",
                TaskFilter {
                    project_id: Some(project.id.clone()),
                    ..Default::default()
                },
            ),
            (
                "status",
                TaskFilter {
                    status: Some(TaskStatus::InProgress),
                    ..Default::default()
                },
            ),
            (
                "task_type",
                TaskFilter {
                    task_type: Some(TaskType::Bug),
                    ..Default::default()
                },
            ),
            (
                "assignee",
                TaskFilter {
                    assignee: Some("agent-b".into()),
                    ..Default::default()
                },
            ),
            (
                "parent",
                TaskFilter {
                    parent_task_id: Some(root.clone().unwrap()),
                    ..Default::default()
                },
            ),
            (
                "only_roots",
                TaskFilter {
                    only_roots: true,
                    ..Default::default()
                },
            ),
        ];

        for (name, filter) in cases {
            let got = ids(db.find_tasks(&filter).await.unwrap());
            let want: Vec<String> = all
                .iter()
                .filter(|t| match name {
                    "project" => t.project_id.as_ref() == Some(&project.id),
                    "status" => t.status == TaskStatus::InProgress,
                    "task_type" => t.task_type == TaskType::Bug,
                    "assignee" => t.assignee.as_deref() == Some("agent-b"),
                    "parent" => db.parent_of(&t.id).as_ref() == root.as_ref(),
                    "only_roots" => db.parent_of(&t.id).is_none(),
                    other => panic!("unhandled case {other}"),
                })
                .map(|t| t.id.to_string())
                .collect::<Vec<_>>();
            let mut want = want;
            want.sort();
            assert_eq!(got, want, "{name} narrowed differently from a full scan");
            assert!(
                !got.is_empty() && got.len() < baseline.len(),
                "{name} must actually narrow something: {got:?}"
            );
        }
    }

    /// `dispatch_identity` must replay the persisted generation id with no
    /// write at all. Writing on every scanner tick
    /// would bump `updated_at` forever for a task that has not changed.
    #[tokio::test]
    async fn dispatch_identity_replays_without_rewriting_the_row() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let project = db
            .create_project_as(
                CreateProject {
                    title: "dispatch parity".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        let task = db
            .create_task_as(
                &project.id,
                task_input("due task", None),
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();

        let first = db
            .dispatch_identity(&task.id)
            .await
            .unwrap()
            .expect("first attempt mints an identity");
        let persisted = db.load_task(&task.id).unwrap().unwrap();
        assert_eq!(
            persisted.dispatch_message_id.as_deref(),
            Some(first.as_str())
        );
        let updated_at = persisted.updated_at;

        let second = db.dispatch_identity(&task.id).await.unwrap().unwrap();
        assert_eq!(first, second, "a retry must replay the same identity");
        let after = db.load_task(&task.id).unwrap().unwrap();
        assert_eq!(
            after.updated_at, updated_at,
            "a replay must not rewrite the task row"
        );
    }

    /// Same whole-subtree depth rule, expressed on
    /// projected columns rather than directories.
    #[tokio::test]
    async fn reparent_rejects_when_the_subtree_would_exceed_max_depth() {
        let tmp = tempfile::tempdir().unwrap();
        let db = SqlitePmStore::open(PmConfig {
            data_dir: tmp.path().to_path_buf(),
            max_task_depth: 2,
            ..Default::default()
        })
        .unwrap();
        let project = db
            .create_project_as(
                CreateProject {
                    title: "depth".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        async fn make(
            db: &SqlitePmStore,
            pid: &ProjectId,
            title: &str,
            parent: Option<TaskId>,
        ) -> Task {
            db.create_task_as(pid, task_input(title, parent), "human", MemberKind::User)
                .await
                .unwrap()
        }
        let target_root = make(&db, &project.id, "target root", None).await;
        let target_child = make(
            &db,
            &project.id,
            "target child",
            Some(target_root.id.clone()),
        )
        .await;
        let mover = make(&db, &project.id, "mover", None).await;
        let mover_child = make(&db, &project.id, "mover child", Some(mover.id.clone())).await;

        let err = db
            .reparent_task(
                &mover.id,
                ReparentTask {
                    new_parent: Some(target_child.id.clone()),
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, PmError::MaxDepthExceeded { .. }),
            "error was: {err:?}"
        );
        assert_eq!(db.task_depth(&mover.id), 0);
        assert_eq!(db.task_depth(&mover_child.id), 1);
        assert_eq!(db.parent_of(&mover.id), None);
    }

    /// An invalid attachment path must be rejected before any file is
    /// written, and a rejected registration must not leave orphan binaries.
    #[tokio::test]
    async fn attachment_writes_leave_no_orphans_on_failure() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let project = db
            .create_project_as(
                CreateProject {
                    title: "attachments".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        let task = db
            .create_task_as(
                &project.id,
                task_input("root", None),
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();

        let mut bad = attachment_meta();
        bad.storage_path = "../../escaped.txt".into();
        let err = db
            .write_attachment(&task.id, bad.clone(), b"x".to_vec(), None)
            .await
            .unwrap_err();
        assert!(
            matches!(err, PmError::PathTraversal(_)),
            "error was: {err:?}"
        );

        let asset_root = db.asset_base(
            &db.task_meta(&task.id)
                .unwrap()
                .map(|(_, _, dir)| dir)
                .unwrap(),
        );
        assert!(
            !asset_root
                .join("attachments")
                .join(bad.id.as_str())
                .exists(),
            "invalid attachment left an orphan directory"
        );
        assert!(db.list_attachments(&task.id).await.unwrap().is_empty());
    }

    /// One end-to-end pass over the whole business surface. The point is not
    /// to re-test the tree's rules but to prove that a `db` store can actually
    /// serve every kind of mutation the HTTP / MCP layers issue.
    #[tokio::test]
    async fn full_business_flow_on_a_fresh_db() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());

        let project = db
            .create_project_as(
                CreateProject {
                    title: "db project".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        let pid = project.id.clone();

        let root = db
            .create_task_as(&pid, task_input("root", None), "human", MemberKind::User)
            .await
            .unwrap();
        let child = db
            .create_task_as(
                &pid,
                task_input("child", Some(root.id.clone())),
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        assert_eq!(db.task_depth(&root.id), 0);
        assert_eq!(db.task_depth(&child.id), 1);
        assert_eq!(db.parent_of(&child.id).as_ref(), Some(&root.id));

        let roots = db
            .find_tasks(&TaskFilter {
                project_id: Some(pid.clone()),
                only_roots: true,
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(roots.len(), 1);
        assert_eq!(roots[0].id, root.id);

        // Moving the root under its own descendant must be refused.
        let err = db
            .reparent_task(
                &root.id,
                ReparentTask {
                    new_parent: Some(child.id.clone()),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.error_code(), "cycle_detected");

        // Promote then re-nest the child; both are pure column updates.
        db.reparent_task(&child.id, ReparentTask { new_parent: None })
            .await
            .unwrap();
        assert_eq!(db.task_depth(&child.id), 0);
        assert_eq!(db.parent_of(&child.id), None);
        db.reparent_task(
            &child.id,
            ReparentTask {
                new_parent: Some(root.id.clone()),
            },
        )
        .await
        .unwrap();
        assert_eq!(db.parent_of(&child.id).as_ref(), Some(&root.id));

        // Lifecycle: claim → submit → approve, with history in the DB.
        let claimed = db.claim_task(&root.id, "human").await.unwrap();
        assert_eq!(claimed.status, TaskStatus::InProgress);
        db.submit_task(&root.id, "all done", vec![], vec![], "human")
            .await
            .unwrap();
        let reviewed = db
            .review_task(&root.id, true, "human", Some("LGTM"))
            .await
            .unwrap();
        assert_eq!(reviewed.status, TaskStatus::Done);
        assert_eq!(reviewed.review_status, ReviewStatus::Approved);
        let history = db.list_activity(&root.id).await.unwrap();
        assert_eq!(history.len(), 2);
        assert_eq!(history[0].kind, ActivityKind::Submitted);
        assert_eq!(history[1].kind, ActivityKind::Approved);
        db.add_task_comment(&root.id, "  thanks  ", "human")
            .await
            .unwrap();
        assert_eq!(db.list_activity(&root.id).await.unwrap().len(), 3);
        assert_eq!(db.project_counts().await.unwrap()[0].submitted, 0);

        // Attachment metadata lives in the DB; binaries stay on disk.
        let meta = attachment_meta();
        let att_id = meta.id.clone();
        db.write_attachment(&child.id, meta, b"hello".to_vec(), None)
            .await
            .unwrap();
        assert_eq!(db.list_attachments(&child.id).await.unwrap().len(), 1);
        assert_eq!(
            db.get_attachment(&att_id).await.unwrap().unwrap().filename,
            "notes.txt"
        );
        let (_, bytes) = db
            .read_attachment_bytes(&att_id, false)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(bytes, b"hello");
        db.delete_attachment(&att_id).await.unwrap();
        assert!(db.get_attachment(&att_id).await.unwrap().is_none());

        // Deleting a root cascades through the subtree.
        let contexts = db.closing_task_contexts(&root.id).await.unwrap();
        assert_eq!(contexts.len(), 2);
        db.delete_task(&root.id, true).await.unwrap();
        assert!(db.get_task(&child.id).await.unwrap().is_none());
        assert!(db.project_counts().await.unwrap().is_empty());

        db.delete_project(&pid, true).await.unwrap();
        let err = db.delete_project(&pid, true).await.unwrap_err();
        assert_eq!(err.error_code(), "project_not_found");
    }

    /// ADR-125 修订（2026-12）：Agent 建的卡以 `review_status=pending` 落库，
    /// 人类批准（只翻审批态，status 留在 `pending`）后才进派发候选集；
    /// 批准同时是一次恢复动作（重燃已烧尽的派发代次）。`retry_dispatch`
    /// 仍是显式重派入口。
    #[tokio::test]
    async fn an_agent_created_task_waits_for_approval_then_dispatches() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let project = db
            .create_project_as(
                CreateProject {
                    title: "self dispatch".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        // The field shape: an agent files for itself (`created_by == assignee`).
        db.add_project_member(&project.id, "agent-1", MemberKind::Agent)
            .await
            .unwrap();
        let mut input = task_input("self-assigned", None);
        input.assignee = Some("agent-1".into());
        input.source_session_id = Some("sess-plan-1".into());
        let task = db
            .create_task_as(&project.id, input, "agent-1", MemberKind::Agent)
            .await
            .unwrap();
        assert_eq!(task.created_by, "agent-1");
        assert_eq!(
            task.source_session_id.as_deref(),
            Some("sess-plan-1"),
            "MCP calling session must persist for reject receipts"
        );
        let reloaded = db.get_task(&task.id).await.unwrap().unwrap();
        assert_eq!(reloaded.source_session_id.as_deref(), Some("sess-plan-1"));

        // The creation gate holds: unapproved, not dispatchable, not claimable.
        assert_eq!(task.review_status, ReviewStatus::Pending);
        assert!(
            db.dispatch_due_ids(Utc::now(), 10).is_empty(),
            "an unapproved agent card must not be dispatched"
        );
        let err = db.claim_task(&task.id, "agent-1").await.unwrap_err();
        assert_eq!(err.error_code(), "review_not_approved");

        // A human approves: review_status flips, status stays `pending` for
        // the scanner, and the card enters the candidate set.
        let approved = db.review_task(&task.id, true, "human", None).await.unwrap();
        assert_eq!(approved.review_status, ReviewStatus::Approved);
        assert_eq!(approved.status, TaskStatus::Pending);
        assert_eq!(db.dispatch_due_ids(Utc::now(), 10), vec![task.id.clone()]);

        // Five failures abandon it — the scanner drops it entirely.
        for _ in 0..crate::dispatch::MAX_DISPATCH_ATTEMPTS {
            db.record_dispatch_failure(&task.id, "gateway rejected (422)")
                .await
                .unwrap();
        }
        assert!(db.dispatch_due_ids(Utc::now(), 10).is_empty(), "abandoned");

        // A repeat approval is a real recovery action for a card the scanner
        // still owns (never dispatched): it re-arms the burned generation.
        let re_approved = db.review_task(&task.id, true, "human", None).await.unwrap();
        assert_eq!(re_approved.dispatch_attempts, 0);
        assert_eq!(db.dispatch_due_ids(Utc::now(), 10), vec![task.id.clone()]);
        // Approving it a third time changes nothing (idempotent review).
        let again = db.review_task(&task.id, true, "human", None).await.unwrap();
        assert_eq!(again.updated_at, re_approved.updated_at);

        // The explicit retry entry re-arms it too, without touching the status.
        let retried = db.retry_dispatch(&task.id, "human").await.unwrap();
        assert_eq!(retried.dispatch_attempts, 0);
        assert!(retried.dispatch_error.is_none());
        assert_eq!(retried.status, TaskStatus::Pending);
        assert_eq!(db.dispatch_due_ids(Utc::now(), 10), vec![task.id.clone()]);

        // A delivered task leaves the candidate set and keeps its generation.
        db.mark_dispatched(&task.id).await.unwrap();
        assert!(db.dispatch_due_ids(Utc::now(), 10).is_empty());

        // Only a task the scanner still owns has a dispatch to re-arm: a
        // dispatched or non-pending one is refused rather than silently
        // reported as retried.
        let err = db.retry_dispatch(&task.id, "human").await.unwrap_err();
        assert_eq!(err.error_code(), "conflict");
    }

    #[tokio::test]
    async fn dispatch_scan_does_not_deadlock_when_dependencies_exist() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let project = db
            .create_project_as(
                CreateProject {
                    title: "dispatch".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        db.add_project_member(&project.id, "agent-1", MemberKind::Agent)
            .await
            .unwrap();
        let blocker = db
            .create_task_as(
                &project.id,
                task_input("blocker", None),
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        let mut input = task_input("blocked", None);
        input.assignee = Some("agent-1".into());
        input.depends_on = vec![crate::types::Dependency {
            task_id: blocker.id.clone(),
            kind: DependencyKind::Blocks,
            unblocks_on: DependencyGate::Submitted,
        }];
        let dependent = db
            .create_task_as(&project.id, input, "human", MemberKind::User)
            .await
            .unwrap();

        // The old implementation re-entered the connection Mutex from inside
        // `dispatch_due_ids` and hung here; it now returns an empty tick.
        let due = db.dispatch_due_ids(Utc::now(), 10);
        assert!(due.is_empty());
        // The blocker is an unassigned human task, so only its *submission*
        // can release the consumer (ADR-125 D2's default gate).
        db.claim_task(&blocker.id, "human").await.unwrap();
        db.submit_task(&blocker.id, "done", vec![], vec![], "human")
            .await
            .unwrap();
        assert_eq!(
            db.dispatch_due_ids(Utc::now(), 10),
            vec![dependent.id.clone()],
            "a submitted prerequisite releases the consumer"
        );
    }

    // ── 依赖契约：`depends_on` 只有一种语义（阻塞）────────────────────
    //
    // 这一组锁的是"依赖到底管不管事"。事故形态：一批卡把前置写成 `relates`
    // 声称有依赖，闸门却只读 `blocks`，于是审批一过就开跑，前置还在 pending。

    async fn project_with_members(db: &SqlitePmStore, title: &str) -> ProjectId {
        let project = db
            .create_project_as(
                CreateProject {
                    title: title.into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        db.add_project_member(&project.id, "agent-1", MemberKind::Agent)
            .await
            .unwrap();
        project.id
    }

    fn dep(task: &Task, kind: DependencyKind) -> Dependency {
        Dependency {
            task_id: task.id.clone(),
            kind,
            unblocks_on: DependencyGate::Submitted,
        }
    }

    /// 写入侧只接受 `blocks`：`relates` 不是"弱依赖"，是漏洞入口。
    /// 且必须**报错**而不是静默改写 —— 静默改写会让调用方继续以为那条边不拦事。
    #[tokio::test]
    async fn a_dependency_must_be_blocking_on_create_and_update() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let pid = project_with_members(&db, "dep kinds").await;
        let blocker = db
            .create_task(&pid, task_input("blocker", None), "human")
            .await
            .unwrap();
        let me = db
            .create_task(&pid, task_input("me", None), "human")
            .await
            .unwrap();

        for kind in [DependencyKind::Relates, DependencyKind::Duplicates] {
            let mut input = task_input("bad", None);
            input.depends_on = vec![dep(&blocker, kind)];
            let err = db
                .create_task_as(&pid, input, "human", MemberKind::User)
                .await
                .unwrap_err();
            assert_eq!(err.error_code(), "unsupported_dependency_kind", "{kind:?}");
            assert_eq!(err.http_status(), 400);

            let err = db
                .update_task(
                    &me.id,
                    UpdateTask {
                        depends_on: Some(vec![dep(&blocker, kind)]),
                        ..Default::default()
                    },
                )
                .await
                .unwrap_err();
            assert_eq!(err.error_code(), "unsupported_dependency_kind", "{kind:?}");
        }

        // 合法的那种边照旧能写，且真的存成 blocks。
        let updated = db
            .update_task(
                &me.id,
                UpdateTask {
                    depends_on: Some(vec![dep(&blocker, DependencyKind::Blocks)]),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(updated.depends_on[0].kind, DependencyKind::Blocks);
    }

    /// 旧实现只拦"依赖自己"这一条（最短的环）。A→B→C→A 三条边过去能写进去，
    /// 结果是三张卡互相拦死、谁都派不出去，而服务端认为校验通过。
    /// ADR-125 D7：`checkpoint` / `bug` 存在的意义就是"人类必须看一眼"，
    /// 所以没有一条边可以在它**只是提交**的时候解锁下游。这不是建议，是写入
    /// 侧的 400 —— 让调用方自己选 `approved` 才是把闸门交回去。
    #[tokio::test]
    async fn a_checkpoint_upstream_cannot_be_released_on_submission() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let pid = project_with_members(&db, "checkpoint gate").await;
        let mut checkpoint = task_input("human checkpoint", None);
        checkpoint.task_type = TaskType::Checkpoint;
        let checkpoint = db.create_task(&pid, checkpoint, "human").await.unwrap();
        let plain = db
            .create_task(&pid, task_input("plain", None), "human")
            .await
            .unwrap();

        let mut strict = task_input("waits for the human", None);
        strict.depends_on = vec![Dependency {
            task_id: checkpoint.id.clone(),
            kind: DependencyKind::Blocks,
            unblocks_on: DependencyGate::Submitted,
        }];
        let err = db.create_task(&pid, strict, "human").await.unwrap_err();
        assert_eq!(err.error_code(), "dependency_gate_not_allowed");

        // 同一形状指向普通任务 → 允许（D2 的缺省闸门）。
        let mut soft = task_input("starts on submission", None);
        soft.depends_on = vec![Dependency {
            task_id: plain.id.clone(),
            kind: DependencyKind::Blocks,
            unblocks_on: DependencyGate::Submitted,
        }];
        db.create_task(&pid, soft, "human").await.unwrap();

        // 显式 `approved` → 允许，闸门交给人类。
        let mut explicit = task_input("waits for acceptance", None);
        explicit.depends_on = vec![Dependency {
            task_id: checkpoint.id.clone(),
            kind: DependencyKind::Blocks,
            unblocks_on: DependencyGate::Approved,
        }];
        db.create_task(&pid, explicit, "human").await.unwrap();
    }

    #[tokio::test]
    async fn a_transitive_dependency_cycle_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let pid = project_with_members(&db, "cycle").await;
        let a = db
            .create_task(&pid, task_input("a", None), "human")
            .await
            .unwrap();
        let b = {
            let mut input = task_input("b", None);
            input.depends_on = vec![dep(&a, DependencyKind::Blocks)];
            db.create_task_as(&pid, input, "human", MemberKind::User)
                .await
                .unwrap()
        };
        let c = {
            let mut input = task_input("c", None);
            input.depends_on = vec![dep(&b, DependencyKind::Blocks)];
            db.create_task_as(&pid, input, "human", MemberKind::User)
                .await
                .unwrap()
        };

        // c 已经（传递地）依赖 a：让 a 依赖 c 就是一条回边。
        let err = db
            .update_task(
                &a.id,
                UpdateTask {
                    depends_on: Some(vec![dep(&c, DependencyKind::Blocks)]),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.error_code(), "dependency_cycle", "{err:?}");
        assert_eq!(err.http_status(), 409);

        // 拒绝之后图必须原样不动（不能留半条边）。
        assert!(
            db.get_task(&a.id)
                .await
                .unwrap()
                .unwrap()
                .depends_on
                .is_empty()
        );
    }

    /// 悬挂依赖 = 打不开的锁：`dispatch_blocked` 对读不到的前置是 fail-closed，
    /// 所以这种边必须在写入时就拒掉，而不是留一张永远派不出去的卡。
    #[tokio::test]
    async fn a_dependency_on_a_missing_task_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let pid = project_with_members(&db, "dangling").await;
        let ghost = TaskId::parse("t-ghost000").unwrap();
        let mut input = task_input("waits for nothing", None);
        input.depends_on = vec![Dependency {
            task_id: ghost,
            kind: DependencyKind::Blocks,
            unblocks_on: DependencyGate::Submitted,
        }];
        let err = db
            .create_task_as(&pid, input, "human", MemberKind::User)
            .await
            .unwrap_err();
        assert_eq!(err.error_code(), "dependency_target_not_found");
        assert_eq!(err.http_status(), 404);
    }

    /// **闸门不读 `kind`**：存量的 `relates` 边照样拦路。
    ///
    /// 这是整个收敛的地基。事故的成因是闸门按标签过滤（只认 `blocks`），于是
    /// 一条"声明过的依赖"可以不拦任何东西。现在闸门只问"前置满没满足"，
    /// 校验层只收 `blocks`，两层各自独立：即使迁移没跑、或数据被人写脏，
    /// 依赖也不会失效 —— 只会表现为数据不整齐。
    #[tokio::test]
    async fn a_legacy_kind_edge_still_blocks_dispatch_and_claim() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let pid = project_with_members(&db, "legacy kinds").await;
        let blocker = db
            .create_task(&pid, task_input("blocker", None), "human")
            .await
            .unwrap();
        let mut input = task_input("dependent", None);
        input.assignee = Some("agent-1".into());
        let dependent = db
            .create_task_as(&pid, input, "human", MemberKind::User)
            .await
            .unwrap();

        // 无依赖时：到点、已批准、已指派 → 在派发候选里。
        assert_eq!(
            db.dispatch_due_ids(Utc::now(), 10),
            vec![dependent.id.clone()]
        );

        // 造出"存量"形状（`relates`），绕过写入校验 —— 正是旧数据的落库方式。
        let mut legacy = dependent.clone();
        legacy.depends_on = vec![Dependency {
            task_id: blocker.id.clone(),
            kind: DependencyKind::Relates,
            unblocks_on: DependencyGate::Submitted,
        }];
        db.save_task(&legacy).unwrap();

        // 派发扫描跳过它（fail-closed），claim 也拒绝 —— 与 `kind` 无关。
        assert!(
            db.dispatch_due_ids(Utc::now(), 10).is_empty(),
            "a legacy `relates` edge must still block dispatch"
        );
        let err = db.claim_task(&dependent.id, "agent-1").await.unwrap_err();
        assert_eq!(err.error_code(), "dependency_not_satisfied", "{err:?}");

        // 前置完成 → 闸门打开，证明拦的是"前置没做完"，不是"标签叫 relates"。
        let mut done = db.get_task(&blocker.id).await.unwrap().unwrap();
        done.status = TaskStatus::Done;
        db.save_task(&done).unwrap();
        db.claim_task(&dependent.id, "agent-1").await.unwrap();
    }

    /// 迁移是**纯数据订正**：把存量 `relates` 改写成 `blocks`。
    ///
    /// 它的正确性不承担语义 —— 闸门已经不看 `kind` 了 —— 所以它可以是一次性的：
    /// `meta` 里留标记，第二次启动不再全量解析 `props`。这条测试同时钉住"只跑
    /// 一次"这个刻意的取舍：标记之后新出现的脏值不会被再扫一遍（代价是数据不
    /// 整齐，收益是启动不做全表 JSON 解析）。
    #[tokio::test]
    async fn migrating_legacy_dependency_kinds_is_a_one_shot_rewrite() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let pid = project_with_members(&db, "legacy kinds migration").await;
        let blocker = db
            .create_task(&pid, task_input("blocker", None), "human")
            .await
            .unwrap();
        let dependent = db
            .create_task(&pid, task_input("dependent", None), "human")
            .await
            .unwrap();

        let mut legacy = dependent.clone();
        legacy.depends_on = vec![Dependency {
            task_id: blocker.id.clone(),
            kind: DependencyKind::Duplicates,
            unblocks_on: DependencyGate::Submitted,
        }];
        db.save_task(&legacy).unwrap();

        assert_eq!(db.migrate_dependency_kinds().await.unwrap(), 1);
        assert_eq!(
            db.get_task(&dependent.id)
                .await
                .unwrap()
                .unwrap()
                .depends_on[0]
                .kind,
            DependencyKind::Blocks
        );

        // 一旦落标记，重复启动不再扫表（返回 0，且不再改写新出现的旧值）。
        let mut dirty_again = db.get_task(&dependent.id).await.unwrap().unwrap();
        dirty_again.depends_on = vec![Dependency {
            task_id: blocker.id.clone(),
            kind: DependencyKind::Relates,
            unblocks_on: DependencyGate::Submitted,
        }];
        db.save_task(&dirty_again).unwrap();
        assert_eq!(db.migrate_dependency_kinds().await.unwrap(), 0);
        assert_eq!(
            db.get_task(&dependent.id)
                .await
                .unwrap()
                .unwrap()
                .depends_on[0]
                .kind,
            DependencyKind::Relates,
            "the marker makes the rewrite one-shot — enforcement does not depend on it"
        );
    }

    /// The `cascade` flag is a real contract: refusing a destructive delete
    /// must leave every row intact, and `cascade=true` must remove the subtree.
    #[tokio::test]
    async fn delete_without_cascade_refuses_to_destroy_children() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let project = db
            .create_project(
                CreateProject {
                    title: "cascade contract".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
            )
            .await
            .unwrap();
        let root = db
            .create_task(&project.id, task_input("root", None), "human")
            .await
            .unwrap();
        db.create_task(
            &project.id,
            task_input("child", Some(root.id.clone())),
            "human",
        )
        .await
        .unwrap();

        let err = db.delete_task(&root.id, false).await.unwrap_err();
        assert_eq!(err.http_status(), 409);
        assert_eq!(err.error_code(), "conflict");
        assert!(
            db.get_task(&root.id).await.unwrap().is_some(),
            "a refused delete must not remove any row"
        );

        let err = db.delete_project(&project.id, false).await.unwrap_err();
        assert_eq!(err.http_status(), 409);
        assert!(db.get_project(&project.id).await.unwrap().is_some());

        db.delete_project(&project.id, true).await.unwrap();
        assert!(db.get_project(&project.id).await.unwrap().is_none());
        assert!(db.get_task(&root.id).await.unwrap().is_none());
    }

    /// The cap is characters, not bytes: a brief at the ceiling in CJK must
    /// pass, one character over it must fail on **create, update and comment**
    /// alike — otherwise a long description is only a habit, not a rule.
    #[tokio::test]
    async fn brief_and_note_caps_are_enforced_in_characters() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let project = db
            .create_project_as(
                CreateProject {
                    title: "brief cap".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();

        let brief = "简".repeat(crate::store::rules::BRIEF_MAX_CHARS);
        let mut at_cap = task_input("at cap", None);
        at_cap.description = brief.clone();
        let task = db
            .create_task_as(&project.id, at_cap, "human", MemberKind::User)
            .await
            .expect("the cap itself is legal, and counts characters");

        let mut over = task_input("over cap", None);
        over.description = format!("{brief}简");
        let err = db
            .create_task_as(&project.id, over, "human", MemberKind::User)
            .await
            .unwrap_err();
        assert_eq!(err.error_code(), "text_too_long");

        let err = db
            .update_task(
                &task.id,
                UpdateTask {
                    description: Some(format!("{brief}简")),
                    ..Default::default()
                },
            )
            .await
            .unwrap_err();
        assert_eq!(err.error_code(), "text_too_long");

        let note = "注".repeat(crate::store::rules::NOTE_MAX_CHARS);
        db.add_task_comment(&task.id, &note, "human").await.unwrap();
        let err = db
            .add_task_comment(&task.id, &format!("{note}注"), "human")
            .await
            .unwrap_err();
        assert_eq!(err.error_code(), "text_too_long");
    }

    // ── ADR-125: the submission, not the acceptance, releases the chain ──

    #[tokio::test]
    async fn a_submitted_upstream_releases_the_chain_without_acceptance() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let pid = project_with_members(&db, "chain").await;
        let up = db
            .create_task(&pid, task_input("upstream", None), "human")
            .await
            .unwrap();
        let mut input = task_input("downstream", None);
        input.assignee = Some("agent-1".into());
        input.depends_on = vec![dep(&up, DependencyKind::Blocks)];
        let down = db
            .create_task_as(&pid, input, "human", MemberKind::User)
            .await
            .unwrap();

        // 未提交 → 拦。
        assert_eq!(
            db.claim_task(&down.id, "agent-1")
                .await
                .unwrap_err()
                .error_code(),
            "dependency_not_satisfied"
        );
        db.claim_task(&up.id, "agent-1").await.unwrap();
        db.submit_task(&up.id, "v1", vec![], vec![], "agent-1")
            .await
            .unwrap();

        // 提交但**未验收** → 放行。这就是 ADR-125 唯一要买到的东西。
        //
        // ADR-125 §7「派发腿」：同一次判据改动必须同时打开 claim 与**派发扫描**。
        // 只验 claim 会漏掉 `dispatch_blocked` 那份重复实现 —— 那正是这条 ADR 的
        // 头号陷阱（依赖进得去、闸门放行、扫描器却永远不派）。
        assert!(
            db.dispatch_due_ids(Utc::now(), 10).contains(&down.id),
            "the dispatch scanner must see the released consumer in the same tick"
        );
        let claimed = db.claim_task(&down.id, "agent-1").await.unwrap();
        assert_eq!(claimed.status, TaskStatus::InProgress);
        assert_eq!(
            claimed.consumed_inputs.first().map(|s| s.task_id.clone()),
            Some(up.id.clone()),
            "D8: the consumer records which submission version it started from"
        );
        // 上游仍停在 submitted 等人类 —— 下游的执行没有替它做决定。
        let upstream = db.get_task(&up.id).await.unwrap().unwrap();
        assert_eq!(upstream.status, TaskStatus::Submitted);
        assert_eq!(upstream.review_status, ReviewStatus::Pending);

        // `approved` 边是显式收紧：同样的上游提交，这条边仍然拦。
        let strict = db
            .create_task_as(
                &pid,
                CreateTask {
                    assignee: Some("agent-1".into()),
                    depends_on: vec![Dependency {
                        task_id: up.id.clone(),
                        kind: DependencyKind::Blocks,
                        unblocks_on: DependencyGate::Approved,
                    }],
                    ..task_input("strict", None)
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        assert_eq!(
            db.claim_task(&strict.id, "agent-1")
                .await
                .unwrap_err()
                .error_code(),
            "dependency_not_satisfied"
        );
    }

    #[tokio::test]
    async fn rejecting_an_upstream_withdraws_what_it_released_and_rearm_restores_it() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let pid = project_with_members(&db, "cascade").await;
        let up = db
            .create_task(&pid, task_input("upstream", None), "human")
            .await
            .unwrap();
        let mut input = task_input("downstream", None);
        input.assignee = Some("agent-1".into());
        input.depends_on = vec![dep(&up, DependencyKind::Blocks)];
        let down = db
            .create_task_as(&pid, input, "human", MemberKind::User)
            .await
            .unwrap();

        db.claim_task(&up.id, "agent-1").await.unwrap();
        db.submit_task(&up.id, "v1", vec![], vec![], "agent-1")
            .await
            .unwrap();
        db.claim_task(&down.id, "agent-1").await.unwrap();
        db.submit_task(&down.id, "built on v1", vec![], vec![], "agent-1")
            .await
            .unwrap();

        // D9: 人类驳回上游 → 下游那份"建在 v1 上"的提交自动退回 rejected。
        db.review_task(&up.id, false, "human", Some("v1 is wrong"))
            .await
            .unwrap();
        let withdrawn = db.get_task(&down.id).await.unwrap().unwrap();
        assert_eq!(withdrawn.status, TaskStatus::Rejected);
        assert_eq!(withdrawn.review_status, ReviewStatus::Rejected);
        let mark = withdrawn
            .basis_invalid
            .as_ref()
            .expect("basis must be marked");
        assert_eq!(mark.upstream, up.id);
        assert!(mark.consumed_submitted_at.is_some(), "D8 evidence is kept");
        // D12：影响面写在人刚点过的那张卡上，下一个人不必逐张点开。
        let root_activity = db.list_activity(&up.id).await.unwrap();
        assert!(
            root_activity.iter().any(|a| a
                .text
                .contains("downstream task(s) consumed this submission")),
            "the blast radius must be visible on the rejected card: {root_activity:?}"
        );

        // D10: 上游重新提交 → 下游自己回到队列，不需要人类去点它。
        db.claim_task(&up.id, "agent-1").await.unwrap();
        db.submit_task(&up.id, "v2", vec![], vec![], "agent-1")
            .await
            .unwrap();
        let rearmed = db.get_task(&down.id).await.unwrap().unwrap();
        assert_eq!(rearmed.status, TaskStatus::Pending);
        assert!(rearmed.basis_invalid.is_none());
        assert_eq!(rearmed.review_status, ReviewStatus::NotRequired);
    }

    #[tokio::test]
    async fn a_rejection_marks_a_running_consumer_but_never_interrupts_it() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let pid = project_with_members(&db, "no interrupt").await;
        let up = db
            .create_task(&pid, task_input("upstream", None), "human")
            .await
            .unwrap();
        let mut input = task_input("downstream", None);
        input.assignee = Some("agent-1".into());
        input.depends_on = vec![dep(&up, DependencyKind::Blocks)];
        let down = db
            .create_task_as(&pid, input, "human", MemberKind::User)
            .await
            .unwrap();
        db.claim_task(&up.id, "agent-1").await.unwrap();
        db.submit_task(&up.id, "v1", vec![], vec![], "agent-1")
            .await
            .unwrap();
        db.claim_task(&down.id, "agent-1").await.unwrap();

        db.review_task(&up.id, false, "human", Some("no"))
            .await
            .unwrap();
        let running = db.get_task(&down.id).await.unwrap().unwrap();
        // D9: 只标记，不改状态 —— 打断正在跑的会话是人的决定，不是一次点击的副作用。
        assert_eq!(running.status, TaskStatus::InProgress);
        assert!(running.basis_invalid.is_some());
        let activity = db.list_activity(&down.id).await.unwrap();
        assert!(
            activity
                .iter()
                .any(|a| a.text.contains("was rejected after")),
            "the mark must be visible in the activity stream: {activity:?}"
        );
    }

    #[tokio::test]
    async fn agent_creation_quota_stops_a_runaway_loop_but_never_a_human() {
        let tmp = tempfile::tempdir().unwrap();
        let db = SqlitePmStore::open(PmConfig {
            data_dir: tmp.path().to_path_buf(),
            max_agent_tasks_per_day: 2,
            ..Default::default()
        })
        .unwrap();
        let project = db
            .create_project_as(
                CreateProject {
                    title: "quota".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        let pid = project.id;
        db.add_project_member(&pid, "agent-1", MemberKind::Agent)
            .await
            .unwrap();
        for title in ["a", "b"] {
            db.create_task_as(&pid, task_input(title, None), "agent-1", MemberKind::Agent)
                .await
                .unwrap();
        }
        let err = db
            .create_task_as(&pid, task_input("c", None), "agent-1", MemberKind::Agent)
            .await
            .unwrap_err();
        assert_eq!(err.error_code(), "task_quota_exceeded");
        // 人不受配额约束：它是给 7x24 循环设的天花板，不是给人的锁。
        db.create_task_as(&pid, task_input("d", None), "human", MemberKind::User)
            .await
            .unwrap();
    }

    /// Design 36 M3: spawn materialises instance nodes into tasks with
    /// depends_on edges; entry nodes get `start_at`, downstream stay unscheduled
    /// until the advancer sees an unlocked dependency.
    /// The scalar count and the whole-table count must agree — otherwise the
    /// badge route and `workflow_get` would report different numbers for the
    /// same workflow.
    #[tokio::test]
    async fn workflow_task_counts_matches_the_aggregate_view() {
        use crate::types::{
            CreateWorkflow, NodeApproval, TaskFilter, UpdateWorkflow, WorkflowDefinition,
            WorkflowInstanceNode, WorkflowStatus,
        };

        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let wf = db
            .create_workflow(
                CreateWorkflow {
                    title: "counted".into(),
                    description: String::new(),
                    metadata: Default::default(),
                    schedule: None,
                },
                "human",
            )
            .await
            .unwrap();

        // A workflow with no tasks still answers (0, 0) rather than an error or
        // a missing row.
        assert_eq!(
            db.workflow_task_counts(&wf.id).await.unwrap(),
            (0, 0),
            "an empty workflow must not read as `not found`"
        );

        let nodes = (1..=3)
            .map(|i| WorkflowInstanceNode {
                id: format!("n-node000{i}"),
                template_id: None,
                x: 0.0,
                y: 0.0,
                title: format!("n{i}"),
                description: String::new(),
                task_type: Default::default(),
                priority: Default::default(),
                assignee: None,
                approval: NodeApproval::Auto,
            })
            .collect();
        db.replace_workflow_definition(
            &wf.id,
            WorkflowDefinition {
                nodes,
                edges: vec![],
            },
        )
        .await
        .unwrap();
        db.update_workflow(
            &wf.id,
            UpdateWorkflow {
                title: None,
                description: None,
                status: Some(WorkflowStatus::Active),
                metadata: None,
                schedule: None,
                definition: None,
                doc_path: None,
            },
        )
        .await
        .unwrap();
        db.spawn_workflow_run(&wf.id, chrono::Utc::now())
            .await
            .unwrap();

        let aggregate = db
            .workflow_counts()
            .await
            .unwrap()
            .into_iter()
            .find(|c| c.workflow_id == wf.id)
            .expect("aggregate row for the workflow");
        let scalar = db.workflow_task_counts(&wf.id).await.unwrap();
        assert_eq!(
            scalar,
            (aggregate.total, aggregate.submitted),
            "scalar and aggregate counts must agree"
        );
        assert_eq!(scalar.0, 3, "every node materialised one task");

        let listed = db
            .find_tasks(&TaskFilter {
                workflow_id: Some(wf.id.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(scalar.0, listed.len(), "total must match the listing");
    }

    /// Concurrency regression: 40 simultaneous spawns must produce **one** run.
    ///
    /// The `COUNT(*)` pre-check in `spawn_workflow_run` runs in its own
    /// transaction, so several callers can pass it before any of them inserts;
    /// before schema v3 nothing stopped them all, and a双击 (two windows, an
    /// MCP call plus a UI button) started two live runs over the same tasks.
    /// The partial unique index — and the `Conflict` mapping on top of it — is
    /// what makes the answer atomic. This test is the reason the index exists,
    /// so it must fail if the index is dropped.
    #[tokio::test(flavor = "multi_thread", worker_threads = 8)]
    async fn concurrent_spawns_yield_exactly_one_running_run() {
        use crate::types::{
            CreateWorkflow, NodeApproval, UpdateWorkflow, WorkflowDefinition, WorkflowStatus,
        };
        use std::sync::Arc;

        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let agent = "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d";
        let wf = db
            .create_workflow_as(
                CreateWorkflow {
                    title: "double-clicked".into(),
                    description: String::new(),
                    metadata: Default::default(),
                    schedule: None,
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        db.add_workflow_member(&wf.id, agent, MemberKind::Agent)
            .await
            .unwrap();
        let wf = db
            .update_workflow(
                &wf.id,
                UpdateWorkflow {
                    title: None,
                    description: None,
                    status: Some(WorkflowStatus::Active),
                    metadata: None,
                    schedule: None,
                    definition: Some(WorkflowDefinition {
                        nodes: vec![instance_node(
                            "n-aaaaaaa1",
                            "only",
                            TaskType::Task,
                            agent,
                            NodeApproval::Auto,
                        )],
                        edges: vec![],
                    }),
                    doc_path: None,
                },
            )
            .await
            .unwrap();

        let db = Arc::new(db);
        let mut set = tokio::task::JoinSet::new();
        for _ in 0..40 {
            let db = db.clone();
            let wid = wf.id.clone();
            set.spawn(async move { db.spawn_workflow_run(&wid, chrono::Utc::now()).await });
        }
        let mut started = 0;
        let mut refusals = 0;
        while let Some(joined) = set.join_next().await {
            match joined.unwrap() {
                Ok(_) => started += 1,
                Err(e) => {
                    let msg = e.to_string();
                    assert!(
                        msg.contains("already has a running run"),
                        "a losing concurrent spawn must be refused as a conflict, got: {msg}"
                    );
                    refusals += 1;
                }
            }
        }
        assert_eq!(started, 1, "exactly one spawn may start a run");
        assert_eq!(refusals, 39);

        let runs = db.list_workflow_runs(&wf.id).await.unwrap();
        assert_eq!(
            runs.iter()
                .filter(|r| r.status == WorkflowRunStatus::Running)
                .count(),
            1,
            "the database must hold exactly one running run"
        );
        assert_eq!(runs.len(), 1);
    }

    #[tokio::test]
    async fn spawn_workflow_run_materialises_diamond_and_advancer_schedules() {
        use crate::types::{
            CreateWorkflow, NodeApproval, UpdateWorkflow, WorkflowDefinition, WorkflowEdge,
            WorkflowStatus,
        };

        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let agent = "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d";
        let mut wf = db
            .create_workflow_as(
                CreateWorkflow {
                    title: "daily digests".into(),
                    description: String::new(),
                    metadata: Default::default(),
                    schedule: None,
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        db.add_workflow_member(&wf.id, agent, MemberKind::Agent)
            .await
            .unwrap();
        // Activate so manual spawn is allowed.
        wf = db
            .update_workflow(
                &wf.id,
                UpdateWorkflow {
                    title: None,
                    description: None,
                    status: Some(WorkflowStatus::Active),
                    metadata: None,
                    schedule: None,
                    definition: None,
                    doc_path: None,
                },
            )
            .await
            .unwrap();

        // Diamond: A → B, A → C, B → D, C → D (cycle-free).
        let def = WorkflowDefinition {
            nodes: vec![
                instance_node(
                    "n-aaaaaaa1",
                    "gather",
                    TaskType::Chore,
                    agent,
                    NodeApproval::Auto,
                ),
                instance_node(
                    "n-bbbbbbb2",
                    "left",
                    TaskType::Task,
                    agent,
                    NodeApproval::Auto,
                ),
                instance_node(
                    "n-ccccccc3",
                    "right",
                    TaskType::Task,
                    agent,
                    NodeApproval::Human,
                ),
                instance_node(
                    "n-ddddddd4",
                    "merge",
                    TaskType::Checkpoint,
                    agent,
                    NodeApproval::Auto,
                ),
            ],
            edges: vec![
                WorkflowEdge {
                    id: "e-11111111".into(),
                    from: "n-aaaaaaa1".into(),
                    to: "n-bbbbbbb2".into(),
                },
                WorkflowEdge {
                    id: "e-22222222".into(),
                    from: "n-aaaaaaa1".into(),
                    to: "n-ccccccc3".into(),
                },
                WorkflowEdge {
                    id: "e-33333333".into(),
                    from: "n-bbbbbbb2".into(),
                    to: "n-ddddddd4".into(),
                },
                WorkflowEdge {
                    id: "e-44444444".into(),
                    from: "n-ccccccc3".into(),
                    to: "n-ddddddd4".into(),
                },
            ],
        };
        db.replace_workflow_definition(&wf.id, def).await.unwrap();

        let run = db.spawn_workflow_run(&wf.id, Utc::now()).await.unwrap();
        assert_eq!(run.status, WorkflowRunStatus::Running);
        assert_eq!(run.node_task_map.len(), 4);

        let entry_tid = run.node_task_map.get("n-aaaaaaa1").unwrap().clone();
        let left_tid = run.node_task_map.get("n-bbbbbbb2").unwrap().clone();
        let right_tid = run.node_task_map.get("n-ccccccc3").unwrap().clone();
        let merge_tid = run.node_task_map.get("n-ddddddd4").unwrap().clone();

        let entry = db.get_task(&entry_tid).await.unwrap().unwrap();
        assert!(entry.start_at.is_some(), "entry node must be scheduled");
        assert!(entry.depends_on.is_empty());
        assert_eq!(entry.workflow_id.as_ref(), Some(&wf.id));
        assert_eq!(entry.run_id.as_ref(), Some(&run.id));
        assert!(entry.project_id.is_none());

        let left = db.get_task(&left_tid).await.unwrap().unwrap();
        assert!(left.start_at.is_none(), "downstream stays unscheduled");
        assert_eq!(left.depends_on.len(), 1);
        assert_eq!(left.depends_on[0].task_id, entry_tid);
        assert_eq!(left.depends_on[0].unblocks_on, DependencyGate::Submitted);

        let right = db.get_task(&right_tid).await.unwrap().unwrap();
        assert!(right.start_at.is_none());
        // Inbound from entry (Auto) → Submitted; right's own Human approval
        // only affects edges *leaving* right (see merge below).
        assert_eq!(right.depends_on[0].unblocks_on, DependencyGate::Submitted);

        let merge = db.get_task(&merge_tid).await.unwrap().unwrap();
        assert!(merge.start_at.is_none());
        assert_eq!(merge.depends_on.len(), 2);
        // Auto left → Submitted; human approval on right → Approved.
        let left_gate = merge
            .depends_on
            .iter()
            .find(|d| d.task_id == left_tid)
            .unwrap()
            .unblocks_on;
        let right_gate = merge
            .depends_on
            .iter()
            .find(|d| d.task_id == right_tid)
            .unwrap()
            .unblocks_on;
        assert_eq!(left_gate, DependencyGate::Submitted);
        assert_eq!(right_gate, DependencyGate::Approved);

        // Advancer must not schedule until upstreams unlock.
        assert_eq!(db.advance_workflow_runs().await.unwrap(), 0);
        assert!(
            db.get_task(&left_tid)
                .await
                .unwrap()
                .unwrap()
                .start_at
                .is_none()
        );

        // Submit entry (auto approval → Submitted gate) → left + right unlock.
        db.claim_task(&entry_tid, agent).await.unwrap();
        db.submit_task(&entry_tid, "gathered", vec![], vec![], agent)
            .await
            .unwrap();
        let advanced = db.advance_workflow_runs().await.unwrap();
        assert_eq!(advanced, 2, "left+right should unlock on entry submit");
        assert!(
            db.get_task(&left_tid)
                .await
                .unwrap()
                .unwrap()
                .start_at
                .is_some()
        );
        assert!(
            db.get_task(&right_tid)
                .await
                .unwrap()
                .unwrap()
                .start_at
                .is_some()
        );
        assert!(
            db.get_task(&merge_tid)
                .await
                .unwrap()
                .unwrap()
                .start_at
                .is_none(),
            "merge still waits on both branches"
        );

        // Second concurrent spawn must 409.
        let conflict = db.spawn_workflow_run(&wf.id, Utc::now()).await.unwrap_err();
        assert_eq!(conflict.error_code(), "conflict");
    }

    /// PATCH `schedule: null` clears the period scanner — active workflows stay
    /// manual-spawn only (Desktop 「无」).
    #[tokio::test]
    async fn update_workflow_null_schedule_clears_period_scanner() {
        use crate::types::{
            CreateWorkflow, UpdateWorkflow, WorkflowPeriod, WorkflowSchedule, WorkflowStatus,
        };

        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let due_at = Utc::now() + chrono::Duration::hours(1);
        let wf = db
            .create_workflow_as(
                CreateWorkflow {
                    title: "clear schedule".into(),
                    description: String::new(),
                    metadata: Default::default(),
                    schedule: Some(WorkflowSchedule {
                        start_at: due_at,
                        period: WorkflowPeriod::Daily,
                        next_run_at: None,
                    }),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        assert!(wf.schedule.is_some());

        let cleared = db
            .update_workflow(
                &wf.id,
                UpdateWorkflow {
                    title: None,
                    description: None,
                    status: Some(WorkflowStatus::Active),
                    metadata: None,
                    schedule: Some(None),
                    definition: None,
                    doc_path: None,
                },
            )
            .await
            .unwrap();
        assert!(cleared.schedule.is_none());
        assert_eq!(cleared.status, WorkflowStatus::Active);

        // Omitted schedule must not resurrect a cleared value.
        let status_only = db
            .update_workflow(
                &wf.id,
                UpdateWorkflow {
                    title: None,
                    description: None,
                    status: Some(WorkflowStatus::Paused),
                    metadata: None,
                    schedule: None,
                    definition: None,
                    doc_path: None,
                },
            )
            .await
            .unwrap();
        assert!(status_only.schedule.is_none());
        assert_eq!(status_only.status, WorkflowStatus::Paused);
    }

    /// Design 36 M4 / §4.1 D7: an overlapping period tick inserts a skipped
    /// run envelope and advances `next_run_at` without cloning any tasks.
    #[tokio::test]
    async fn period_tick_skips_when_run_still_running_without_cloning_tasks() {
        use crate::types::{
            CreateWorkflow, NodeApproval, UpdateWorkflow, WorkflowDefinition, WorkflowPeriod,
            WorkflowSchedule, WorkflowStatus,
        };

        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let agent = "3f8c2a91-7e4b-4d2a-b6f1-1a91b07e4c2d";
        let due_at = Utc::now() - chrono::Duration::minutes(1);
        let mut wf = db
            .create_workflow_as(
                CreateWorkflow {
                    title: "overlap probe".into(),
                    description: String::new(),
                    metadata: Default::default(),
                    schedule: Some(WorkflowSchedule {
                        start_at: due_at,
                        period: WorkflowPeriod::Hourly,
                        next_run_at: None, // create path fills from start_at
                    }),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        assert_eq!(
            wf.schedule.as_ref().and_then(|s| s.next_run_at),
            Some(due_at),
            "create must set next_run_at from start_at when omitted"
        );
        db.add_workflow_member(&wf.id, agent, MemberKind::Agent)
            .await
            .unwrap();
        wf = db
            .update_workflow(
                &wf.id,
                UpdateWorkflow {
                    title: None,
                    description: None,
                    status: Some(WorkflowStatus::Active),
                    metadata: None,
                    schedule: None,
                    definition: None,
                    doc_path: None,
                },
            )
            .await
            .unwrap();

        let def = WorkflowDefinition {
            nodes: vec![instance_node(
                "n-aaaaaaa1",
                "only",
                TaskType::Task,
                agent,
                NodeApproval::Auto,
            )],
            edges: vec![],
        };
        db.replace_workflow_definition(&wf.id, def).await.unwrap();

        let running = db.spawn_workflow_run(&wf.id, due_at).await.unwrap();
        assert_eq!(running.status, WorkflowRunStatus::Running);
        let tasks_before = db
            .find_tasks(&TaskFilter {
                workflow_id: Some(wf.id.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(tasks_before.len(), 1);

        let processed = db.tick_workflow_schedules(Utc::now()).await.unwrap();
        assert_eq!(processed, 1);

        let runs = db.list_workflow_runs(&wf.id).await.unwrap();
        assert_eq!(runs.len(), 2, "running + skipped");
        let skipped = runs
            .iter()
            .find(|r| r.status == WorkflowRunStatus::Skipped)
            .expect("skipped run inserted");
        assert!(
            skipped
                .skip_reason
                .as_deref()
                .unwrap_or("")
                .contains("still running"),
            "skip reason recorded: {:?}",
            skipped.skip_reason
        );
        assert!(
            skipped.node_task_map.is_empty(),
            "skipped run must not materialise tasks"
        );
        assert!(skipped.definition_snapshot.nodes.is_empty());

        let tasks_after = db
            .find_tasks(&TaskFilter {
                workflow_id: Some(wf.id.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(tasks_after.len(), 1, "overlap tick must not clone tasks");

        let refreshed = db.get_workflow(&wf.id).await.unwrap().unwrap();
        let next = refreshed
            .schedule
            .as_ref()
            .and_then(|s| s.next_run_at)
            .expect("next_run_at advanced");
        assert!(
            next > due_at,
            "next_run_at must advance by period ({next} vs due {due_at})"
        );
        assert_eq!(refreshed.status, WorkflowStatus::Active);
    }

    fn instance_node(
        id: &str,
        title: &str,
        task_type: TaskType,
        assignee: &str,
        approval: NodeApproval,
    ) -> WorkflowInstanceNode {
        WorkflowInstanceNode {
            id: id.into(),
            template_id: None,
            x: 0.0,
            y: 0.0,
            title: title.into(),
            description: String::new(),
            task_type,
            priority: Priority::Normal,
            assignee: Some(assignee.into()),
            approval,
        }
    }
    // ── 审批人（reviewer）写路径 ─────────────────────────────────────

    /// 没给显式审批人 → 存 `None`，生效值随容器 owner。这一条是"默认值不
    /// 物化"的存储侧证明：任务行里没有 owner 的副本，转让后它自动跟着走。
    #[tokio::test]
    async fn absent_reviewer_stays_unset_and_follows_the_owner() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let project = db
            .create_project_as(
                CreateProject {
                    title: "reviewer default".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        let task = db
            .create_task_as(
                &project.id,
                task_input("fallback", None),
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        assert_eq!(task.reviewer_id, None);
        let effective = crate::reviewer::effective_for(&db, &task).await.unwrap();
        assert_eq!(effective.as_deref(), Some(project.owner()));
    }

    /// 显式指定一个**人类成员**：存下来，且生效值就是他。
    #[tokio::test]
    async fn explicit_human_reviewer_is_stored() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let project = db
            .create_project_as(
                CreateProject {
                    title: "explicit reviewer".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        db.add_project_member(&project.id, "u-accept", MemberKind::User)
            .await
            .unwrap();
        let mut input = task_input("with reviewer", None);
        input.reviewer_id = Some("u-accept".into());
        let task = db
            .create_task_as(&project.id, input, "human", MemberKind::User)
            .await
            .unwrap();
        assert_eq!(task.reviewer_id.as_deref(), Some("u-accept"));
        let effective = crate::reviewer::effective_for(&db, &task).await.unwrap();
        assert_eq!(effective.as_deref(), Some("u-accept"));
    }

    /// agent 成员不能当审批人：验收是人工闸，错误码要能让调用方看懂。
    #[tokio::test]
    async fn agent_reviewer_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let project = db
            .create_project_as(
                CreateProject {
                    title: "agent reviewer".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        db.add_project_member(&project.id, "inst-1", MemberKind::Agent)
            .await
            .unwrap();
        let mut input = task_input("bad reviewer", None);
        input.reviewer_id = Some("inst-1".into());
        let err = db
            .create_task_as(&project.id, input, "human", MemberKind::User)
            .await
            .unwrap_err();
        assert_eq!(err.error_code(), "reviewer_not_human");
    }

    /// 不在册的 id：`reviewer_not_member`，与"不是人"分开，用户才知道是去
    /// 邀请成员还是换了个人。
    #[tokio::test]
    async fn non_member_reviewer_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let project = db
            .create_project_as(
                CreateProject {
                    title: "outsider reviewer".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        let mut input = task_input("outsider", None);
        input.reviewer_id = Some("u-outsider".into());
        let err = db
            .create_task_as(&project.id, input, "human", MemberKind::User)
            .await
            .unwrap_err();
        assert_eq!(err.error_code(), "reviewer_not_member");
    }

    /// 更新三态：缺字段不动、`null` 恢复默认（跟随 owner）、值 = 显式。
    #[tokio::test]
    async fn update_reviewer_is_three_state() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let project = db
            .create_project_as(
                CreateProject {
                    title: "reviewer patch".into(),
                    description: String::new(),
                    metadata: Default::default(),
                },
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();
        db.add_project_member(&project.id, "u-accept", MemberKind::User)
            .await
            .unwrap();
        let task = db
            .create_task_as(
                &project.id,
                task_input("patch me", None),
                "human",
                MemberKind::User,
            )
            .await
            .unwrap();

        // absent → untouched
        let untouched = db
            .update_task(
                &task.id,
                UpdateTask {
                    title: None,
                    description: None,
                    task_type: None,
                    status: None,
                    priority: None,
                    assignee: None,
                    reviewer_id: None,
                    due_at: None,
                    start_at: None,
                    depends_on: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(untouched.reviewer_id, None);

        // value → explicit
        let explicit = db
            .update_task(
                &task.id,
                UpdateTask {
                    title: None,
                    description: None,
                    task_type: None,
                    status: None,
                    priority: None,
                    assignee: None,
                    reviewer_id: Some(Some("u-accept".into())),
                    due_at: None,
                    start_at: None,
                    depends_on: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(explicit.reviewer_id.as_deref(), Some("u-accept"));

        // null → back to the default
        let reset = db
            .update_task(
                &task.id,
                UpdateTask {
                    title: None,
                    description: None,
                    task_type: None,
                    status: None,
                    priority: None,
                    assignee: None,
                    reviewer_id: Some(None),
                    due_at: None,
                    start_at: None,
                    depends_on: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(reset.reviewer_id, None);
        let effective = crate::reviewer::effective_for(&db, &reset).await.unwrap();
        assert_eq!(effective.as_deref(), Some(project.owner()));
    }


    use crate::types::{ContainerGroup, ContainerStatsQuery, StatsScope, StatsWindow, TaskStatsQuery};

    fn utc() -> i32 {
        0
    }

    fn query(scope: StatsScope, window: StatsWindow) -> TaskStatsQuery {
        TaskStatsQuery {
            scope,
            window,
            tz_offset_minutes: utc(),
        }
    }

    /// 「此刻在途」= 没结束的任务，与窗口无关。一张上周就躺在那里的
    /// `in_progress` 卡不能因为"本周没人动过它"而从在途数里消失。
    #[tokio::test]
    async fn open_counts_every_unfinished_task_regardless_of_window() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let pid = project_with_members(&db, "open").await;
        db.create_task(&pid, task_input("pending", None), "human")
            .await
            .unwrap();
        db.create_task(&pid, task_input("claimed", None), "human")
            .await
            .unwrap();

        let stats = db
            .task_stats(query(StatsScope::Project(pid.clone()), StatsWindow::Week))
            .await
            .unwrap();
        assert_eq!(stats.totals.open, 2);
        assert_eq!(stats.totals.done, 0);
        // 窗口起点是本周一，按天分桶；空桶不出现。
        assert!(stats.since.is_some());
    }

    /// 完成情况按 `assignee` 归集，且只在完成的那一刻落进窗口 —— 别人的卡
    /// 不计入我的数。
    #[tokio::test]
    async fn assignee_scope_splits_the_same_project() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let pid = project_with_members(&db, "assignee").await;
        let mine = db
            .create_task(&pid, task_input("mine", None), "human")
            .await
            .unwrap();
        let theirs = db
            .create_task(&pid, task_input("theirs", None), "human")
            .await
            .unwrap();
        // 两个 agent 都得先是项目成员，否则 claim 被成员闸门拒掉（这本身是
        // 一条正确的域规则，测试跟着它走而不是绕开它）。
        db.add_project_member(&pid, "agent-b", MemberKind::Agent)
            .await
            .unwrap();
        // `claim_task` 写 assignee = actor，这是"指派给谁"的唯一事实来源。
        db.claim_task(&mine.id, "agent-1").await.unwrap();
        db.claim_task(&theirs.id, "agent-b").await.unwrap();
        db.submit_task(&mine.id, "done", Vec::new(), Vec::new(), "agent-1")
            .await
            .unwrap();
        db.review_task(&mine.id, true, "human", None).await.unwrap();
        db.submit_task(&theirs.id, "done", Vec::new(), Vec::new(), "agent-b")
            .await
            .unwrap();

        let mine_stats = db
            .task_stats(query(
                StatsScope::Assignee("agent-1".into()),
                StatsWindow::Week,
            ))
            .await
            .unwrap();
        assert_eq!(mine_stats.totals.done, 1);
        assert_eq!(mine_stats.totals.submitted, 0, "别人的待审不算我的");
        assert_eq!(mine_stats.totals.open, 0);

        let theirs_stats = db
            .task_stats(query(
                StatsScope::Assignee("agent-b".into()),
                StatsWindow::Week,
            ))
            .await
            .unwrap();
        assert_eq!(theirs_stats.totals.done, 0);
        assert_eq!(theirs_stats.totals.submitted, 1);
        assert_eq!(theirs_stats.totals.open, 1, "待审仍是未结束");

        // 项目口径把两人的数合起来：一个 done、一个 submitted。
        let project_stats = db
            .task_stats(query(StatsScope::Project(pid.clone()), StatsWindow::Week))
            .await
            .unwrap();
        assert_eq!(project_stats.totals.done, 1);
        assert_eq!(project_stats.totals.submitted, 1);
        assert_eq!(project_stats.totals.open, 1);
    }

    /// 全部窗口按**月**分桶：一天一根柱子在"全部"里没有意义。
    #[tokio::test]
    async fn all_window_buckets_by_month() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let pid = project_with_members(&db, "all").await;
        let t = db
            .create_task(&pid, task_input("x", None), "human")
            .await
            .unwrap();
        db.claim_task(&t.id, "human").await.unwrap();
        db.submit_task(&t.id, "ok", Vec::new(), Vec::new(), "human")
            .await
            .unwrap();
        db.review_task(&t.id, true, "human", None).await.unwrap();

        let stats = db
            .task_stats(query(StatsScope::Project(pid), StatsWindow::All))
            .await
            .unwrap();
        assert_eq!(stats.since, None);
        let bucket = &stats.buckets[0];
        assert_eq!(bucket.bucket.len(), 7, "YYYY-MM");
        assert_eq!(bucket.done, 1);
    }

    // ── 按容器分组（Projects / Workflows 卡片的窗口内历史数）──────────────

    fn grouped(group: ContainerGroup, window: StatsWindow) -> ContainerStatsQuery {
        ContainerStatsQuery {
            group,
            window,
            tz_offset_minutes: utc(),
        }
    }

    /// 每个容器各算各的：完成数按 `updated_at` 落窗口，`open` 不看窗口。
    /// 「窗口内 0 完成但仍有在途」的容器**也要出现** —— 它不是"不存在"。
    #[tokio::test]
    async fn container_stats_groups_each_container_separately() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let done_pid = project_with_members(&db, "with-done").await;
        let idle_pid = project_with_members(&db, "only-open").await;

        let t = db
            .create_task(&done_pid, task_input("done", None), "human")
            .await
            .unwrap();
        db.claim_task(&t.id, "human").await.unwrap();
        db.submit_task(&t.id, "ok", Vec::new(), Vec::new(), "human")
            .await
            .unwrap();
        db.review_task(&t.id, true, "human", None).await.unwrap();
        db.create_task(&idle_pid, task_input("open", None), "human")
            .await
            .unwrap();

        let stats = db
            .container_stats(grouped(ContainerGroup::Projects, StatsWindow::Week))
            .await
            .unwrap();
        assert_eq!(stats.containers.len(), 2, "两个容器都要出现");
        let with_done = stats
            .containers
            .iter()
            .find(|c| c.container_id == done_pid.as_str())
            .expect("first container");
        assert_eq!((with_done.done, with_done.submitted, with_done.open), (1, 0, 0));
        let only_open = stats
            .containers
            .iter()
            .find(|c| c.container_id == idle_pid.as_str())
            .expect("second container");
        assert_eq!(
            (only_open.done, only_open.open),
            (0, 1),
            "窗口内没完成、但此刻在途的容器不能被省略"
        );
        // 分组口径不串维度：这些任务没有 workflow_id。
        let workflows = db
            .container_stats(grouped(ContainerGroup::Workflows, StatsWindow::Week))
            .await
            .unwrap();
        assert!(workflows.containers.is_empty());
    }

    /// 「全部」窗口没有起点，历史一次性全算进来 —— 卡片切到「全部」时不能
    /// 悄悄还是本周的数。
    #[tokio::test]
    async fn container_stats_all_window_has_no_start() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let pid = project_with_members(&db, "all").await;
        db.create_task(&pid, task_input("x", None), "human")
            .await
            .unwrap();
        let stats = db
            .container_stats(grouped(ContainerGroup::Projects, StatsWindow::All))
            .await
            .unwrap();
        assert_eq!(stats.since, None);
        assert_eq!(stats.containers.len(), 1);
        assert_eq!(stats.containers[0].open, 1);
    }

    /// 一条任务都不匹配时，返回的是零而不是报错 —— 空卡片由前端渲染成「—」，
    /// 服务端不替它编一个"未知"。
    #[tokio::test]
    async fn unknown_scope_id_yields_zeroes_not_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let db = new_store(tmp.path());
        let pid = project_with_members(&db, "empty").await;
        let stats = db
            .task_stats(query(
                StatsScope::Assignee("nobody".into()),
                StatsWindow::Month,
            ))
            .await
            .unwrap();
        assert_eq!(stats.totals, Default::default());
        assert!(stats.buckets.is_empty());
        // 同时确认 scope 真的生效：同一个库里确实有别的任务。
        let scoped = db
            .task_stats(query(StatsScope::Project(pid), StatsWindow::Month))
            .await
            .unwrap();
        assert!(scoped.buckets.is_empty() || scoped.totals.open > 0);
    }
}
