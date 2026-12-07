//! S1 jobs runner: run semantics (pause, lock, exit codes, retry, timeout, output capture).
//!
//! Public library contract pinned by these tests (module `ghost_alpha::jobs`):
//!
//! ```text
//! pub const EXIT_OK: i32 = 0;  EXIT_FAILED = 1;  EXIT_BLOCKED = 2;  EXIT_PARTIAL = 3;
//!           EXIT_TIMEOUT = 4;  EXIT_LOCKED = 5;  EXIT_USAGE = 64;
//! pub const LOCK_FILE_NAME: &str = "ghost-alpha-jobs.lock";
//! pub enum RunStatus { Running, Ok, Failed, Partial, Blocked, Timeout, Paused, Locked }
//!     // Debug, Clone, Copy, PartialEq, Eq; as_str() -> "running"|"ok"|...; Display = as_str;
//!     // FromStr (Err on unknown); Hash + Ord for use as map keys.
//! pub struct JobSpec { pub name: String, pub description: String, pub schedules: Vec<Schedule>,
//!     pub timeout: Duration, pub max_attempts: u32, pub backoff: Vec<Duration>, pub kind: JobKind }
//! pub enum JobKind { Command { program: String, args: Vec<String> }, Builtin(Builtin) }
//! pub enum Builtin { Health, Backup }
//! pub struct Registry;  Registry::new(Vec<JobSpec>), .get(&str) -> Option<&JobSpec>,
//!     .iter() -> impl Iterator<Item = &JobSpec> (registration order), .len()
//! pub struct RunnerSettings { pub pause_file: PathBuf, pub lock_dir: PathBuf, pub log_dir: PathBuf,
//!     pub backup_dir: PathBuf, pub backup_keep: usize, pub timezone: String, pub host: String }
//! pub struct JobStore;  Clone;  JobStore::open(&Path) -> Result<JobStore, JobError> (runs migrations)
//!     .insert_run(&JobRun) -> Result<i64, JobError>   (ignores JobRun.id, returns new id)
//!     .runs(Option<&str>) -> Result<Vec<JobRun>, JobError>  (ordered by started_at, then id)
//!     .last_run(&str) -> Result<Option<JobRun>, JobError>   (latest started_at)
//! pub struct JobRun { pub id: i64, pub job: String, pub started_at: DateTime<Utc>,
//!     pub finished_at: Option<DateTime<Utc>>, pub status: RunStatus, pub exit_code: Option<i32>,
//!     pub attempts: u32, pub rows_touched: Option<i64>, pub error: Option<String>,
//!     pub host: Option<String> }
//! pub struct Runner;  Runner::new(Registry, JobStore, RunnerSettings)
//!     .run(&self, job: &str) -> Result<RunReport, JobError>
//! pub struct RunReport { pub exit_code: i32, pub status: Option<RunStatus>, pub attempts: u32,
//!     pub run_id: Option<i64> }   // status/run_id None for an unknown job (nothing recorded)
//! pub fn is_stale_running(run: &JobRun, timeout: Duration, now: DateTime<Utc>) -> bool
//! pub fn resolve_pause_file(env: Option<&str>, configured: &str, home: &Path) -> PathBuf
//! pub fn resolve_lock_dir(configured: &str, xdg_runtime_dir: Option<&str>, home: &Path) -> PathBuf
//! ```
//!
//! Ambiguities resolved: the lock file is `<lock_dir>/ghost-alpha-jobs.lock`; the error column
//! keeps the LAST 2048 bytes of stderr; the whole job (all attempts and backoff sleeps) shares
//! one timeout; a spawn error counts as a retryable failure.

#![cfg(unix)]

#[path = "jobs_support/mod.rs"]
mod support;

use ghost_alpha::jobs::{
    is_stale_running, resolve_lock_dir, resolve_pause_file, RunStatus, EXIT_BLOCKED, EXIT_FAILED,
    EXIT_LOCKED, EXIT_OK, EXIT_PARTIAL, EXIT_TIMEOUT, EXIT_USAGE,
};
use std::path::Path;
use std::time::{Duration, Instant};
use support::*;

