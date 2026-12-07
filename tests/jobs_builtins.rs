//! S1 jobs runner: built-in registry (`momentum-eod`, `health`, `backup`) and the in-process
//! built-ins `health` and `backup`. Time is injected; nothing here touches network or the clock.
//!
//! Contract pinned (module `ghost_alpha::jobs`), in addition to tests/jobs_runner.rs:
//!
//! ```text
//! pub struct JobsConfig { timezone, pause_file, lock_dir, log_dir, backup_dir: String, backup_keep: usize }
//!     // Default = the spec's [jobs] defaults (see tests/jobs_config.rs)
//! pub fn builtin_registry(cfg: &JobsConfig, exe: &Path, config_path: &Path) -> Registry
//!     // registers, in this order: momentum-eod, health, backup. Pure: exe/config are injected.
//! pub struct BuiltinOutcome { pub status: RunStatus /* Ok or Partial */,
//!                             pub rows_touched: Option<i64>, pub message: Option<String> }
//! pub fn run_health(store: &JobStore, registry: &Registry, timezone: &str, now: DateTime<Utc>)
//!     -> Result<BuiltinOutcome, JobError>
//! pub fn run_backup(store: &JobStore, backup_dir: &Path, keep: usize, timezone: &str,
//!                   now: DateTime<Utc>) -> Result<BuiltinOutcome, JobError>
//! ```
//!
//! Ambiguities resolved:
//! - health: a job is "late" when one of its schedules fired in (now-26h, now] and the job has no
//!   `ok`/`paused` row with `started_at` after that latest fire. Jobs without schedules and the
//!   `health` job itself are never late. Independently, a job whose most recent row is
//!   `failed`/`timeout`/`blocked` is reported. Any late or bad job => `Partial`, else `Ok`.
//!   The message names every late/bad job.
//! - backup file name uses the calendar date of `now` in the configured timezone.
//! - backup creates `backup_dir` if missing, overwrites a same-day file, and prunes only files
//!   named `ghost_alpha-*.db` directly inside `backup_dir` (the new file counts toward `keep`;
//!   newest = lexicographically greatest name).

#[path = "jobs_support/mod.rs"]
mod support;

use ghost_alpha::jobs::{
    builtin_registry, run_backup, run_health, Builtin, JobKind, JobSpec, JobsConfig, Registry,
    RunStatus, Schedule,
};
use std::path::{Path, PathBuf};
use std::time::Duration;
use support::*;

const LA: &str = "America/Los_Angeles";

fn scheduled(name: &str, schedules: Vec<Schedule>) -> JobSpec {
    let mut j = sh_job(name, "exit 0");
    j.schedules = schedules;
    j
}

fn health_registry() -> Registry {
    Registry::new(vec![
        scheduled("momentum-eod", vec![Schedule::weekdays(13, 30)]),
        scheduled("health", vec![Schedule::daily(14, 0)]),
    ])
}

fn health_msg(sb: &Sandbox, reg: &Registry, now: &str) -> (RunStatus, String) {
    let out = run_health(&sb.store(), reg, LA, ts(now)).unwrap();
    (out.status, out.message.unwrap_or_default())
}

// Tue 2026-12-08 14:00 PST. Today's momentum-eod fire was 13:30 PST = 21:30Z.
const TUE_NOW: &str = "2026-12-08T22:00:00Z";
// Sun 2026-12-06 14:00 PST. Last weekday fire was Fri 12-04 21:30Z, more than 26 h ago.
const SUN_NOW: &str = "2026-12-06T22:00:00Z";

// ------------------------------------------------------------------ registry

#[test]
fn test_builtin_registry_when_built_should_register_the_three_slice_jobs_in_order() {
    let reg = builtin_registry(
        &JobsConfig::default(),
        Path::new("/opt/ga/ghost-alpha"),
        Path::new("/etc/ga/config.toml"),
    );
    let names: Vec<&str> = reg.iter().map(|j| j.name.as_str()).collect();
    assert_eq!(names, ["momentum-eod", "health", "backup"]);
    assert_eq!(reg.len(), 3);
}

