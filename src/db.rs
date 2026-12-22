//! SQLite storage: connection setup, schema migrations and the small set of
//! write/read helpers shared by every subcommand.
//!
//! Aggregation lives in `analytics.rs`; this module only stores raw rows.

use std::fmt;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use chrono::{DateTime, NaiveDateTime, Timelike, Utc};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};

/// Overrides the database location (used by tests and for ad-hoc inspection).
pub const DB_PATH_ENV: &str = "DEVMEM_DB";

/// Format of SQLite's `CURRENT_TIMESTAMP` (UTC). All DATETIME columns use it.
pub const SQLITE_TS_FORMAT: &str = "%Y-%m-%d %H:%M:%S";

/// Schema migrations, applied in order. `PRAGMA user_version` records how many
/// have run. Never edit a released entry; append a new one instead.
const MIGRATIONS: &[&str] = &[
    // v1: initial schema (docs/spec.md 3.1)
    r#"
CREATE TABLE IF NOT EXISTS runs (
    id TEXT PRIMARY KEY,
    agent TEXT NOT NULL
        CHECK (agent IN ('claude', 'codex', 'other')),
    project TEXT NOT NULL,
    branch TEXT,
    start_commit TEXT,
    end_commit TEXT,
    title TEXT,
    mode TEXT NOT NULL DEFAULT 'edit'
        CHECK (mode IN ('plan', 'edit', 'review', 'other')),
    status TEXT NOT NULL DEFAULT 'running'
        CHECK (status IN ('running', 'completed', 'aborted')),
    rules_hash TEXT,
    rules_bytes INTEGER NOT NULL DEFAULT 0,
    lines_added INTEGER NOT NULL DEFAULT 0,
    lines_deleted INTEGER NOT NULL DEFAULT 0,
    started_at DATETIME DEFAULT CURRENT_TIMESTAMP,
    ended_at DATETIME
);

CREATE TABLE IF NOT EXISTS raw_otel_events (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    run_id TEXT NOT NULL REFERENCES runs(id) ON DELETE CASCADE,
    agent_session_id TEXT,
    agent TEXT NOT NULL,
    signal TEXT NOT NULL
        CHECK (signal IN ('logs', 'metrics')),
    event_name TEXT,
    payload_json TEXT NOT NULL,
    received_at DATETIME DEFAULT CURRENT_TIMESTAMP
);

CREATE TABLE IF NOT EXISTS annotations (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project TEXT,
    category TEXT NOT NULL DEFAULT 'workflow'
        CHECK (category IN ('rules', 'workflow', 'tool', 'model', 'other')),
    note TEXT NOT NULL,
    created_at DATETIME DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX IF NOT EXISTS idx_runs_started_at ON runs(started_at);
CREATE INDEX IF NOT EXISTS idx_runs_group ON runs(agent, project, mode, rules_hash);
CREATE INDEX IF NOT EXISTS idx_raw_otel_run ON raw_otel_events(run_id, agent_session_id, signal);
CREATE INDEX IF NOT EXISTS idx_raw_otel_event_name ON raw_otel_events(event_name, received_at);
CREATE INDEX IF NOT EXISTS idx_annotations_created_at ON annotations(created_at);
"#,
    // v2: launch directory relative to the repository root ("" = root; NULL
    // outside git). rules_hash depends on it, so rule changes are compared
    // per (project, workdir) (docs/spec.md 3.2).
    r#"
ALTER TABLE runs ADD COLUMN workdir TEXT;
"#,
];

/// Defines a string-backed enum that mirrors a CHECK constraint.
macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, clap::ValueEnum)]
        #[serde(rename_all = "lowercase")]
        #[value(rename_all = "lowercase")]
        pub enum $name { $($variant),+ }

        impl $name {
            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl FromStr for $name {
            type Err = anyhow::Error;

            fn from_str(s: &str) -> Result<Self> {
                match s {
                    $($text => Ok($name::$variant),)+
                    _ => bail!(concat!("invalid ", stringify!($name), ": {}"), s),
                }
            }
        }
    };
}

