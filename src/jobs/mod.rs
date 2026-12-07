//! Jobs runner (S1): a registry of named jobs, a runner with pause file, lock, timeout and
//! retry semantics, a `job_runs` table, and systemd / launchd unit rendering.
//!
//! Nothing here installs, enables or starts anything: unit files are only rendered.

mod builtins;
mod config;
mod runner;
mod schedule;
mod secrets;
mod store;
mod units;

use std::fmt;
use std::str::FromStr;

pub use builtins::{builtin_registry, run_backup, run_health, BuiltinOutcome};
pub use config::JobsConfig;
pub use runner::{
    is_stale_running, resolve_lock_dir, resolve_pause_file, Builtin, JobKind, JobSpec, Registry,
    RunReport, Runner, RunnerSettings,
};
pub use schedule::{CalendarInterval, Days, Schedule};
pub use secrets::redact_secrets;
pub use store::{JobRun, JobStore};
pub use units::{
    plist_file_name, plist_label, render_plist, render_service, render_timer, service_file_name,
    timer_file_name, UnitContext,
};

/// Exit code: the job finished ok (or was paused).
pub const EXIT_OK: i32 = 0;
/// Exit code: the job failed after all attempts.
pub const EXIT_FAILED: i32 = 1;
/// Exit code: the data source blocked the job (child exit 2).
pub const EXIT_BLOCKED: i32 = 2;
/// Exit code: partial result (child exit 3).
pub const EXIT_PARTIAL: i32 = 3;
/// Exit code: the whole job exceeded its timeout.
pub const EXIT_TIMEOUT: i32 = 4;
/// Exit code: another job holds the runner lock.
pub const EXIT_LOCKED: i32 = 5;
/// Exit code: the runner was interrupted by SIGINT, SIGTERM or SIGHUP (128 + SIGINT).
pub const EXIT_INTERRUPTED: i32 = 130;
/// Exit code: unknown job or usage error.
pub const EXIT_USAGE: i32 = 64;

/// Name of the runner-wide lock file inside the lock directory.
pub const LOCK_FILE_NAME: &str = "ghost-alpha-jobs.lock";

/// Errors from the jobs runner.
#[derive(Debug, thiserror::Error)]
pub enum JobError {
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("{0}")]
    Other(String),
}

/// Lifecycle state of one run, stored lowercase in `job_runs.status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum RunStatus {
    Running,
    Ok,
    Failed,
    Partial,
    Blocked,
    Timeout,
    Paused,
    Locked,
}

impl RunStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            RunStatus::Running => "running",
            RunStatus::Ok => "ok",
            RunStatus::Failed => "failed",
            RunStatus::Partial => "partial",
            RunStatus::Blocked => "blocked",
            RunStatus::Timeout => "timeout",
            RunStatus::Paused => "paused",
            RunStatus::Locked => "locked",
        }
    }

    /// The process exit code that goes with this final status.
    pub fn exit_code(&self) -> i32 {
        match self {
            RunStatus::Ok | RunStatus::Paused | RunStatus::Running => EXIT_OK,
            RunStatus::Failed => EXIT_FAILED,
            RunStatus::Blocked => EXIT_BLOCKED,
            RunStatus::Partial => EXIT_PARTIAL,
            RunStatus::Timeout => EXIT_TIMEOUT,
            RunStatus::Locked => EXIT_LOCKED,
        }
    }
}

impl fmt::Display for RunStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for RunStatus {
    type Err = JobError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Ok(match s {
            "running" => RunStatus::Running,
            "ok" => RunStatus::Ok,
            "failed" => RunStatus::Failed,
            "partial" => RunStatus::Partial,
            "blocked" => RunStatus::Blocked,
            "timeout" => RunStatus::Timeout,
            "paused" => RunStatus::Paused,
            "locked" => RunStatus::Locked,
            other => return Err(JobError::Other(format!("unknown run status '{other}'"))),
        })
    }
}