#[test]
fn test_builtin_registry_when_momentum_eod_should_render_daily_screen_command_line() {
    let reg = builtin_registry(
        &JobsConfig::default(),
        Path::new("/opt/ga/ghost-alpha"),
        Path::new("/etc/ga/config.toml"),
    );
    let job = reg.get("momentum-eod").unwrap();
    match &job.kind {
        JobKind::Command { program, args } => {
            assert_eq!(program, "/opt/ga/ghost-alpha");
            let expected: Vec<String> = [
                "-c",
                "/etc/ga/config.toml",
                "screen",
                "--top",
                "50",
                "--format",
                "json",
                "--strategy",
                "minervini",
                "--skip-sentiment",
            ]
            .iter()
            .map(|s| s.to_string())
            .collect();
            assert_eq!(args, &expected);
        }
        other => panic!("momentum-eod must be a command job, got {other:?}"),
    }
    assert_eq!(job.schedules, vec![Schedule::weekdays(13, 30)]);
    assert_eq!(job.max_attempts, 3);
    assert_eq!(
        job.backoff,
        vec![Duration::from_secs(30), Duration::from_secs(120)]
    );
    assert!(!job.description.is_empty());
}

#[test]
fn test_builtin_registry_when_health_and_backup_should_be_builtins_with_daily_schedules() {
    let reg = builtin_registry(
        &JobsConfig::default(),
        Path::new("/x/ghost-alpha"),
        Path::new("/x/config.toml"),
    );
    let health = reg.get("health").unwrap();
    assert!(matches!(health.kind, JobKind::Builtin(Builtin::Health)));
    // R1: moved from 14:00 so it no longer collides with momentum-eod (13:30 + 30 min timeout)
    assert_eq!(health.schedules, vec![Schedule::daily(14, 45)]);
    let backup = reg.get("backup").unwrap();
    assert!(matches!(backup.kind, JobKind::Builtin(Builtin::Backup)));
    assert_eq!(backup.schedules, vec![Schedule::daily(23, 0)]);
    assert!(reg.get("nope").is_none());
}

#[test]
fn test_builtin_registry_when_inspected_should_have_kebab_case_names_and_sane_timeouts() {
    let reg = builtin_registry(
        &JobsConfig::default(),
        Path::new("/x/ghost-alpha"),
        Path::new("/x/config.toml"),
    );
    for j in reg.iter() {
        assert!(
            !j.name.is_empty()
                && j.name
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-'),
            "{} is not kebab-case",
            j.name
        );
        assert!(j.timeout > Duration::ZERO, "{}", j.name);
        assert!(j.max_attempts >= 1, "{}", j.name);
    }
}

// ------------------------------------------------------------------ health

#[test]
fn test_health_when_weekday_job_missed_on_tuesday_should_be_partial_and_name_it() {
    let sb = Sandbox::new();
    let (status, msg) = health_msg(&sb, &health_registry(), TUE_NOW);
    assert_eq!(status, RunStatus::Partial);
    assert!(msg.contains("momentum-eod"), "{msg}");
}

#[test]
fn test_health_when_weekday_job_not_expected_on_sunday_should_be_ok() {
    let sb = Sandbox::new();
    let (status, _) = health_msg(&sb, &health_registry(), SUN_NOW);
    assert_eq!(status, RunStatus::Ok);
}

#[test]
fn test_health_when_ok_row_after_todays_fire_should_be_ok() {
    let sb = Sandbox::new();
    sb.store()
        .insert_run(&run_row(
            "momentum-eod",
            "2026-12-08T21:31:00Z",
            RunStatus::Ok,
        ))
        .unwrap();
    let (status, msg) = health_msg(&sb, &health_registry(), TUE_NOW);
    assert_eq!(status, RunStatus::Ok, "{msg}");
}

#[test]
fn test_health_when_paused_row_after_todays_fire_should_count_as_healthy() {
    let sb = Sandbox::new();
    sb.store()
        .insert_run(&run_row(
            "momentum-eod",
            "2026-12-08T21:31:00Z",
            RunStatus::Paused,
        ))
        .unwrap();
    let (status, msg) = health_msg(&sb, &health_registry(), TUE_NOW);
    assert_eq!(status, RunStatus::Ok, "{msg}");
}

