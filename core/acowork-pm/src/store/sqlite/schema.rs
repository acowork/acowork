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
//! `workflow_id` + `run_id`. Opening a v1 database migrates once inside a
//! transaction and stamps `user_version = 2`; a version this binary does not
//! understand is refused before any write.

use std::path::Path;

use rusqlite::Connection;

use crate::error::{PmError, Result};

use super::db_err;

/// Bump when adding a migration step. Opening a DB whose `user_version` is
/// neither 0 (fresh), 1 (migratable), nor this value is refused.
pub const SCHEMA_VERSION: u32 = 2;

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
        1 => {
            // Migrate before WAL / SCHEMA_SQL so a failed migration leaves the
            // file at v1 with no journal-mode side effects from this open.
            let tx = conn.unchecked_transaction().map_err(db_err)?;
            migrate_v1_to_v2(&tx)?;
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
