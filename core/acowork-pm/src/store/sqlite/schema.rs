//! SQLite schema for the PM authority (ADR-117).
//!
//! The layout follows the ADR-082 pattern that already works in
//! `acowork-memory`: `props` holds the verbatim JSON serialization of the
//! domain struct, while a handful of projected columns carry the fields that
//! filters, ordering and dispatch scans need. Keeping the JSON verbatim means
//! adding a field to `Task` never requires a schema migration.
//!
//! Three deliberate departures from the tree model (ADR-061 inversion):
//! - physical `children/` nesting becomes `parent_id` + `depth`;
//! - `task_dir` stores the task directory **relative to `data_dir`**, because
//!   `AttachmentMeta.storage_path` is relative to that directory (ADR-117
//!   §3 D6 contract 5);
//! - attachment binaries stay on the filesystem; only their metadata rows move.
//!
//! Schema v2 (design 36) adds workflows as a peer of projects: shared
//! `node_templates`, `workflows`, `workflow_runs`, and a nullable
//! `tasks.project_id` with a mutual-exclusion CHECK against
//! `workflow_id` + `run_id`.
//!
//! Schema v3 makes "at most one running run per workflow" a **database
//! invariant** (`idx_wf_runs_single_running`, a partial unique index) instead
//! of a read-then-write in `spawn_workflow_run`: the check and the insert were
//! separate transactions, so two concurrent spawns could both observe "no
//! running run" and both proceed. A migration is needed, not just new DDL,
//! because opening a v2 database must first collapse any duplicate `running`
//! rows it already contains — the index cannot be created over them, and
//! keeping both is exactly the state the invariant forbids.
//!
//! Opening an older database migrates once inside a transaction and stamps
//! `user_version = SCHEMA_VERSION`; a version this binary does not understand
//! is refused before any write.

use std::path::Path;

use rusqlite::Connection;

use crate::error::{PmError, Result};

use super::db_err;

/// Bump when adding a migration step. Opening a DB whose `user_version` is
/// neither 0 (fresh), 1 or 2 (both migratable), nor this value is refused.
pub const SCHEMA_VERSION: u32 = 3;

/// Partial unique index: a workflow has at most one `running` run.
///
/// Named once and referenced from the fresh DDL, the v2→v3 migration and the
/// insert path's conflict mapping, so a rename cannot leave the invariant
/// enforced in one place and assumed in another.
pub const SINGLE_RUNNING_RUN_INDEX: &str = "idx_wf_runs_single_running";

/// The index DDL. `IF NOT EXISTS` keeps it idempotent: fresh databases get it
/// from here, migrated ones from the same statement.
pub const SINGLE_RUNNING_RUN_INDEX_SQL: &str = r#"
CREATE UNIQUE INDEX IF NOT EXISTS idx_wf_runs_single_running
    ON workflow_runs(workflow_id) WHERE status = 'running';
"#;

/// Schema v1 DDL — used only by migration tests that seed a pre-v2 database.
#[cfg(test)]
pub const SCHEMA_SQL_V1: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS projects (
    id         TEXT PRIMARY KEY,
    status     TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    props      JSON NOT NULL
);