#[test]
fn test_health_when_only_yesterdays_ok_row_should_still_be_late() {
    let sb = Sandbox::new();
    sb.store()
        .insert_run(&run_row(
            "momentum-eod",
            "2026-12-07T21:31:00Z",
            RunStatus::Ok,
        ))
        .unwrap();
    let (status, msg) = health_msg(&sb, &health_registry(), TUE_NOW);
    assert_eq!(status, RunStatus::Partial);
    assert!(msg.contains("momentum-eod"), "{msg}");
}

#[test]
fn test_health_when_only_failed_or_locked_rows_after_fire_should_be_late() {
    for bad in [RunStatus::Failed, RunStatus::Locked, RunStatus::Timeout] {
        let sb = Sandbox::new();
        sb.store()
            .insert_run(&run_row("momentum-eod", "2026-12-08T21:31:00Z", bad))
            .unwrap();
        let (status, _) = health_msg(&sb, &health_registry(), TUE_NOW);
        assert_eq!(status, RunStatus::Partial, "{bad:?} is not a healthy run");
    }
}

#[test]
fn test_health_when_latest_row_failed_timeout_or_blocked_should_report_it_even_if_not_late() {
    for bad in [RunStatus::Failed, RunStatus::Timeout, RunStatus::Blocked] {
        let sb = Sandbox::new();
        // Sunday: nothing is expected, but Friday's run ended badly.
        sb.store()
            .insert_run(&run_row("momentum-eod", "2026-12-04T21:31:00Z", bad))
            .unwrap();
        let (status, msg) = health_msg(&sb, &health_registry(), SUN_NOW);
        assert_eq!(status, RunStatus::Partial, "{bad:?}");
        assert!(msg.contains("momentum-eod"), "{msg}");
        assert!(msg.contains(bad.as_str()), "{bad:?} not named in: {msg}");
    }
}

#[test]
fn test_health_when_failure_followed_by_ok_should_be_ok() {
    let sb = Sandbox::new();
    let st = sb.store();
    st.insert_run(&run_row(
        "momentum-eod",
        "2026-12-03T21:31:00Z",
        RunStatus::Failed,
    ))
    .unwrap();
    st.insert_run(&run_row(
        "momentum-eod",
        "2026-12-04T21:31:00Z",
        RunStatus::Ok,
    ))
    .unwrap();
    let (status, msg) = health_msg(&sb, &health_registry(), SUN_NOW);
    assert_eq!(status, RunStatus::Ok, "{msg}");
}

#[test]
fn test_health_when_daily_job_missed_should_flag_it_via_its_last_fire() {
    // backup runs daily 23:00 PST: Mon 2026-12-07 23:00 PST = Tue 07:00Z, inside the 26 h window.
    let sb = Sandbox::new();
    let reg = Registry::new(vec![scheduled("backup", vec![Schedule::daily(23, 0)])]);
    let (status, msg) = health_msg(&sb, &reg, TUE_NOW);
    assert_eq!(status, RunStatus::Partial);
    assert!(msg.contains("backup"), "{msg}");

    sb.store()
        .insert_run(&run_row("backup", "2026-12-08T07:01:00Z", RunStatus::Ok))
        .unwrap();
    let (status, msg) = health_msg(&sb, &reg, TUE_NOW);
    assert_eq!(status, RunStatus::Ok, "{msg}");
}

#[test]
fn test_health_when_job_has_no_schedule_or_is_health_itself_should_never_flag_it() {
    let sb = Sandbox::new();
    let reg = Registry::new(vec![
        sh_job("manual-only", "exit 0"),
        scheduled("health", vec![Schedule::daily(14, 0)]),
    ]);
    let (status, msg) = health_msg(&sb, &reg, TUE_NOW);
    assert_eq!(status, RunStatus::Ok, "{msg}");
}

// ------------------------------------------------------------------ backup

fn seeded_store(sb: &Sandbox, n: usize) -> ghost_alpha::jobs::JobStore {
    let st = sb.store();
    for i in 0..n {
        st.insert_run(&run_row(
            "momentum-eod",
            &format!("2026-12-0{}T21:31:00Z", i + 1),
            RunStatus::Ok,
        ))
        .unwrap();
    }
    st
}