text_enum!(
    /// `runs.agent`
    Agent { Claude => "claude", Codex => "codex", Other => "other" }
);
text_enum!(
    /// `runs.mode`
    Mode { Plan => "plan", Edit => "edit", Review => "review", Other => "other" }
);
text_enum!(
    /// `runs.status`
    RunStatus { Running => "running", Completed => "completed", Aborted => "aborted" }
);
text_enum!(
    /// `raw_otel_events.signal`
    Signal { Logs => "logs", Metrics => "metrics" }
);
text_enum!(
    /// `annotations.category`
    Category { Rules => "rules", Workflow => "workflow", Tool => "tool", Model => "model", Other => "other" }
);

/// Resolves the database path: `$DEVMEM_DB`, else `$HOME/.local/share/devmem/memory.db`.
pub fn default_path() -> Result<PathBuf> {
    if let Some(path) = std::env::var_os(DB_PATH_ENV).filter(|p| !p.is_empty()) {
        return Ok(PathBuf::from(path));
    }
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home).join(".local/share/devmem/memory.db"))
}

/// Opens the default database (see [`default_path`]).
pub fn open_default() -> Result<Connection> {
    open(&default_path()?)
}

/// Opens (creating if needed) the database at `path`, applies the required
/// PRAGMAs and runs pending migrations.
pub fn open(path: &Path) -> Result<Connection> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir)
            .with_context(|| format!("failed to create {}", dir.display()))?;
    }
    let mut conn = Connection::open(path)
        .with_context(|| format!("failed to open database {}", path.display()))?;
    configure(&conn)?;
    migrate(&mut conn)?;
    Ok(conn)
}

/// PRAGMAs required on every connection (several `devmem run` write at once).
fn configure(conn: &Connection) -> Result<()> {
    conn.busy_timeout(Duration::from_millis(3000))?;
    // journal_mode returns the resulting mode as a row.
    let _mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |r| r.get(0))?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")?;
    Ok(())
}

fn migrate(conn: &mut Connection) -> Result<()> {
    migrate_with(conn, MIGRATIONS)
}

fn user_version(conn: &Connection) -> Result<usize> {
    let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    Ok(usize::try_from(v).unwrap_or(usize::MAX))
}

/// Applies pending `migrations`. Several `devmem run` may start at once after
/// an upgrade, so the version is re-read inside an IMMEDIATE transaction
/// (which takes the write lock): a second process waits, then sees the new
/// version and applies nothing.
fn migrate_with(conn: &mut Connection, migrations: &[&str]) -> Result<()> {
    let check = |current: usize| {
        if current > migrations.len() {
            bail!(
                "database schema v{current} is newer than this devmem (v{}); upgrade devmem",
                migrations.len()
            );
        }
        Ok(())
    };
    let current = user_version(conn)?;
    check(current)?;
    if current == migrations.len() {
        return Ok(());
    }
    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let current = user_version(&tx)?;
    check(current)?;
    for (i, sql) in migrations.iter().enumerate().skip(current) {
        tx.execute_batch(sql)
            .with_context(|| format!("migration v{} failed", i + 1))?;
    }
    tx.pragma_update(None, "user_version", i64::try_from(migrations.len())?)?;
    tx.commit()?;
    Ok(())
}

/// Formats a UTC time the way SQLite's `CURRENT_TIMESTAMP` does, so it can be
/// compared with DATETIME columns as text.
pub fn to_sqlite_ts(t: DateTime<Utc>) -> String {
    t.format(SQLITE_TS_FORMAT).to_string()
}

/// Upper bound for a half-open `[from, to)` filter on DATETIME columns.
/// Stored values are truncated to whole seconds, so a row written during the
/// current second must still count as before `to`: round `to` up.
fn upper_bound_ts(to: DateTime<Utc>) -> String {
    let floor = to.with_nanosecond(0).unwrap_or(to);
    to_sqlite_ts(if floor < to {
        floor + chrono::Duration::seconds(1)
    } else {
        to
    })
}

/// Parses a DATETIME column value written by `CURRENT_TIMESTAMP`.
pub fn parse_sqlite_ts(s: &str) -> Option<DateTime<Utc>> {
    NaiveDateTime::parse_from_str(s, SQLITE_TS_FORMAT)
        .ok()
        .map(|t| t.and_utc())
}

// ---------------------------------------------------------------------------
// runs
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct NewRun<'a> {
    pub id: &'a str,
    pub agent: Agent,
    pub project: &'a str,
    pub branch: Option<&'a str>,
    pub start_commit: Option<&'a str>,
    pub title: Option<&'a str>,
    pub mode: Mode,
    pub rules_hash: Option<&'a str>,
    pub rules_bytes: i64,
    pub workdir: Option<&'a str>,
}