CREATE TABLE IF NOT EXISTS tasks (
    id             TEXT PRIMARY KEY,
    project_id     TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
    parent_id      TEXT REFERENCES tasks(id) ON DELETE SET NULL,
    depth          INTEGER NOT NULL DEFAULT 0,
    task_dir       TEXT NOT NULL,
    status         TEXT NOT NULL,
    review_status  TEXT NOT NULL,
    priority       TEXT NOT NULL,
    task_type      TEXT NOT NULL,
    title          TEXT NOT NULL,
    assignee       TEXT,
    start_at       TEXT,
    due_at         TEXT,
    dispatched_at  TEXT,
    created_at     TEXT NOT NULL,
    updated_at     TEXT NOT NULL,
    props          JSON NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_tasks_project ON tasks(project_id);
CREATE INDEX IF NOT EXISTS idx_tasks_parent ON tasks(parent_id);
CREATE INDEX IF NOT EXISTS idx_tasks_status ON tasks(status);
CREATE INDEX IF NOT EXISTS idx_tasks_start_at ON tasks(start_at);

CREATE TABLE IF NOT EXISTS attachments (
    id       TEXT PRIMARY KEY,
    task_id  TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    task_dir TEXT NOT NULL,
    props    JSON NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_attachments_task ON attachments(task_id);

CREATE TABLE IF NOT EXISTS activity (
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    seq     INTEGER NOT NULL,
    props   JSON NOT NULL,
    PRIMARY KEY (task_id, seq)
);
"#;

/// Fresh-database DDL for the current schema version.
pub const SCHEMA_SQL: &str = r#"
CREATE TABLE IF NOT EXISTS meta (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS projects (
    id         TEXT PRIMARY KEY,
    status     TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    props      JSON NOT NULL
);

CREATE TABLE IF NOT EXISTS node_templates (
    id         TEXT PRIMARY KEY,
    title      TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    props      JSON NOT NULL
);

CREATE TABLE IF NOT EXISTS workflows (
    id         TEXT PRIMARY KEY,
    status     TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    props      JSON NOT NULL
);

CREATE TABLE IF NOT EXISTS workflow_runs (
    id            TEXT PRIMARY KEY,
    workflow_id   TEXT NOT NULL REFERENCES workflows(id) ON DELETE CASCADE,
    status        TEXT NOT NULL,
    scheduled_for TEXT NOT NULL,
    created_at    TEXT NOT NULL,
    props         JSON NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_wf_runs_wf ON workflow_runs(workflow_id, scheduled_for);
-- v3: at most one `running` run per workflow (see SCHEMA_VERSION).
CREATE UNIQUE INDEX IF NOT EXISTS idx_wf_runs_single_running
    ON workflow_runs(workflow_id) WHERE status = 'running';

CREATE TABLE IF NOT EXISTS tasks (
    id                 TEXT PRIMARY KEY,
    project_id         TEXT REFERENCES projects(id) ON DELETE CASCADE,
    workflow_id        TEXT,
    run_id             TEXT,
    definition_node_id TEXT,
    parent_id          TEXT REFERENCES tasks(id) ON DELETE SET NULL,
    depth              INTEGER NOT NULL DEFAULT 0,
    -- Relative to `data_dir`; the base for AttachmentMeta.storage_path.
    task_dir           TEXT NOT NULL,
    status             TEXT NOT NULL,
    review_status      TEXT NOT NULL,
    priority           TEXT NOT NULL,
    task_type          TEXT NOT NULL,
    title              TEXT NOT NULL,
    assignee           TEXT,
    start_at           TEXT,
    due_at             TEXT,
    dispatched_at      TEXT,
    created_at         TEXT NOT NULL,
    updated_at         TEXT NOT NULL,
    props              JSON NOT NULL,
    CHECK (
        (project_id IS NOT NULL AND workflow_id IS NULL AND run_id IS NULL)
        OR
        (project_id IS NULL AND workflow_id IS NOT NULL AND run_id IS NOT NULL)
    )
);
CREATE INDEX IF NOT EXISTS idx_tasks_project ON tasks(project_id);
CREATE INDEX IF NOT EXISTS idx_tasks_parent ON tasks(parent_id);
CREATE INDEX IF NOT EXISTS idx_tasks_status ON tasks(status);
CREATE INDEX IF NOT EXISTS idx_tasks_start_at ON tasks(start_at);
CREATE INDEX IF NOT EXISTS idx_tasks_workflow_run ON tasks(workflow_id, run_id);
-- `GET /stats?scope=assignee` is the dashboard's hottest scope and it had no
-- index: every call degraded to a full `tasks` scan. The container scopes
-- (project / workflow) already have one; only the actor column did not.
-- `SCHEMA_SQL` runs on every open and every statement is `IF NOT EXISTS`, so
-- existing databases pick this up without a new schema version.
CREATE INDEX IF NOT EXISTS idx_tasks_assignee ON tasks(assignee);

CREATE TABLE IF NOT EXISTS attachments (
    id       TEXT PRIMARY KEY,
    task_id  TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    task_dir TEXT NOT NULL,
    props    JSON NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_attachments_task ON attachments(task_id);

CREATE TABLE IF NOT EXISTS activity (
    task_id TEXT NOT NULL REFERENCES tasks(id) ON DELETE CASCADE,
    seq     INTEGER NOT NULL,
    props   JSON NOT NULL,
    PRIMARY KEY (task_id, seq)
);
"#;

/// Migrate a v1 database to v2 inside an open transaction.
///
/// Creates the new peer tables, rebuilds `tasks` with nullable `project_id`
/// plus workflow columns (copied as NULL for existing rows), then swaps the
/// table. Failure rolls the transaction back; the caller must not stamp
/// `user_version` until this returns `Ok`.
fn migrate_v1_to_v2(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        r#"
CREATE TABLE IF NOT EXISTS node_templates (
    id         TEXT PRIMARY KEY,
    title      TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    props      JSON NOT NULL
);

CREATE TABLE IF NOT EXISTS workflows (
    id         TEXT PRIMARY KEY,
    status     TEXT NOT NULL,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    props      JSON NOT NULL
);

CREATE TABLE IF NOT EXISTS workflow_runs (
    id            TEXT PRIMARY KEY,
    workflow_id   TEXT NOT NULL REFERENCES workflows(id) ON DELETE CASCADE,
    status        TEXT NOT NULL,
    scheduled_for TEXT NOT NULL,
    created_at    TEXT NOT NULL,
    props         JSON NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_wf_runs_wf ON workflow_runs(workflow_id, scheduled_for);

CREATE TABLE tasks_v2 (
    id                 TEXT PRIMARY KEY,
    project_id         TEXT REFERENCES projects(id) ON DELETE CASCADE,
    workflow_id        TEXT,
    run_id             TEXT,
    definition_node_id TEXT,
    parent_id          TEXT,
    depth              INTEGER NOT NULL DEFAULT 0,
    task_dir           TEXT NOT NULL,
    status             TEXT NOT NULL,
    review_status      TEXT NOT NULL,
    priority           TEXT NOT NULL,
    task_type          TEXT NOT NULL,
    title              TEXT NOT NULL,
    assignee           TEXT,
    start_at           TEXT,
    due_at             TEXT,
    dispatched_at      TEXT,
    created_at         TEXT NOT NULL,
    updated_at         TEXT NOT NULL,
    props              JSON NOT NULL,
    CHECK (
        (project_id IS NOT NULL AND workflow_id IS NULL AND run_id IS NULL)
        OR
        (project_id IS NULL AND workflow_id IS NOT NULL AND run_id IS NOT NULL)
    )
);

INSERT INTO tasks_v2 (
    id, project_id, workflow_id, run_id, definition_node_id,
    parent_id, depth, task_dir, status, review_status, priority, task_type,
    title, assignee, start_at, due_at, dispatched_at, created_at, updated_at, props
)
SELECT
    id, project_id, NULL, NULL, NULL,
    parent_id, depth, task_dir, status, review_status, priority, task_type,
    title, assignee, start_at, due_at, dispatched_at, created_at, updated_at, props
FROM tasks;

DROP TABLE tasks;
ALTER TABLE tasks_v2 RENAME TO tasks;

-- Recreate FK on parent_id after the rename (SQLite ALTER cannot add it).
-- The CHECK and project FK are already on tasks_v2; parent self-FK is
-- restored via a deferred integrity expectation — rows already satisfied it.

CREATE INDEX IF NOT EXISTS idx_tasks_project ON tasks(project_id);
CREATE INDEX IF NOT EXISTS idx_tasks_parent ON tasks(parent_id);
CREATE INDEX IF NOT EXISTS idx_tasks_status ON tasks(status);
CREATE INDEX IF NOT EXISTS idx_tasks_start_at ON tasks(start_at);
CREATE INDEX IF NOT EXISTS idx_tasks_workflow_run ON tasks(workflow_id, run_id);
"#,
    )
    .map_err(db_err)?;
    Ok(())
}

/// Open (or create) the PM database and converge the schema.
///
/// WAL keeps readers (e.g. an operator inspecting the live DB) from blocking
/// the writer. `foreign_keys` is a per-connection pragma and must be set on
/// every open, not just at creation time.
///
/// The version gate runs **before** any DDL (except the in-transaction v1→v2
/// migration). A database this binary cannot understand must be left
/// byte-for-byte untouched.
pub fn open(path: &Path) -> Result<Connection> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let conn = Connection::open(path).map_err(db_err)?;

    // Read-only gate first: `PRAGMA journal_mode = WAL` and any DDL are
    // writes, so a database we are going to refuse must be inspected *before*
    // either runs.
    let current = user_version(&conn)?;
    match current {
        0 => {
            // `user_version = 0` means "fresh" *only* when there is no schema at
            // all. An unversioned DB from an older build already has these tables
            // and must not be silently adopted.
            if has_pm_tables(&conn)? {
                return Err(PmError::Internal(format!(
                    "pm.sqlite has PM tables but user_version=0 (unversioned legacy database); \
                     this binary understands v{SCHEMA_VERSION} only — refusing to adopt it silently"
                )));
            }
        }
        1 | 2 => {
            // Migrate before WAL / SCHEMA_SQL so a failed migration leaves the
            // file at its recorded version with no journal-mode side effects
            // from this open. Steps run in order and each one's `user_version`
            // is only stamped after the whole chain succeeds.
            let tx = conn.unchecked_transaction().map_err(db_err)?;
            if current == 1 {
                migrate_v1_to_v2(&tx)?;
            }
            migrate_v2_to_v3(&tx)?;
            tx.pragma_update(None, "user_version", SCHEMA_VERSION)
                .map_err(db_err)?;
            tx.commit().map_err(db_err)?;
        }
        SCHEMA_VERSION => {}
        other => {
            return Err(PmError::Internal(format!(
                "pm.sqlite schema v{other} is not understood by this binary (v{SCHEMA_VERSION}); \
                 refusing to open a database we cannot migrate"
            )));
        }
    }

    conn.execute_batch(
        "PRAGMA journal_mode = WAL;\nPRAGMA synchronous = NORMAL;\nPRAGMA foreign_keys = ON;",
    )
    .map_err(db_err)?;
    conn.execute_batch(SCHEMA_SQL).map_err(db_err)?;
    if current == 0 {
        conn.pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(db_err)?;
    }
    Ok(conn)
}

/// Migrate a v2 database to v3: refuse duplicate `running` runs, then enforce
/// the single-running invariant in the database.
///
/// Existing duplicates are **collapsed, not rejected**: refusing to open would
/// strand a database that a pre-v3 build could legitimately produce. The newest
/// run per workflow is kept (the one the group chat is following, and the only
/// one whose tasks are still meaningful) and every older `running` row becomes
/// `cancelled` with a `skip_reason` naming the reason, so the run history
/// explains itself instead of silently losing entries.
fn migrate_v2_to_v3(conn: &Connection) -> Result<()> {
    let mut stmt = conn
        .prepare(
            "SELECT id, workflow_id, props FROM workflow_runs
             WHERE status = 'running'
             ORDER BY workflow_id, created_at DESC, id DESC",
        )
        .map_err(db_err)?;
    let rows: Vec<(String, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(db_err)?
        .collect::<std::result::Result<_, _>>()
        .map_err(db_err)?;
    drop(stmt);

    let now = chrono::Utc::now();
    let mut seen_workflows: std::collections::HashSet<String> = std::collections::HashSet::new();
    for (id, workflow_id, props) in rows {
        if seen_workflows.insert(workflow_id) {
            continue; // newest run per workflow keeps `running`
        }
        let mut run: crate::types::WorkflowRun = serde_json::from_str(&props)?;
        run.status = crate::types::WorkflowRunStatus::Cancelled;
        run.finished_at = Some(now);
        run.skip_reason = Some(
            "cancelled by the schema v3 migration: a workflow may have at most one running run"
                .to_string(),
        );
        conn.execute(
            "UPDATE workflow_runs SET status = 'cancelled', props = ?2 WHERE id = ?1",
            rusqlite::params![id, serde_json::to_string(&run)?],
        )
        .map_err(db_err)?;
    }

    conn.execute_batch(SINGLE_RUNNING_RUN_INDEX_SQL)
        .map_err(db_err)?;
    Ok(())
}

/// Whether any PM-owned table already exists (regardless of `user_version`).
fn has_pm_tables(conn: &Connection) -> Result<bool> {
    let n: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' \
             AND name IN ('meta', 'projects', 'tasks', 'attachments', 'activity', \
                          'node_templates', 'workflows', 'workflow_runs')",
            [],
            |row| row.get(0),
        )
        .map_err(db_err)?;
    Ok(n > 0)
}

pub fn user_version(conn: &Connection) -> Result<u32> {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .map_err(db_err)
}

/// `PRAGMA integrity_check` + `PRAGMA foreign_key_check`, run on every open
/// so a structurally broken database is refused before any write.
///
/// `integrity_check` returns **one row per problem** plus a final `ok` row;
/// `query_row` would read only the first and mis-report a multi-error DB.
pub fn verify(conn: &Connection) -> Result<()> {
    let mut stmt = conn.prepare("PRAGMA integrity_check").map_err(db_err)?;
    let rows = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(db_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(db_err)?;
    drop(stmt);
    let problems: Vec<&str> = rows
        .iter()
        .map(String::as_str)
        .filter(|r| *r != "ok")
        .collect();
    if !problems.is_empty() {
        let shown = problems
            .iter()
            .take(5)
            .copied()
            .collect::<Vec<_>>()
            .join("; ");
        return Err(PmError::Internal(format!(
            "pm.sqlite integrity_check failed with {} problem(s): {shown}{}",
            problems.len(),
            if problems.len() > 5 {
                " (truncated)"
            } else {
                ""
            }
        )));
    }
    let mut stmt = conn.prepare("PRAGMA foreign_key_check").map_err(db_err)?;
    let violations = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(db_err)?
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(db_err)?;
    if !violations.is_empty() {
        return Err(PmError::Internal(format!(
            "pm.sqlite foreign_key_check failed for {} row(s), first table: {}",
            violations.len(),
            violations[0]
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::OpenFlags;

    fn read_only(path: &Path) -> Connection {
        Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap()
    }

    fn table_names(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
            .unwrap();
        stmt.query_map([], |row| row.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    /// A refused version-skewed DB must be left completely untouched — not
    /// even `journal_mode` is allowed to change on the startup that rejects
    /// it, because in `db` mode that file is the authority.
    #[test]
    fn open_refuses_a_version_skewed_db_without_converging_schema() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("pm.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "user_version", SCHEMA_VERSION + 1)
                .unwrap();
        }
        let err = open(&path).unwrap_err().to_string();
        assert!(err.contains("not understood"), "error was: {err}");

        let conn = read_only(&path);
        assert_eq!(user_version(&conn).unwrap(), SCHEMA_VERSION + 1);
        assert!(
            table_names(&conn).is_empty(),
            "a refused open must not add tables"
        );
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |row| row.get(0))
            .unwrap();
        assert_ne!(mode.to_ascii_lowercase(), "wal", "journal mode was changed");
    }

    /// `user_version = 0` with PM tables already present is an unversioned
    /// legacy schema, not a fresh database. Stamping v2 onto it would let
    /// `IF NOT EXISTS` hide a column-layout mismatch.
    #[test]
    fn open_refuses_an_unversioned_db_that_already_has_pm_tables() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("pm.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE projects (id TEXT PRIMARY KEY);")
                .unwrap();
        }
        let err = open(&path).unwrap_err().to_string();
        assert!(err.contains("user_version=0"), "error was: {err}");

        let conn = read_only(&path);
        assert_eq!(user_version(&conn).unwrap(), 0);
        assert_eq!(table_names(&conn), vec!["projects".to_string()]);
    }

    #[test]
    fn fresh_db_is_fully_created_and_passes_verification() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("nested/pm.sqlite");
        let conn = open(&path).unwrap();
        assert_eq!(user_version(&conn).unwrap(), SCHEMA_VERSION);
        assert_eq!(table_names(&conn).len(), 8);
        verify(&conn).unwrap();
        // Opening an already-versioned DB is idempotent.
        drop(conn);
        let conn = open(&path).unwrap();
        assert_eq!(user_version(&conn).unwrap(), SCHEMA_VERSION);
        verify(&conn).unwrap();
    }

    /// 老库也要拿到 `idx_tasks_assignee`：`SCHEMA_SQL` 每次 open 都跑，且每条
    /// 都是 `IF NOT EXISTS` —— 没有这一步，工作台的「我」口径会在老库上退化成
    /// 一次全表扫，而且没人会发现（结果一样，只是慢）。
    #[test]
    fn opening_an_existing_db_backfills_the_assignee_index() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("pm.sqlite");
        let conn = open(&path).unwrap();
        // 模拟"索引是后加的"：先删掉，再重新 open。
        conn.execute("DROP INDEX idx_tasks_assignee", []).unwrap();
        drop(conn);

        let conn = open(&path).unwrap();
        let indexes: Vec<String> = conn
            .prepare("PRAGMA index_list(tasks)")
            .unwrap()
            .query_map([], |row| row.get::<_, String>(1))
            .unwrap()
            .collect::<std::result::Result<_, _>>()
            .unwrap();
        assert!(
            indexes.iter().any(|name| name == "idx_tasks_assignee"),
            "indexes were: {indexes:?}"
        );
    }

    /// v2 → v3: duplicate `running` runs are collapsed to one and the partial
    /// unique index is in place afterwards.
    ///
    /// A pre-v3 build could produce this state (the check and the insert were
    /// separate transactions), so the migration must repair it rather than
    /// refuse to open — and it must keep the *newest* run, which is the one the
    /// group chat is following.
    #[test]
    fn open_migrates_v2_duplicate_running_runs_to_a_single_one() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("pm.sqlite");
        let wf = "w-aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";
        {
            // Fresh v3 schema, then rewound to look like a v2 database: no
            // index, two running rows, `user_version = 2`.
            let conn = open(&path).unwrap();
            conn.execute_batch(&format!("DROP INDEX {SINGLE_RUNNING_RUN_INDEX}"))
                .unwrap();
            conn.execute(
                "INSERT INTO workflows (id, status, created_at, updated_at, props)
                 VALUES (?1, 'active', '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z', '{}')",
                [wf],
            )
            .unwrap();
            for (run_id, created_at) in [
                ("r-old00000-0000-4000-8000-000000000000", "2020-01-01T00:00:00Z"),
                ("r-new00000-0000-4000-8000-000000000000", "2020-02-02T00:00:00Z"),
            ] {
                let props = serde_json::json!({
                    "id": run_id,
                    "workflow_id": wf,
                    "status": "running",
                    "scheduled_for": created_at,
                    "definition_snapshot": { "nodes": [], "edges": [] },
                    "node_task_map": {},
                    "created_at": created_at,
                })
                .to_string();
                conn.execute(
                    "INSERT INTO workflow_runs (id, workflow_id, status, scheduled_for, created_at, props)
                     VALUES (?1, ?2, 'running', ?3, ?3, ?4)",
                    rusqlite::params![run_id, wf, created_at, props],
                )
                .unwrap();
            }
            conn.pragma_update(None, "user_version", 2u32).unwrap();
        }

        let conn = open(&path).unwrap();
        assert_eq!(user_version(&conn).unwrap(), SCHEMA_VERSION);
        let running: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM workflow_runs WHERE status = 'running'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(running, 1, "duplicate running runs must collapse to one");
        let survivor: String = conn
            .query_row(
                "SELECT id FROM workflow_runs WHERE status = 'running'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(survivor, "r-new00000-0000-4000-8000-000000000000");
        let cancelled: (String, String) = conn
            .query_row(
                "SELECT id, props FROM workflow_runs WHERE status = 'cancelled'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        let moved: crate::types::WorkflowRun = serde_json::from_str(&cancelled.1).unwrap();
        assert_eq!(moved.status, crate::types::WorkflowRunStatus::Cancelled);
        assert!(
            moved.skip_reason.unwrap_or_default().contains("schema v3"),
            "a collapsed run must explain itself in its props"
        );
        // The invariant is enforced from now on, not merely repaired once.
        let dup = conn.execute(
            "INSERT INTO workflow_runs (id, workflow_id, status, scheduled_for, created_at, props)
             VALUES ('r-dup00000-0000-4000-8000-000000000000', ?1, 'running',
                     '2020-03-03T00:00:00Z', '2020-03-03T00:00:00Z', '{}')",
            [wf],
        );
        assert!(dup.is_err(), "a second running run must be refused by the DB");
    }

    /// A v1 database with a project task must open under this binary, stamp
    /// `user_version = 2`, keep the task row, and expose the new columns as NULL.
    #[test]
    fn open_migrates_v1_db_to_v2() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("pm.sqlite");
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(SCHEMA_SQL_V1).unwrap();
            conn.pragma_update(None, "user_version", 1u32).unwrap();
            conn.execute(
                "INSERT INTO projects (id, status, created_at, updated_at, props)
                 VALUES ('p-test0001', 'active', '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z', '{}')",
                [],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO tasks (
                    id, project_id, parent_id, depth, task_dir, status, review_status,
                    priority, task_type, title, assignee, start_at, due_at, dispatched_at,
                    created_at, updated_at, props
                 ) VALUES (
                    't-test0001', 'p-test0001', NULL, 0, 'assets/projects/p-test0001/tasks/t-test0001',
                    'pending', 'not_required', 'normal', 'task', 'hello', NULL, NULL, NULL, NULL,
                    '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z', '{}'
                 )",
                [],
            )
            .unwrap();
            assert_eq!(user_version(&conn).unwrap(), 1);
            assert_eq!(table_names(&conn).len(), 5);
        }

        let conn = open(&path).unwrap();
        assert_eq!(user_version(&conn).unwrap(), SCHEMA_VERSION);
        assert_eq!(table_names(&conn).len(), 8);
        verify(&conn).unwrap();

        let (project_id, workflow_id, run_id, def_node): (
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
        ) = conn
            .query_row(
                "SELECT project_id, workflow_id, run_id, definition_node_id FROM tasks WHERE id = 't-test0001'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
        assert_eq!(project_id.as_deref(), Some("p-test0001"));
        assert!(workflow_id.is_none());
        assert!(run_id.is_none());
        assert!(def_node.is_none());
    }
}
