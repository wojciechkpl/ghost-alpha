//! `job_runs` persistence. Each call opens its own short-lived connection, so a `JobStore` is
//! cheap to clone and safe to use alongside other processes (WAL is not required).

use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{params, Connection, Row};

use super::{JobError, RunStatus};
use crate::storage::migrations::run_migrations;

/// One row of `job_runs`.
#[derive(Debug, Clone, PartialEq)]
pub struct JobRun {
    pub id: i64,
    pub job: String,
    pub started_at: DateTime<Utc>,
    pub finished_at: Option<DateTime<Utc>>,
    pub status: RunStatus,
    pub exit_code: Option<i32>,
    pub attempts: u32,
    pub rows_touched: Option<i64>,
    pub error: Option<String>,
    pub host: Option<String>,
}

#[derive(Debug, Clone)]
pub struct JobStore {
    path: PathBuf,
}

const COLUMNS: &str =
    "id, job, started_at, finished_at, status, exit_code, attempts, rows_touched, error, host";

/// Fixed-width UTC timestamp so string order equals time order.
pub(crate) fn fmt_ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn conversion_err(col: usize, msg: String) -> rusqlite::Error {
    rusqlite::Error::FromSqlConversionFailure(
        col,
        rusqlite::types::Type::Text,
        Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, msg)),
    )
}

fn parse_ts(col: usize, s: &str) -> rusqlite::Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| conversion_err(col, format!("bad timestamp '{s}': {e}")))
}

fn row_to_run(r: &Row<'_>) -> rusqlite::Result<JobRun> {
    let started: String = r.get(2)?;
    let finished: Option<String> = r.get(3)?;
    let status: String = r.get(4)?;
    Ok(JobRun {
        id: r.get(0)?,
        job: r.get(1)?,
        started_at: parse_ts(2, &started)?,
        finished_at: finished.as_deref().map(|s| parse_ts(3, s)).transpose()?,
        status: status
            .parse()
            .map_err(|e: JobError| conversion_err(4, e.to_string()))?,
        exit_code: r.get(5)?,
        attempts: r.get::<_, i64>(6)?.max(0) as u32,
        rows_touched: r.get(7)?,
        error: r.get(8)?,
        host: r.get(9)?,
    })
}

impl JobStore {
    /// Open (creating directories, the file and the schema as needed).
    pub fn open(path: &Path) -> Result<Self, JobError> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(parent)?;
        }
        let store = Self {
            path: path.to_path_buf(),
        };
        // Creating the file is allowed here only; every later connection must find it.
        drop(Connection::open(path)?);
        let conn = store.connect()?;
        run_migrations(&conn).map_err(|e| JobError::Other(e.to_string()))?;
        Ok(store)
    }

    /// Open a database that must already exist: never creates the file or its directory.
    /// Pending migrations (for example `job_runs`) are applied to it.
    pub fn open_existing(path: &Path) -> Result<Self, JobError> {
        if !path.is_file() {
            return Err(JobError::Other(format!(
                "database {} does not exist",
                path.display()
            )));
        }
        let conn = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.busy_timeout(Duration::from_secs(10))?;
        run_migrations(&conn).map_err(|e| JobError::Other(e.to_string()))?;
        Ok(Self {
            path: path.to_path_buf(),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn connect(&self) -> Result<Connection, JobError> {
        // No create flag: a database that vanished must fail loudly, never be re-created empty.
        let conn =
            Connection::open_with_flags(&self.path, rusqlite::OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        conn.busy_timeout(Duration::from_secs(10))?;
        Ok(conn)
    }

    /// Insert a row (the `id` field is ignored) and return its new id.
    pub fn insert_run(&self, run: &JobRun) -> Result<i64, JobError> {
        let conn = self.connect()?;
        conn.execute(
            "INSERT INTO job_runs (job, started_at, finished_at, status, exit_code, attempts, \
             rows_touched, error, host) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                run.job,
                fmt_ts(run.started_at),
                run.finished_at.map(fmt_ts),
                run.status.as_str(),
                run.exit_code,
                run.attempts,
                run.rows_touched,
                run.error,
                run.host,
            ],
        )?;
        Ok(conn.last_insert_rowid())
    }

    /// Overwrite the mutable result columns of an existing row.
    pub fn finish_run(&self, run: &JobRun) -> Result<(), JobError> {
        let conn = self.connect()?;
        conn.execute(
            "UPDATE job_runs SET finished_at = ?2, status = ?3, exit_code = ?4, attempts = ?5, \
             rows_touched = ?6, error = ?7 WHERE id = ?1",
            params![
                run.id,
                run.finished_at.map(fmt_ts),
                run.status.as_str(),
                run.exit_code,
                run.attempts,
                run.rows_touched,
                run.error,
            ],
        )?;
        Ok(())
    }

    /// Rows ordered by `started_at`, then `id`; optionally only one job.
    pub fn runs(&self, job: Option<&str>) -> Result<Vec<JobRun>, JobError> {
        self.query(job, None)
    }

    /// Like [`runs`](Self::runs) but only rows started at or after `since`.
    pub fn runs_since(
        &self,
        job: Option<&str>,
        since: DateTime<Utc>,
    ) -> Result<Vec<JobRun>, JobError> {
        self.query(job, Some(since))
    }

    fn query(
        &self,
        job: Option<&str>,
        since: Option<DateTime<Utc>>,
    ) -> Result<Vec<JobRun>, JobError> {
        let conn = self.connect()?;
        let sql = format!(
            "SELECT {COLUMNS} FROM job_runs WHERE (?1 IS NULL OR job = ?1) \
             AND (?2 IS NULL OR started_at >= ?2) ORDER BY started_at, id"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(params![job, since.map(fmt_ts)], row_to_run)?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    /// The row with the latest `started_at` for a job.
    pub fn last_run(&self, job: &str) -> Result<Option<JobRun>, JobError> {
        let conn = self.connect()?;
        let sql = format!(
            "SELECT {COLUMNS} FROM job_runs WHERE job = ?1 ORDER BY started_at DESC, id DESC LIMIT 1"
        );
        match conn.query_row(&sql, [job], row_to_run) {
            Ok(r) => Ok(Some(r)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
}