pub fn insert_run(conn: &Connection, run: &NewRun<'_>) -> Result<()> {
    conn.execute(
        "INSERT INTO runs (id, agent, project, branch, start_commit, title, mode, status, rules_hash, rules_bytes, workdir)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'running', ?8, ?9, ?10)",
        params![
            run.id,
            run.agent.as_str(),
            run.project,
            run.branch,
            run.start_commit,
            run.title,
            run.mode.as_str(),
            run.rules_hash,
            run.rules_bytes,
            run.workdir,
        ],
    )?;
    Ok(())
}

#[derive(Debug, Clone)]
pub struct FinishRun<'a> {
    pub status: RunStatus,
    pub end_commit: Option<&'a str>,
    pub lines_added: i64,
    pub lines_deleted: i64,
    /// Replaces `mode` when set (auto-detected `plan`).
    pub mode: Option<Mode>,
}

pub fn finish_run(conn: &Connection, id: &str, fin: &FinishRun<'_>) -> Result<()> {
    let n = conn.execute(
        "UPDATE runs
            SET status = ?2, end_commit = ?3, lines_added = ?4, lines_deleted = ?5,
                mode = COALESCE(?6, mode), ended_at = CURRENT_TIMESTAMP
          WHERE id = ?1",
        params![
            id,
            fin.status.as_str(),
            fin.end_commit,
            fin.lines_added,
            fin.lines_deleted,
            fin.mode.map(Mode::as_str),
        ],
    )?;
    if n == 0 {
        bail!("run {id} not found");
    }
    Ok(())
}

/// Removes a run (and, via ON DELETE CASCADE, its events).
pub fn delete_run(conn: &Connection, id: &str) -> Result<()> {
    conn.execute("DELETE FROM runs WHERE id = ?1", [id])?;
    Ok(())
}