fn count_lines(p: &Path) -> usize {
    std::fs::read_to_string(p)
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

// ------------------------------------------------------------------ constants / status

#[test]
fn test_exit_constants_when_read_should_match_spec_table() {
    assert_eq!(EXIT_OK, 0);
    assert_eq!(EXIT_FAILED, 1);
    assert_eq!(EXIT_BLOCKED, 2);
    assert_eq!(EXIT_PARTIAL, 3);
    assert_eq!(EXIT_TIMEOUT, 4);
    assert_eq!(EXIT_LOCKED, 5);
    assert_eq!(EXIT_USAGE, 64);
}

#[test]
fn test_run_status_when_round_tripped_should_use_lowercase_names() {
    let all = [
        (RunStatus::Running, "running"),
        (RunStatus::Ok, "ok"),
        (RunStatus::Failed, "failed"),
        (RunStatus::Partial, "partial"),
        (RunStatus::Blocked, "blocked"),
        (RunStatus::Timeout, "timeout"),
        (RunStatus::Paused, "paused"),
        (RunStatus::Locked, "locked"),
    ];
    for (s, name) in all {
        assert_eq!(s.as_str(), name);
        assert_eq!(s.to_string(), name);
        assert_eq!(name.parse::<RunStatus>().unwrap(), s);
    }
    assert!("bogus".parse::<RunStatus>().is_err());
    assert!("OK".parse::<RunStatus>().is_err());
}

// ------------------------------------------------------------------ pause

#[test]
fn test_run_when_pause_file_exists_should_record_paused_exit_0_and_not_start_child() {
    let sb = Sandbox::new();
    std::fs::write(sb.pause_file(), "").unwrap();
    let marker = sb.marker("ran");
    let job = sh_job("demo", &format!("touch '{}'", marker.display()));
    let runner = sb.runner(vec![job]);

    let rep = runner.run("demo").unwrap();

    assert_eq!(rep.exit_code, EXIT_OK);
    assert_eq!(rep.status, Some(RunStatus::Paused));
    assert!(!marker.exists(), "child must not start while paused");
    let rows = sb.store().runs(Some("demo")).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, RunStatus::Paused);
}

#[test]
fn test_run_when_pause_file_removed_should_run_normally_again() {
    let sb = Sandbox::new();
    std::fs::write(sb.pause_file(), "").unwrap();
    let runner = sb.runner(vec![sh_job("demo", "exit 0")]);
    assert_eq!(runner.run("demo").unwrap().status, Some(RunStatus::Paused));
    std::fs::remove_file(sb.pause_file()).unwrap();
    assert_eq!(runner.run("demo").unwrap().status, Some(RunStatus::Ok));
}

#[test]
fn test_run_when_paused_and_lock_busy_should_report_paused_not_locked() {
    // Flow order: pause is checked before the lock.
    let sb = Sandbox::new();
    std::fs::write(sb.pause_file(), "").unwrap();
    let held = std::fs::File::create(sb.lock_file()).unwrap();
    held.try_lock().unwrap();
    let runner = sb.runner(vec![sh_job("demo", "exit 0")]);

    let rep = runner.run("demo").unwrap();

    assert_eq!(rep.status, Some(RunStatus::Paused));
    assert_eq!(rep.exit_code, EXIT_OK);
}

// ------------------------------------------------------------------ unknown job

#[test]
fn test_run_when_job_unknown_should_exit_64_and_record_nothing() {
    let sb = Sandbox::new();
    let runner = sb.runner(vec![sh_job("demo", "exit 0")]);

    let rep = runner.run("no-such-job").unwrap();

    assert_eq!(rep.exit_code, EXIT_USAGE);
    assert_eq!(rep.status, None);
    assert_eq!(rep.run_id, None);
    assert!(sb.store().runs(None).unwrap().is_empty());
}

#[test]
fn test_run_when_job_unknown_and_paused_should_still_exit_64() {
    let sb = Sandbox::new();
    std::fs::write(sb.pause_file(), "").unwrap();
    let runner = sb.runner(vec![sh_job("demo", "exit 0")]);
    let rep = runner.run("nope").unwrap();
    assert_eq!(rep.exit_code, EXIT_USAGE);
    assert!(sb.store().runs(None).unwrap().is_empty());
}

// ------------------------------------------------------------------ lock

#[test]
fn test_run_when_lock_busy_should_record_locked_exit_5_and_not_start_child() {
    let sb = Sandbox::new();
    let held = std::fs::File::create(sb.lock_file()).unwrap();
    held.try_lock().unwrap();
    let marker = sb.marker("ran");
    let runner = sb.runner(vec![sh_job(
        "demo",
        &format!("touch '{}'", marker.display()),
    )]);

    let rep = runner.run("demo").unwrap();

    assert_eq!(rep.exit_code, EXIT_LOCKED);
    assert_eq!(rep.status, Some(RunStatus::Locked));
    assert!(!marker.exists());
    let rows = sb.store().runs(Some("demo")).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, RunStatus::Locked);
    drop(held);
}