fn backup_files(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with("ghost_alpha-") && n.ends_with(".db"))
        .collect();
    v.sort();
    v
}

fn count_job_runs(db: &Path) -> i64 {
    let conn =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("backup must be a readable SQLite file");
    conn.query_row("SELECT COUNT(*) FROM job_runs", [], |r| r.get(0))
        .expect("backup contains the job_runs table")
}

#[test]
fn test_backup_when_run_should_write_dated_readable_copy_with_current_data() {
    let sb = Sandbox::new();
    let st = seeded_store(&sb, 3);

    let out = run_backup(&st, &sb.backup_dir(), 14, LA, ts("2026-12-06T20:00:00Z")).unwrap();

    assert_eq!(out.status, RunStatus::Ok);
    let file = sb.backup_dir().join("ghost_alpha-2026-12-06.db");
    assert!(file.exists(), "{:?}", backup_files(&sb.backup_dir()));
    assert_eq!(count_job_runs(&file), 3);
}

#[test]
fn test_backup_when_utc_date_differs_from_local_date_should_name_file_by_local_date() {
    // 2026-12-07T05:00Z is Sun 2026-12-06 21:00 PST.
    let sb = Sandbox::new();
    let st = seeded_store(&sb, 1);
    run_backup(&st, &sb.backup_dir(), 14, LA, ts("2026-12-07T05:00:00Z")).unwrap();
    assert_eq!(
        backup_files(&sb.backup_dir()),
        ["ghost_alpha-2026-12-06.db"]
    );
}

#[test]
fn test_backup_when_run_twice_same_day_should_succeed_and_hold_latest_data() {
    let sb = Sandbox::new();
    let st = seeded_store(&sb, 1);
    let now = ts("2026-12-06T20:00:00Z");
    run_backup(&st, &sb.backup_dir(), 14, LA, now).unwrap();
    st.insert_run(&run_row("health", "2026-12-06T21:00:00Z", RunStatus::Ok))
        .unwrap();

    let out = run_backup(&st, &sb.backup_dir(), 14, LA, now).unwrap();

    assert_eq!(out.status, RunStatus::Ok);
    assert_eq!(
        count_job_runs(&sb.backup_dir().join("ghost_alpha-2026-12-06.db")),
        2
    );
}

#[test]
fn test_backup_when_more_than_keep_files_should_prune_oldest_only() {
    let sb = Sandbox::new();
    let st = seeded_store(&sb, 1);
    let dir = sb.backup_dir();
    std::fs::create_dir_all(&dir).unwrap();
    for d in 1..=5 {
        std::fs::write(dir.join(format!("ghost_alpha-2026-12-0{d}.db")), b"old").unwrap();
    }
    std::fs::write(dir.join("notes.txt"), b"keep me").unwrap();
    std::fs::write(dir.join("other-2020-01-01.db"), b"keep me too").unwrap();
    // a same-named file in the parent dir must never be touched
    let outside: PathBuf = sb.root().join("ghost_alpha-2020-01-01.db");
    std::fs::write(&outside, b"outside").unwrap();

    run_backup(&st, &dir, 3, LA, ts("2026-12-06T20:00:00Z")).unwrap();

    assert_eq!(
        backup_files(&dir),
        [
            "ghost_alpha-2026-12-04.db",
            "ghost_alpha-2026-12-05.db",
            "ghost_alpha-2026-12-06.db"
        ]
    );
    assert!(dir.join("notes.txt").exists());
    assert!(dir.join("other-2020-01-01.db").exists());
    assert!(outside.exists());
}

#[test]
fn test_backup_when_keep_is_1_should_leave_only_todays_file() {
    let sb = Sandbox::new();
    let st = seeded_store(&sb, 1);
    let dir = sb.backup_dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ghost_alpha-2026-11-30.db"), b"old").unwrap();

    run_backup(&st, &dir, 1, LA, ts("2026-12-06T20:00:00Z")).unwrap();

    assert_eq!(backup_files(&dir), ["ghost_alpha-2026-12-06.db"]);
}