/// Edits the user-editable fields of a run. Returns false if the run does not exist.
/// `title: Some(None)` clears the title.
pub fn update_run(
    conn: &Connection,
    id: &str,
    mode: Option<Mode>,
    title: Option<Option<&str>>,
) -> Result<bool> {
    let n = conn.execute(
        "UPDATE runs
            SET mode = COALESCE(?2, mode),
                title = CASE WHEN ?3 THEN ?4 ELSE title END
          WHERE id = ?1",
        params![id, mode.map(Mode::as_str), title.is_some(), title.flatten()],
    )?;
    Ok(n > 0)
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Run {
    pub id: String,
    pub agent: Agent,
    pub project: String,
    pub branch: Option<String>,
    pub start_commit: Option<String>,
    pub end_commit: Option<String>,
    pub title: Option<String>,
    pub mode: Mode,
    pub status: RunStatus,
    pub rules_hash: Option<String>,
    pub rules_bytes: i64,
    pub lines_added: i64,
    pub lines_deleted: i64,
    pub started_at: DateTime<Utc>,
    pub ended_at: Option<DateTime<Utc>>,
    pub workdir: Option<String>,
}

const RUN_COLUMNS: &str =
    "id, agent, project, branch, start_commit, end_commit, title, mode, status,
     rules_hash, rules_bytes, lines_added, lines_deleted, started_at, ended_at, workdir";

fn run_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Run> {
    fn text_enum<T: FromStr>(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<T> {
        let s: String = row.get(idx)?;
        s.parse().map_err(|_| {
            rusqlite::Error::FromSqlConversionFailure(
                idx,
                rusqlite::types::Type::Text,
                format!("unexpected value {s:?}").into(),
            )
        })
    }
    fn ts(row: &rusqlite::Row<'_>, idx: usize) -> rusqlite::Result<Option<DateTime<Utc>>> {
        Ok(row
            .get::<_, Option<String>>(idx)?
            .as_deref()
            .and_then(parse_sqlite_ts))
    }
    Ok(Run {
        id: row.get(0)?,
        agent: text_enum(row, 1)?,
        project: row.get(2)?,
        branch: row.get(3)?,
        start_commit: row.get(4)?,
        end_commit: row.get(5)?,
        title: row.get(6)?,
        mode: text_enum(row, 7)?,
        status: text_enum(row, 8)?,
        rules_hash: row.get(9)?,
        rules_bytes: row.get(10)?,
        lines_added: row.get(11)?,
        lines_deleted: row.get(12)?,
        started_at: ts(row, 13)?.unwrap_or(DateTime::UNIX_EPOCH),
        ended_at: ts(row, 14)?,
        workdir: row.get(15)?,
    })
}

pub fn get_run(conn: &Connection, id: &str) -> Result<Option<Run>> {
    let sql = format!("SELECT {RUN_COLUMNS} FROM runs WHERE id = ?1");
    Ok(conn.query_row(&sql, [id], run_from_row).optional()?)
}

/// Runs started in `[from, to)`, oldest first. `project` filters when set.
pub fn list_runs(
    conn: &Connection,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    project: Option<&str>,
) -> Result<Vec<Run>> {
    let sql = format!(
        "SELECT {RUN_COLUMNS} FROM runs
          WHERE started_at >= ?1 AND started_at < ?2 AND (?3 IS NULL OR project = ?3)
          ORDER BY started_at, id"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(
        params![to_sqlite_ts(from), upper_bound_ts(to), project],
        run_from_row,
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Distinct project names, alphabetically.
pub fn list_projects(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn.prepare("SELECT DISTINCT project FROM runs ORDER BY project")?;
    let rows = stmt.query_map([], |r| r.get(0))?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

// ---------------------------------------------------------------------------
// raw_otel_events
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
pub struct NewEvent<'a> {
    pub run_id: &'a str,
    pub agent_session_id: Option<&'a str>,
    pub agent: Agent,
    pub signal: Signal,
    pub event_name: Option<&'a str>,
    pub payload_json: &'a str,
}

/// Inserts events in one transaction (one OTLP request = one batch).
pub fn insert_events(conn: &mut Connection, events: &[NewEvent<'_>]) -> Result<()> {
    let tx = conn.transaction()?;
    {
        let mut stmt = tx.prepare_cached(
            "INSERT INTO raw_otel_events (run_id, agent_session_id, agent, signal, event_name, payload_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for e in events {
            stmt.execute(params![
                e.run_id,
                e.agent_session_id,
                e.agent.as_str(),
                e.signal.as_str(),
                e.event_name,
                e.payload_json,
            ])?;
        }
    }
    tx.commit()?;
    Ok(())
}

#[derive(Debug, Clone, PartialEq)]
pub struct RawEvent {
    pub id: i64,
    pub run_id: String,
    pub agent_session_id: Option<String>,
    pub agent: String,
    pub signal: Signal,
    pub event_name: Option<String>,
    pub payload_json: String,
    pub received_at: DateTime<Utc>,
}

/// All raw events of the given runs, in insertion order.
pub fn events_for_runs(conn: &Connection, run_ids: &[&str]) -> Result<Vec<RawEvent>> {
    let mut out = Vec::new();
    let mut stmt = conn.prepare_cached(
        "SELECT id, run_id, agent_session_id, agent, signal, event_name, payload_json, received_at
           FROM raw_otel_events WHERE run_id = ?1 ORDER BY id",
    )?;
    for run_id in run_ids {
        let rows = stmt.query_map([run_id], |row| {
            let signal: String = row.get(4)?;
            let received_at: String = row.get(7)?;
            Ok(RawEvent {
                id: row.get(0)?,
                run_id: row.get(1)?,
                agent_session_id: row.get(2)?,
                agent: row.get(3)?,
                signal: if signal == "metrics" {
                    Signal::Metrics
                } else {
                    Signal::Logs
                },
                event_name: row.get(5)?,
                payload_json: row.get(6)?,
                received_at: parse_sqlite_ts(&received_at).unwrap_or(DateTime::UNIX_EPOCH),
            })
        })?;
        for row in rows {
            out.push(row?);
        }
    }
    Ok(out)
}

/// Deletes raw events received more than `days` days ago, then reclaims space.
/// Returns the number of deleted rows.
pub fn prune_events(conn: &Connection, days: u32) -> Result<usize> {
    let cutoff = Utc::now() - chrono::Duration::days(i64::from(days));
    let n = conn.execute(
        "DELETE FROM raw_otel_events WHERE received_at < ?1",
        [to_sqlite_ts(cutoff)],
    )?;
    conn.execute_batch("VACUUM;")?;
    // Shrink the WAL file as well; otherwise the freed pages stay on disk.
    let _: (i64, i64, i64) = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?))
    })?;
    Ok(n)
}

// ---------------------------------------------------------------------------
// annotations
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Annotation {
    pub id: i64,
    pub project: Option<String>,
    pub category: Category,
    pub note: String,
    pub created_at: DateTime<Utc>,
}

pub fn insert_annotation(
    conn: &Connection,
    project: Option<&str>,
    category: Category,
    note: &str,
) -> Result<i64> {
    if note.trim().is_empty() {
        bail!("note must not be empty");
    }
    conn.execute(
        "INSERT INTO annotations (project, category, note) VALUES (?1, ?2, ?3)",
        params![project, category.as_str(), note],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Annotations created in `[from, to)`, oldest first. With `project`, global
/// annotations (`project IS NULL`) are included as well.
pub fn list_annotations(
    conn: &Connection,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    project: Option<&str>,
) -> Result<Vec<Annotation>> {
    let mut stmt = conn.prepare(
        "SELECT id, project, category, note, created_at FROM annotations
          WHERE created_at >= ?1 AND created_at < ?2
            AND (?3 IS NULL OR project IS NULL OR project = ?3)
          ORDER BY created_at, id",
    )?;
    let rows = stmt.query_map(
        params![to_sqlite_ts(from), upper_bound_ts(to), project],
        |row| {
            let category: String = row.get(2)?;
            let created_at: String = row.get(4)?;
            Ok(Annotation {
                id: row.get(0)?,
                project: row.get(1)?,
                category: category.parse().unwrap_or(Category::Other),
                note: row.get(3)?,
                created_at: parse_sqlite_ts(&created_at).unwrap_or(DateTime::UNIX_EPOCH),
            })
        },
    )?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

/// Returns false if no annotation had that id.
pub fn delete_annotation(conn: &Connection, id: i64) -> Result<bool> {
    Ok(conn.execute("DELETE FROM annotations WHERE id = ?1", [id])? > 0)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A fresh on-disk database (WAL needs a real file).
    pub(crate) fn temp_db() -> (tempfile::TempDir, Connection) {
        let dir = tempfile::tempdir().unwrap();
        let conn = open(&dir.path().join("nested/memory.db")).unwrap();
        (dir, conn)
    }

    pub(crate) fn sample_run(id: &str) -> NewRun<'_> {
        NewRun {
            id,
            agent: Agent::Claude,
            project: "devmem",
            branch: Some("main"),
            start_commit: Some("abc123"),
            title: None,
            mode: Mode::Edit,
            rules_hash: Some("9f3a1c000000"),
            rules_bytes: 4200,
            workdir: Some(""),
        }
    }

    #[test]
    fn open_creates_parent_dir_and_sets_pragmas() {
        let (dir, conn) = temp_db();
        assert!(dir.path().join("nested/memory.db").exists());
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");
        let fk: i64 = conn
            .query_row("PRAGMA foreign_keys", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fk, 1);
        let timeout: i64 = conn
            .query_row("PRAGMA busy_timeout", [], |r| r.get(0))
            .unwrap();
        assert_eq!(timeout, 3000);
    }

    #[test]
    fn migrations_are_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        drop(open(&path).unwrap());
        let conn = open(&path).unwrap();
        let version: i64 = conn
            .query_row("PRAGMA user_version", [], |r| r.get(0))
            .unwrap();
        assert_eq!(version as usize, MIGRATIONS.len());
    }

    #[test]
    fn concurrent_migrations_apply_once() {
        // v2 is not idempotent: applying it twice would fail.
        let v2 = "ALTER TABLE runs ADD COLUMN extra TEXT;";
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        drop(open(&path).unwrap());
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || {
                    let mut conn = Connection::open(&path).unwrap();
                    configure(&conn).unwrap();
                    migrate_with(&mut conn, &[MIGRATIONS[0], v2])
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap().unwrap();
        }
        let conn = open_raw(&path);
        assert_eq!(user_version(&conn).unwrap(), 2);
    }

    fn open_raw(path: &Path) -> Connection {
        let conn = Connection::open(path).unwrap();
        configure(&conn).unwrap();
        conn
    }

    #[test]
    fn v1_database_upgrades_to_add_workdir() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        {
            let mut conn = open_raw(&path);
            migrate_with(&mut conn, &MIGRATIONS[..1]).unwrap();
            conn.execute(
                "INSERT INTO runs (id, agent, project) VALUES ('old', 'claude', 'p')",
                [],
            )
            .unwrap();
        }
        let conn = open(&path).unwrap();
        let run = get_run(&conn, "old").unwrap().unwrap();
        assert_eq!(run.workdir, None);
        assert_eq!(user_version(&conn).unwrap(), MIGRATIONS.len());
    }

    #[test]
    fn rejects_newer_schema() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("memory.db");
        let conn = open(&path).unwrap();
        conn.pragma_update(None, "user_version", 99).unwrap();
        drop(conn);
        assert!(open(&path).is_err());
    }

    #[test]
    fn run_lifecycle() {
        let (_dir, conn) = temp_db();
        insert_run(&conn, &sample_run("r1")).unwrap();

        let run = get_run(&conn, "r1").unwrap().unwrap();
        assert_eq!(run.status, RunStatus::Running);
        assert_eq!(run.mode, Mode::Edit);
        assert!(run.ended_at.is_none());

        finish_run(
            &conn,
            "r1",
            &FinishRun {
                status: RunStatus::Completed,
                end_commit: Some("def456"),
                lines_added: 0,
                lines_deleted: 0,
                mode: Some(Mode::Plan),
            },
        )
        .unwrap();
        let run = get_run(&conn, "r1").unwrap().unwrap();
        assert_eq!(run.status, RunStatus::Completed);
        assert_eq!(run.mode, Mode::Plan);
        assert_eq!(run.end_commit.as_deref(), Some("def456"));
        assert!(run.ended_at.is_some());

        assert!(
            finish_run(
                &conn,
                "missing",
                &FinishRun {
                    status: RunStatus::Completed,
                    end_commit: None,
                    lines_added: 0,
                    lines_deleted: 0,
                    mode: None,
                }
            )
            .is_err()
        );
    }

    #[test]
    fn update_run_edits_mode_and_title() {
        let (_dir, conn) = temp_db();
        insert_run(&conn, &sample_run("r1")).unwrap();

        assert!(update_run(&conn, "r1", None, Some(Some("OAuth"))).unwrap());
        let run = get_run(&conn, "r1").unwrap().unwrap();
        assert_eq!(run.title.as_deref(), Some("OAuth"));
        assert_eq!(run.mode, Mode::Edit);

        assert!(update_run(&conn, "r1", Some(Mode::Review), None).unwrap());
        let run = get_run(&conn, "r1").unwrap().unwrap();
        assert_eq!(run.title.as_deref(), Some("OAuth"));
        assert_eq!(run.mode, Mode::Review);

        assert!(update_run(&conn, "r1", None, Some(None)).unwrap());
        assert!(get_run(&conn, "r1").unwrap().unwrap().title.is_none());

        assert!(!update_run(&conn, "missing", Some(Mode::Plan), None).unwrap());
    }

    #[test]
    fn check_constraints_reject_invalid_values() {
        let (_dir, conn) = temp_db();
        let err = conn.execute(
            "INSERT INTO runs (id, agent, project) VALUES ('x', 'gemini', 'p')",
            [],
        );
        assert!(err.is_err());
        let err = conn.execute(
            "INSERT INTO annotations (category, note) VALUES ('mood', 'x')",
            [],
        );
        assert!(err.is_err());
    }

    #[test]
    fn events_cascade_on_run_delete_and_require_run() {
        let (_dir, mut conn) = temp_db();
        insert_run(&conn, &sample_run("r1")).unwrap();
        let event = NewEvent {
            run_id: "r1",
            agent_session_id: Some("s1"),
            agent: Agent::Claude,
            signal: Signal::Logs,
            event_name: Some("claude_code.user_prompt"),
            payload_json: "{}",
        };
        insert_events(&mut conn, &[event.clone(), event.clone()]).unwrap();

        let events = events_for_runs(&conn, &["r1"]).unwrap();
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].signal, Signal::Logs);
        assert_eq!(events[0].agent_session_id.as_deref(), Some("s1"));

        // Foreign key is enforced.
        let orphan = NewEvent {
            run_id: "missing",
            ..event
        };
        assert!(insert_events(&mut conn, &[orphan]).is_err());

        conn.execute("DELETE FROM runs WHERE id = 'r1'", [])
            .unwrap();
        assert!(events_for_runs(&conn, &["r1"]).unwrap().is_empty());
    }

    #[test]
    fn list_runs_filters_by_time_and_project() {
        let (_dir, conn) = temp_db();
        insert_run(&conn, &sample_run("r1")).unwrap();
        let other = NewRun {
            project: "other",
            ..sample_run("r2")
        };
        insert_run(&conn, &other).unwrap();
        conn.execute(
            "UPDATE runs SET started_at = '2026-01-01 00:00:00' WHERE id = 'r2'",
            [],
        )
        .unwrap();

        let now = Utc::now();
        let day = chrono::Duration::days(1);
        let recent = list_runs(&conn, now - day, now + day, None).unwrap();
        assert_eq!(
            recent.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(),
            ["r1"]
        );

        let all = list_runs(&conn, DateTime::UNIX_EPOCH, now + day, None).unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, "r2", "oldest first");

        let other = list_runs(&conn, DateTime::UNIX_EPOCH, now + day, Some("other")).unwrap();
        assert_eq!(other.len(), 1);
    }

    #[test]
    fn prune_deletes_only_old_events() {
        let (_dir, mut conn) = temp_db();
        insert_run(&conn, &sample_run("r1")).unwrap();
        let event = NewEvent {
            run_id: "r1",
            agent_session_id: None,
            agent: Agent::Claude,
            signal: Signal::Metrics,
            event_name: None,
            payload_json: "{}",
        };
        insert_events(&mut conn, &[event.clone(), event]).unwrap();
        conn.execute(
            "UPDATE raw_otel_events SET received_at = datetime('now', '-40 days') WHERE id = 1",
            [],
        )
        .unwrap();

        assert_eq!(prune_events(&conn, 30).unwrap(), 1);
        assert_eq!(events_for_runs(&conn, &["r1"]).unwrap().len(), 1);
        // The run itself is kept.
        assert!(get_run(&conn, "r1").unwrap().is_some());
    }

    #[test]
    fn annotations_crud_and_global_scope() {
        let (_dir, conn) = temp_db();
        let global = insert_annotation(&conn, None, Category::Model, "switch to opus").unwrap();
        let local =
            insert_annotation(&conn, Some("devmem"), Category::Rules, "test-first rule").unwrap();
        insert_annotation(&conn, Some("other"), Category::Tool, "add MCP").unwrap();
        assert!(insert_annotation(&conn, None, Category::Other, "  ").is_err());

        let now = Utc::now();
        let day = chrono::Duration::days(1);
        let for_devmem = list_annotations(&conn, now - day, now + day, Some("devmem")).unwrap();
        assert_eq!(
            for_devmem.iter().map(|a| a.id).collect::<Vec<_>>(),
            [global, local]
        );
        assert_eq!(for_devmem[1].category, Category::Rules);
        assert_eq!(
            list_annotations(&conn, now - day, now + day, None)
                .unwrap()
                .len(),
            3
        );

        assert!(delete_annotation(&conn, local).unwrap());
        assert!(!delete_annotation(&conn, local).unwrap());
    }

    #[test]
    fn text_enums_round_trip() {
        for a in [Agent::Claude, Agent::Codex, Agent::Other] {
            assert_eq!(a.as_str().parse::<Agent>().unwrap(), a);
        }
        for m in [Mode::Plan, Mode::Edit, Mode::Review, Mode::Other] {
            assert_eq!(m.as_str().parse::<Mode>().unwrap(), m);
        }
        assert!("gemini".parse::<Agent>().is_err());
    }

    #[test]
    fn upper_bound_includes_the_current_second() {
        let t = parse_sqlite_ts("2026-12-22 08:30:00").unwrap();
        assert_eq!(upper_bound_ts(t), "2026-12-22 08:30:00");
        let t = t + chrono::Duration::milliseconds(300);
        assert_eq!(upper_bound_ts(t), "2026-12-22 08:30:01");

        let (_dir, conn) = temp_db();
        insert_run(&conn, &sample_run("r1")).unwrap();
        insert_annotation(&conn, None, Category::Rules, "x").unwrap();
        let now = Utc::now();
        let from = now - chrono::Duration::minutes(1);
        assert_eq!(list_runs(&conn, from, now, None).unwrap().len(), 1);
        assert_eq!(list_annotations(&conn, from, now, None).unwrap().len(), 1);
    }

    #[test]
    fn sqlite_timestamps_round_trip() {
        let t = parse_sqlite_ts("2026-12-22 08:30:00").unwrap();
        assert_eq!(to_sqlite_ts(t), "2026-12-22 08:30:00");
        assert!(parse_sqlite_ts("nope").is_none());
    }
}