#[test]
fn test_run_when_finished_should_release_lock_so_next_run_and_outsiders_can_take_it() {
    let sb = Sandbox::new();
    let runner = sb.runner(vec![sh_job("demo", "exit 0")]);

    assert_eq!(runner.run("demo").unwrap().status, Some(RunStatus::Ok));
    assert_eq!(runner.run("demo").unwrap().status, Some(RunStatus::Ok));

    assert_lock_released(&sb.lock_file());
}

#[test]
fn test_run_when_lock_busy_then_released_should_run_on_next_call() {
    let sb = Sandbox::new();
    let held = std::fs::File::create(sb.lock_file()).unwrap();
    held.try_lock().unwrap();
    let runner = sb.runner(vec![sh_job("demo", "exit 0")]);
    assert_eq!(runner.run("demo").unwrap().exit_code, EXIT_LOCKED);
    drop(held);
    // a fork in another test thread may still hold the description until exec (R5)
    assert_lock_released(&sb.lock_file());
    assert_eq!(runner.run("demo").unwrap().exit_code, EXIT_OK);
}

// ------------------------------------------------------------------ exit code mapping

#[test]
fn test_run_when_child_exits_0_2_or_3_should_map_status_and_never_retry() {
    for (code, status, exit) in [
        (0, RunStatus::Ok, EXIT_OK),
        (2, RunStatus::Blocked, EXIT_BLOCKED),
        (3, RunStatus::Partial, EXIT_PARTIAL),
    ] {
        let sb = Sandbox::new();
        let counter = sb.marker("count");
        let script = format!("echo x >> '{}'; exit {code}", counter.display());
        let runner = sb.runner(vec![with_attempts(sh_job("demo", &script), 3)]);

        let rep = runner.run("demo").unwrap();

        assert_eq!(rep.status, Some(status), "child exit {code}");
        assert_eq!(rep.exit_code, exit, "child exit {code}");
        assert_eq!(rep.attempts, 1, "child exit {code} is final");
        assert_eq!(count_lines(&counter), 1, "child exit {code} must not retry");
        let rows = sb.store().runs(Some("demo")).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].status, status);
        assert_eq!(rows[0].exit_code, Some(code));
        assert_eq!(rows[0].attempts, 1);
        assert!(rows[0].finished_at.is_some());
    }
}

// ------------------------------------------------------------------ retry

#[test]
fn test_run_when_child_keeps_failing_should_retry_to_max_attempts_and_record_count() {
    let sb = Sandbox::new();
    let counter = sb.marker("count");
    let script = format!("echo x >> '{}'; exit 1", counter.display());
    let runner = sb.runner(vec![with_attempts(sh_job("demo", &script), 3)]);

    let rep = runner.run("demo").unwrap();

    assert_eq!(rep.status, Some(RunStatus::Failed));
    assert_eq!(rep.exit_code, EXIT_FAILED);
    assert_eq!(rep.attempts, 3);
    assert_eq!(count_lines(&counter), 3);
    let row = sb.store().last_run("demo").unwrap().unwrap();
    assert_eq!(row.status, RunStatus::Failed);
    assert_eq!(row.attempts, 3);
    assert_eq!(row.exit_code, Some(1));
}

#[test]
fn test_run_when_child_exits_other_nonzero_should_retry_and_report_exit_1() {
    let sb = Sandbox::new();
    let counter = sb.marker("count");
    let script = format!("echo x >> '{}'; exit 7", counter.display());
    let runner = sb.runner(vec![with_attempts(sh_job("demo", &script), 2)]);

    let rep = runner.run("demo").unwrap();

    assert_eq!(rep.status, Some(RunStatus::Failed));
    assert_eq!(rep.exit_code, EXIT_FAILED);
    assert_eq!(count_lines(&counter), 2);
}

#[test]
fn test_run_when_max_attempts_is_1_should_not_retry() {
    let sb = Sandbox::new();
    let counter = sb.marker("count");
    let script = format!("echo x >> '{}'; exit 1", counter.display());
    let runner = sb.runner(vec![sh_job("demo", &script)]);
    let rep = runner.run("demo").unwrap();
    assert_eq!(rep.attempts, 1);
    assert_eq!(count_lines(&counter), 1);
}