#[test]
fn test_backup_when_dir_missing_should_create_it() {
    let sb = Sandbox::new();
    let st = seeded_store(&sb, 1);
    let dir = sb.root().join("nested").join("backups");
    run_backup(&st, &dir, 14, LA, ts("2026-12-06T20:00:00Z")).unwrap();
    assert!(dir.join("ghost_alpha-2026-12-06.db").exists());
}

// ------------------------------------------------------------------ R3: strict prune pattern

#[test]
fn test_backup_prune_when_hand_named_files_exist_should_keep_them_and_not_count_them() {
    let sb = Sandbox::new();
    let st = seeded_store(&sb, 1);
    let dir = sb.backup_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let hand = [
        "ghost_alpha-2025-11-30-before-migration.db",
        "ghost_alpha-prod.db",
        "ghost_alpha-2026-13-45.db", // not a real date
    ];
    for h in hand {
        std::fs::write(dir.join(h), b"hand").unwrap();
    }
    for d in 1..=5 {
        std::fs::write(dir.join(format!("ghost_alpha-2026-12-0{d}.db")), b"old").unwrap();
    }

    run_backup(&st, &dir, 3, LA, ts("2026-12-06T20:00:00Z")).unwrap();

    let mut expected: Vec<String> = hand.iter().map(|s| s.to_string()).collect();
    expected.extend(
        [
            "ghost_alpha-2026-12-04.db",
            "ghost_alpha-2026-12-05.db",
            "ghost_alpha-2026-12-06.db",
        ]
        .map(String::from),
    );
    expected.sort();
    assert_eq!(
        backup_files(&dir),
        expected,
        "hand-named files survive and take no keep slots"
    );
}

#[test]
fn test_backup_when_stale_tmp_from_earlier_day_should_remove_it_and_only_it() {
    let sb = Sandbox::new();
    let st = seeded_store(&sb, 1);
    let dir = sb.backup_dir();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("ghost_alpha-2026-12-01.db.tmp"), b"stale").unwrap();
    std::fs::write(dir.join("ghost_alpha-prod.db.tmp"), b"hand").unwrap();
    std::fs::write(dir.join("notes.tmp"), b"other").unwrap();

    run_backup(&st, &dir, 14, LA, ts("2026-12-06T20:00:00Z")).unwrap();

    assert!(!dir.join("ghost_alpha-2026-12-01.db.tmp").exists());
    assert!(dir.join("ghost_alpha-prod.db.tmp").exists());
    assert!(dir.join("notes.tmp").exists());
    assert!(dir.join("ghost_alpha-2026-12-06.db").exists());
    assert!(
        !dir.join("ghost_alpha-2026-12-06.db.tmp").exists(),
        "own tmp is renamed away"
    );
}

// ------------------------------------------------------------------ nit: strict ASCII date names

#[test]
fn test_backup_prune_when_name_has_space_or_non_ascii_digits_in_date_should_leave_it_alone() {
    let sb = Sandbox::new();
    let st = seeded_store(&sb, 1);
    let dir = sb.backup_dir();
    std::fs::create_dir_all(&dir).unwrap();
    let odd = [
        "ghost_alpha-2026- 1-01.db",
        "ghost_alpha-2026-1 -01.db",
        "ghost_alpha-\u{ff12}\u{ff10}\u{ff12}\u{ff16}-12-01.db", // fullwidth digits
    ];
    for o in odd {
        std::fs::write(dir.join(o), b"hand").unwrap();
    }
    for d in 1..=4 {
        std::fs::write(dir.join(format!("ghost_alpha-2026-11-0{d}.db")), b"old").unwrap();
    }

    run_backup(&st, &dir, 2, LA, ts("2026-12-06T20:00:00Z")).unwrap();

    for o in odd {
        assert!(dir.join(o).exists(), "{o:?} must survive pruning");
    }
    let dated: Vec<String> = backup_files(&dir)
        .into_iter()
        .filter(|n| n.starts_with("ghost_alpha-2026-1") && !odd.contains(&n.as_str()))
        .collect();
    assert_eq!(
        dated,
        ["ghost_alpha-2026-11-04.db", "ghost_alpha-2026-12-06.db"],
        "odd names take no keep slots"
    );
}
