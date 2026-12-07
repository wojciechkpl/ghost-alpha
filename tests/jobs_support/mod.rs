//! Shared helpers for the jobs-runner tests (S1). Hermetic: everything lives in a TempDir.
//! Included via `#[path = "jobs_support/mod.rs"] mod support;` (not tests/common, so existing
//! test crates that share tests/common do not depend on the new module).
//!
//! Library API assumed (see tests/jobs_runner.rs header for the full contract):
//!   ghost_alpha::jobs::{JobSpec, JobKind, Schedule, Registry, Runner, RunnerSettings, JobStore,
//!   JobRun, RunStatus}

#![allow(dead_code)]

use chrono::{DateTime, Utc};
use ghost_alpha::jobs::{
    JobKind, JobRun, JobSpec, JobStore, Registry, RunStatus, Runner, RunnerSettings,
};
use std::path::PathBuf;
use std::time::Duration;
use tempfile::TempDir;

/// A command job running `sh -c <script>`; 1 s timeout, 1 attempt, no backoff, no schedule.
pub fn sh_job(name: &str, script: &str) -> JobSpec {
    JobSpec {
        name: name.to_string(),
        description: format!("test job {name}"),
        schedules: vec![],
        timeout: Duration::from_secs(3),
        max_attempts: 1,
        backoff: vec![],
        kind: JobKind::Command {
            program: "sh".to_string(),
            args: vec!["-c".to_string(), script.to_string()],
        },
    }
}

pub fn with_attempts(mut spec: JobSpec, attempts: u32) -> JobSpec {
    spec.max_attempts = attempts;
    // zero backoff between attempts
    spec.backoff = vec![Duration::ZERO; attempts.saturating_sub(1) as usize];
    spec
}

pub fn with_timeout(mut spec: JobSpec, secs: u64) -> JobSpec {
    spec.timeout = Duration::from_secs(secs);
    spec
}

pub fn ts(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

pub fn run_row(job: &str, started: &str, status: RunStatus) -> JobRun {
    let started_at = ts(started);
    JobRun {
        id: 0,
        job: job.to_string(),
        started_at,
        finished_at: if status == RunStatus::Running {
            None
        } else {
            Some(started_at + chrono::Duration::seconds(5))
        },
        status,
        exit_code: None,
        attempts: 1,
        rows_touched: None,
        error: None,
        host: Some("testhost".to_string()),
    }
}

/// Temp-dir sandbox: DB, lock dir, log dir, backup dir and pause file all under one root.
pub struct Sandbox {
    pub tmp: TempDir,
}

impl Sandbox {
    pub fn new() -> Self {
        Self {
            tmp: tempfile::tempdir().unwrap(),
        }
    }
    pub fn root(&self) -> PathBuf {
        self.tmp.path().to_path_buf()
    }
    pub fn db_path(&self) -> PathBuf {
        self.root().join("ga.db")
    }
    pub fn lock_dir(&self) -> PathBuf {
        let d = self.root().join("lock");
        std::fs::create_dir_all(&d).unwrap();
        d
    }
    pub fn lock_file(&self) -> PathBuf {
        self.lock_dir().join(ghost_alpha::jobs::LOCK_FILE_NAME)
    }
    pub fn log_dir(&self) -> PathBuf {
        self.root().join("logs")
    }
    pub fn backup_dir(&self) -> PathBuf {
        self.root().join("backups")
    }
    pub fn pause_file(&self) -> PathBuf {
        self.root().join("pause")
    }
    pub fn marker(&self, name: &str) -> PathBuf {
        self.root().join(name)
    }
    pub fn store(&self) -> JobStore {
        JobStore::open(&self.db_path()).unwrap()
    }
    pub fn settings(&self) -> RunnerSettings {
        RunnerSettings {
            pause_file: self.pause_file(),
            lock_dir: self.lock_dir(),
            log_dir: self.log_dir(),
            backup_dir: self.backup_dir(),
            backup_keep: 14,
            timezone: "America/Los_Angeles".to_string(),
            lock_wait: Duration::ZERO,
            output_cap_bytes: 16 * 1024 * 1024,
            host: "testhost".to_string(),
        }
    }
    pub fn runner(&self, specs: Vec<JobSpec>) -> Runner {
        Runner::new(Registry::new(specs), self.store(), self.settings())
    }
}

/// Poll until the runner lock file can be taken (<= 2 s), then release it again.
/// A just-spawned child in another thread may briefly inherit a lock handle, so an immediate
/// `try_lock` assertion is flaky (review item R5).
pub fn assert_lock_released(path: &std::path::Path) {
    let deadline = std::time::Instant::now() + Duration::from_secs(2);
    loop {
        let f = std::fs::File::open(path).expect("lock file exists");
        if f.try_lock().is_ok() {
            return;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "lock still held 2 s after the run"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}