#[test]
fn test_run_when_second_attempt_succeeds_should_finish_ok_with_attempts_2() {
    let sb = Sandbox::new();
    let flag = sb.marker("first-done");
    let script = format!(
        "if [ -f '{0}' ]; then exit 0; else touch '{0}'; exit 1; fi",
        flag.display()
    );
    let runner = sb.runner(vec![with_attempts(sh_job("demo", &script), 3)]);

    let rep = runner.run("demo").unwrap();

    assert_eq!(rep.status, Some(RunStatus::Ok));
    assert_eq!(rep.exit_code, EXIT_OK);
    assert_eq!(rep.attempts, 2);
    assert_eq!(sb.store().last_run("demo").unwrap().unwrap().attempts, 2);
}

#[test]
fn test_run_when_program_cannot_spawn_should_retry_then_fail_with_exit_1() {
    let sb = Sandbox::new();
    let mut job = with_attempts(sh_job("demo", "exit 0"), 2);
    job.kind = ghost_alpha::jobs::JobKind::Command {
        program: "/nonexistent/ghost-alpha-test-program".to_string(),
        args: vec![],
    };
    let runner = sb.runner(vec![job]);

    let rep = runner.run("demo").unwrap();

    assert_eq!(rep.status, Some(RunStatus::Failed));
    assert_eq!(rep.exit_code, EXIT_FAILED);
    assert_eq!(rep.attempts, 2);
    let row = sb.store().last_run("demo").unwrap().unwrap();
    assert!(
        row.error.as_deref().is_some_and(|e| !e.is_empty()),
        "spawn error should be recorded in the error column"
    );
}

// ------------------------------------------------------------------ timeout

#[test]
fn test_run_when_child_outlives_timeout_should_kill_it_record_timeout_exit_4() {
    let sb = Sandbox::new();
    let job = with_timeout(sh_job("demo", "sleep 5"), 1);
    let runner = sb.runner(vec![job]);

    let t0 = Instant::now();
    let rep = runner.run("demo").unwrap();
    let elapsed = t0.elapsed();

    assert_eq!(rep.status, Some(RunStatus::Timeout));
    assert_eq!(rep.exit_code, EXIT_TIMEOUT);
    assert!(
        elapsed < Duration::from_secs(4),
        "child must be killed at ~1 s, took {elapsed:?}"
    );
    let row = sb.store().last_run("demo").unwrap().unwrap();
    assert_eq!(row.status, RunStatus::Timeout);
    assert!(row.finished_at.is_some());
}

#[test]
fn test_run_when_retries_would_exceed_timeout_should_stop_with_timeout_not_failed() {
    // The timeout covers the whole job including retries: 5 attempts x 0.6 s > 1 s.
    let sb = Sandbox::new();
    let job = with_timeout(with_attempts(sh_job("demo", "sleep 0.6; exit 1"), 5), 1);
    let runner = sb.runner(vec![job]);

    let t0 = Instant::now();
    let rep = runner.run("demo").unwrap();

    assert_eq!(rep.status, Some(RunStatus::Timeout));
    assert_eq!(rep.exit_code, EXIT_TIMEOUT);
    assert!(t0.elapsed() < Duration::from_secs(3));
}

#[test]
fn test_run_when_timed_out_should_release_lock() {
    let sb = Sandbox::new();
    let runner = sb.runner(vec![with_timeout(sh_job("demo", "sleep 5"), 1)]);
    runner.run("demo").unwrap();
    assert_lock_released(&sb.lock_file());
}

// ------------------------------------------------------------------ output capture / row fields

#[test]
fn test_run_when_child_writes_output_should_append_to_dated_log_file() {
    let sb = Sandbox::new();
    let runner = sb.runner(vec![sh_job(
        "demo",
        "echo hello-out; echo boom-err >&2; exit 0",
    )]);

    runner.run("demo").unwrap();

    let logs: Vec<_> = std::fs::read_dir(sb.log_dir())
        .expect("log dir created")
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(logs.len(), 1, "{logs:?}");
    let name = &logs[0];
    assert!(
        name.starts_with("demo-") && name.ends_with(".log"),
        "{name}"
    );
    // demo-YYYY-MM-DD.log
    assert_eq!(name.len(), "demo-YYYY-MM-DD.log".len(), "{name}");
    let text = std::fs::read_to_string(sb.log_dir().join(name)).unwrap();
    assert!(text.contains("hello-out"));
    assert!(text.contains("boom-err"));

    // A second run appends to the same file instead of truncating it.
    runner.run("demo").unwrap();
    let text2 = std::fs::read_to_string(sb.log_dir().join(name)).unwrap();
    assert_eq!(text2.matches("hello-out").count(), 2);
}

#[test]
fn test_run_when_child_fails_with_long_stderr_should_keep_last_2kb_in_error_column() {
    let sb = Sandbox::new();
    let script = "head -c 5000 /dev/zero | tr '\\0' a >&2; echo END-MARKER >&2; exit 1";
    let runner = sb.runner(vec![sh_job("demo", script)]);

    runner.run("demo").unwrap();

    let err = sb
        .store()
        .last_run("demo")
        .unwrap()
        .unwrap()
        .error
        .expect("error column set on failure");
    assert!(err.len() <= 2048, "error is {} bytes", err.len());
    assert!(
        err.contains("END-MARKER"),
        "the tail of stderr must be kept"
    );
}

#[test]
fn test_run_when_finished_should_record_host_times_and_no_running_row_left() {
    let sb = Sandbox::new();
    let runner = sb.runner(vec![sh_job("demo", "exit 0")]);

    let rep = runner.run("demo").unwrap();

    let rows = sb.store().runs(Some("demo")).unwrap();
    assert_eq!(rows.len(), 1);
    let r = &rows[0];
    assert_eq!(Some(r.id), rep.run_id);
    assert_eq!(r.host.as_deref(), Some("testhost"));
    assert!(r.finished_at.unwrap() >= r.started_at);
    assert!(rows.iter().all(|r| r.status != RunStatus::Running));
}

// ------------------------------------------------------------------ stale running rows

#[test]
fn test_is_stale_running_when_running_row_older_than_timeout_should_be_true() {
    let now = ts("2026-12-08T22:00:00Z");
    let timeout = Duration::from_secs(600);
    let old = run_row("demo", "2026-12-08T21:00:00Z", RunStatus::Running);
    let fresh = run_row("demo", "2026-12-08T21:55:00Z", RunStatus::Running);
    let done = run_row("demo", "2026-12-08T21:00:00Z", RunStatus::Ok);

    assert!(is_stale_running(&old, timeout, now));
    assert!(!is_stale_running(&fresh, timeout, now));
    assert!(
        !is_stale_running(&done, timeout, now),
        "only `running` rows can be stale"
    );
}

// ------------------------------------------------------------------ path resolution

#[test]
fn test_resolve_pause_file_when_env_set_should_beat_config_and_default() {
    let p = resolve_pause_file(
        Some("/tmp/env-pause"),
        "/tmp/cfg-pause",
        Path::new("/home/u"),
    );
    assert_eq!(p, Path::new("/tmp/env-pause"));
}

#[test]
fn test_resolve_pause_file_when_only_config_set_should_use_config() {
    let p = resolve_pause_file(None, "/tmp/cfg-pause", Path::new("/home/u"));
    assert_eq!(p, Path::new("/tmp/cfg-pause"));
}

#[test]
fn test_resolve_pause_file_when_nothing_set_should_default_under_home_config_dir() {
    for (env, cfg) in [(None, ""), (Some(""), "")] {
        let p = resolve_pause_file(env, cfg, Path::new("/home/u"));
        assert_eq!(p, Path::new("/home/u/.config/ghost-alpha/pause"));
    }
}

#[test]
fn test_resolve_lock_dir_when_configured_should_use_it_over_xdg_and_home() {
    let p = resolve_lock_dir("/var/lock/ga", Some("/run/user/1000"), Path::new("/home/u"));
    assert_eq!(p, Path::new("/var/lock/ga"));
}

#[test]
fn test_resolve_lock_dir_when_xdg_runtime_dir_given_should_use_ghost_alpha_subdir() {
    let p = resolve_lock_dir("", Some("/run/user/1000"), Path::new("/home/u"));
    assert_eq!(p, Path::new("/run/user/1000/ghost-alpha"));
}

#[test]
fn test_resolve_lock_dir_when_no_xdg_runtime_dir_should_use_home_local_state() {
    for xdg in [None, Some("")] {
        let p = resolve_lock_dir("", xdg, Path::new("/home/u"));
        assert_eq!(p, Path::new("/home/u/.local/state/ghost-alpha"));
    }
}
