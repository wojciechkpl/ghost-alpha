//! Binary-level tests for `ghost-alpha jobs ...` (S1 jobs runner). Hermetic: temp dirs for the DB,
//! lock, logs, backups, pause file, unit dirs and HOME; every GHOST_ALPHA_* / FINNHUB* variable is
//! removed; no network. Fake `systemctl` / `loginctl` / `launchctl` scripts sit first on PATH and
//! drop a marker file if they are ever executed. Only the in-process `backup` job is actually run.
//!
//! CLI contract pinned here (global `-c FILE` goes BEFORE the subcommand):
//!   jobs list [--format table|json =table]
//!     json: array of {name, description, schedules: [OnCalendar strings using [jobs].timezone],
//!           timeout_secs: number, max_attempts: number}; registry order momentum-eod, health, backup.
//!   jobs run <job>      process exit code = spec 2.3 table (64 unknown job, message on stderr)
//!   jobs status [--days N =14] [--format table|json =table]
//!     json: {days, paused: bool, pause_file: str, locked: bool, lock_file: str,
//!            jobs: [{name, last_run: null | {status, started_at, finished_at|null, attempts,
//!                    error|null, stale: bool}, counts: {<status>: n}}]}   (every registered job listed)
//!     `last_run.status` is the raw status ("running" for a crashed run, with stale=true);
//!     table output shows "running (stale)" for those.
//!   jobs install-systemd [--dry-run] [--unit-dir DIR] [--force]
//!   jobs install-launchd [--dry-run] [--agent-dir DIR] [--force]
//!     stdout always includes the follow-up commands (systemctl --user daemon-reload / enable --now
//!     ghost-alpha-<job>.timer, loginctl enable-linger; launchctl bootstrap gui/...). Dry-run prints
//!     the unit text and writes nothing. Write mode: identical files are skipped (message contains
//!     "skip"), a differing file makes the command exit non-zero with `--force` named on stderr and
//!     leaves it untouched; `--force` overwrites. Nothing is ever executed.

#![cfg(unix)]

use serde_json::Value;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};
use tempfile::TempDir;

#[path = "jobs_support/mod.rs"]
mod support;
use support::run_row;

const JOBS: [&str; 3] = ["momentum-eod", "health", "backup"];

struct Env {
    tmp: TempDir,
}

impl Env {
    fn new() -> Self {
        let e = Self {
            tmp: tempfile::tempdir().unwrap(),
        };
        for d in ["lock", "bin", "home", "cwd"] {
            fs::create_dir_all(e.root().join(d)).unwrap();
        }
        for tool in ["systemctl", "loginctl", "launchctl"] {
            let p = e.root().join("bin").join(tool);
            fs::write(
                &p,
                format!(
                    "#!/bin/sh\ntouch '{}'\n",
                    e.root().join("tool-called").display()
                ),
            )
            .unwrap();
            fs::set_permissions(&p, fs::Permissions::from_mode(0o755)).unwrap();
        }
        e.write_config("");
        // N1: `jobs run` / `jobs status` open an EXISTING database only, so pre-create (migrate) it.
        ghost_alpha::jobs::JobStore::open(&e.db()).unwrap();
        e
    }
    fn root(&self) -> PathBuf {
        self.tmp.path().to_path_buf()
    }
    fn config(&self) -> PathBuf {
        self.root().join("config.toml")
    }
    fn db(&self) -> PathBuf {
        self.root().join("ga.db")
    }
    fn pause_file(&self) -> PathBuf {
        self.root().join("pause")
    }
    fn lock_file(&self) -> PathBuf {
        self.root().join("lock").join("ghost-alpha-jobs.lock")
    }
    fn backup_dir(&self) -> PathBuf {
        self.root().join("backups")
    }
    fn write_config(&self, extra_jobs: &str) {
        self.write_config_with(0, extra_jobs);
    }
    /// `lock_wait_secs` defaults to 0 here so lock-contention tests answer immediately.
    fn write_config_with(&self, lock_wait: u64, extra_jobs: &str) {
        let toml = format!(
            "[finnhub]\napi_key = \"k\"\n\n[plugins]\nactive_provider = \"yahoo\"\n\n[storage]\ndb_path = {:?}\n\n[jobs]\ntimezone = \"Europe/Berlin\"\npause_file = {:?}\nlock_dir = {:?}\nlog_dir = {:?}\nbackup_dir = {:?}\nbackup_keep = 5\nlock_wait_secs = {lock_wait}\n{extra_jobs}\n",
            self.db().to_str().unwrap(),
            self.pause_file().to_str().unwrap(),
            self.root().join("lock").to_str().unwrap(),
            self.root().join("logs").to_str().unwrap(),
            self.backup_dir().to_str().unwrap(),
        );
        fs::write(self.config(), toml).unwrap();
    }
    fn ghost(&self) -> Command {
        let mut c = self.ghost_bare();
        c.arg("-c").arg(self.config());
        c
    }
    /// Hermetic command without `-c`.
    fn ghost_bare(&self) -> Command {
        let mut c = Command::new(env!("CARGO_BIN_EXE_ghost-alpha"));
        c.current_dir(self.root().join("cwd"))
            .env("RUST_LOG", "error")
            .env("HOME", self.root().join("home"))
            .env(
                "PATH",
                format!("{}:/usr/bin:/bin", self.root().join("bin").display()),
            );
        for (k, _) in std::env::vars_os() {
            let k_s = k.to_string_lossy().to_uppercase();
            if k_s.starts_with("GHOST_ALPHA_") || k_s.starts_with("FINNHUB") {
                c.env_remove(&k);
            }
        }
        c
    }
    fn jobs(&self, args: &[&str]) -> Output {
        self.ghost()
            .arg("jobs")
            .args(args)
            .output()
            .expect("spawn ghost-alpha")
    }
    fn assert_no_tool_called(&self) {
        assert!(
            !self.root().join("tool-called").exists(),
            "systemctl/loginctl/launchctl must never be executed"
        );
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}
fn describe(o: &Output) -> String {
    format!(
        "status={:?}\n--- stdout ---\n{}\n--- stderr ---\n{}",
        o.status,
        out(o),
        err(o)
    )
}
fn code(o: &Output) -> i32 {
    o.status
        .code()
        .unwrap_or_else(|| panic!("killed by signal\n{}", describe(o)))
}
fn json(o: &Output) -> Value {
    assert!(o.status.success(), "{}", describe(o));
    serde_json::from_str(out(o).trim())
        .unwrap_or_else(|e| panic!("stdout is not pure JSON ({e})\n{}", describe(o)))
}
fn job_entry<'a>(status: &'a Value, name: &str) -> &'a Value {
    status["jobs"]
        .as_array()
        .expect("jobs array")
        .iter()
        .find(|j| j["name"] == name)
        .unwrap_or_else(|| panic!("job {name} missing in {status}"))
}

// ------------------------------------------------------------------ list

#[test]
fn test_jobs_list_when_json_should_describe_the_three_jobs_with_configured_timezone() {
    let e = Env::new();
    let v = json(&e.jobs(&["list", "--format", "json"]));
    let arr = v.as_array().expect("array");
    let names: Vec<&str> = arr.iter().map(|j| j["name"].as_str().unwrap()).collect();
    assert_eq!(names, JOBS);
    let m = &arr[0];
    assert_eq!(
        m["schedules"],
        serde_json::json!(["Mon..Fri 13:30 Europe/Berlin"])
    );
    assert_eq!(m["max_attempts"], 3);
    assert!(m["timeout_secs"].as_u64().unwrap() > 0);
    assert!(!m["description"].as_str().unwrap().is_empty());
    assert_eq!(
        arr[1]["schedules"],
        serde_json::json!(["*-*-* 14:45 Europe/Berlin"])
    );
    assert_eq!(
        arr[2]["schedules"],
        serde_json::json!(["*-*-* 23:00 Europe/Berlin"])
    );
}

#[test]
fn test_jobs_list_when_default_format_should_print_table_with_names_and_schedules() {
    let e = Env::new();
    let o = e.jobs(&["list"]);
    assert!(o.status.success(), "{}", describe(&o));
    let s = out(&o);
    for j in JOBS {
        assert!(s.contains(j), "{j} missing in:\n{s}");
    }
    assert!(s.contains("Mon..Fri 13:30 Europe/Berlin"), "{s}");
}

// ------------------------------------------------------------------ run

#[test]
fn test_jobs_run_when_unknown_job_should_exit_64_with_message_and_record_nothing() {
    let e = Env::new();
    let o = e.jobs(&["run", "no-such-job"]);
    assert_eq!(code(&o), 64, "{}", describe(&o));
    assert!(err(&o).contains("no-such-job"), "{}", describe(&o));
    let st = json(&e.jobs(&["status", "--format", "json"]));
    for j in JOBS {
        assert!(job_entry(&st, j)["last_run"].is_null());
    }
}

#[test]
fn test_jobs_run_when_backup_should_exit_0_write_backup_and_record_ok_row() {
    let e = Env::new();
    let o = e.jobs(&["run", "backup"]);
    assert_eq!(code(&o), 0, "{}", describe(&o));

    let files: Vec<String> = fs::read_dir(e.backup_dir())
        .expect("backup dir created")
        .map(|d| d.unwrap().file_name().to_string_lossy().to_string())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    assert!(
        files[0].starts_with("ghost_alpha-") && files[0].ends_with(".db"),
        "{files:?}"
    );

    let st = json(&e.jobs(&["status", "--format", "json"]));
    let b = job_entry(&st, "backup");
    assert_eq!(b["last_run"]["status"], "ok");
    assert_eq!(b["last_run"]["attempts"], 1);
    assert_eq!(b["counts"]["ok"], 1);
}

#[test]
fn test_jobs_run_when_pause_file_exists_should_exit_0_run_nothing_and_status_shows_paused() {
    let e = Env::new();
    fs::write(e.pause_file(), "").unwrap();

    let o = e.jobs(&["run", "backup"]);

    assert_eq!(code(&o), 0, "{}", describe(&o));
    assert!(!e.backup_dir().exists() || fs::read_dir(e.backup_dir()).unwrap().next().is_none());
    let st = json(&e.jobs(&["status", "--format", "json"]));
    assert_eq!(st["paused"], true);
    assert_eq!(job_entry(&st, "backup")["last_run"]["status"], "paused");
}

#[test]
fn test_jobs_run_when_env_pause_file_set_should_override_config_pause_file() {
    let e = Env::new();
    let env_pause = e.root().join("env-pause");
    fs::write(&env_pause, "").unwrap();
    assert!(!e.pause_file().exists());

    let o = e
        .ghost()
        .env("GHOST_ALPHA_PAUSE_FILE", &env_pause)
        .args(["jobs", "run", "backup"])
        .output()
        .unwrap();

    assert_eq!(code(&o), 0, "{}", describe(&o));
    assert!(!e.backup_dir().exists() || fs::read_dir(e.backup_dir()).unwrap().next().is_none());
    let st = json(
        &e.ghost()
            .env("GHOST_ALPHA_PAUSE_FILE", &env_pause)
            .args(["jobs", "status", "--format", "json"])
            .output()
            .unwrap(),
    );
    assert_eq!(st["paused"], true);
}

#[test]
fn test_jobs_run_when_lock_held_elsewhere_should_exit_5_and_status_shows_locked() {
    let e = Env::new();
    let held = fs::File::create(e.lock_file()).unwrap();
    held.try_lock().unwrap();

    let o = e.jobs(&["run", "backup"]);
    assert_eq!(code(&o), 5, "{}", describe(&o));

    let st = json(&e.jobs(&["status", "--format", "json"]));
    assert_eq!(st["locked"], true);
    assert_eq!(job_entry(&st, "backup")["last_run"]["status"], "locked");

    drop(held);
    // poll: a concurrently spawned child may briefly inherit the handle (review item R5)
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    loop {
        let st2 = json(&e.jobs(&["status", "--format", "json"]));
        if st2["locked"] == false {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "lock never released");
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

// ------------------------------------------------------------------ status

#[test]
fn test_jobs_status_when_fresh_db_should_list_every_job_with_no_runs_and_clear_switches() {
    let e = Env::new();
    let st = json(&e.jobs(&["status", "--format", "json"]));
    assert_eq!(st["days"], 14);
    assert_eq!(st["paused"], false);
    assert_eq!(st["locked"], false);
    assert_eq!(st["jobs"].as_array().unwrap().len(), 3);
    for j in JOBS {
        assert!(job_entry(&st, j)["last_run"].is_null(), "{j}");
    }
}

#[test]
fn test_jobs_status_when_days_given_should_count_only_runs_in_that_window() {
    let e = Env::new();
    let store = ghost_alpha::jobs::JobStore::open(&e.db()).unwrap();
    let started = chrono::Utc::now() - chrono::Duration::days(20);
    let mut row = run_row(
        "momentum-eod",
        "2026-01-01T00:00:00Z",
        ghost_alpha::jobs::RunStatus::Ok,
    );
    row.started_at = started;
    row.finished_at = Some(started + chrono::Duration::seconds(5));
    store.insert_run(&row).unwrap();

    let default = json(&e.jobs(&["status", "--format", "json"]));
    let wide = json(&e.jobs(&["status", "--days", "30", "--format", "json"]));

    assert_eq!(wide["days"], 30);
    assert_eq!(job_entry(&wide, "momentum-eod")["counts"]["ok"], 1);
    let c = &job_entry(&default, "momentum-eod")["counts"];
    assert!(
        c["ok"].is_null() || c["ok"] == 0,
        "a 20-day-old run is outside the default 14-day window: {c}"
    );
}

#[test]
fn test_jobs_status_when_running_row_older_than_timeout_should_flag_it_stale() {
    let e = Env::new();
    let store = ghost_alpha::jobs::JobStore::open(&e.db()).unwrap();
    let started = chrono::Utc::now() - chrono::Duration::days(3);
    let mut row = run_row(
        "momentum-eod",
        "2026-01-01T00:00:00Z",
        ghost_alpha::jobs::RunStatus::Running,
    );
    row.started_at = started;
    store.insert_run(&row).unwrap();

    let st = json(&e.jobs(&["status", "--format", "json"]));
    let last = &job_entry(&st, "momentum-eod")["last_run"];
    assert_eq!(last["status"], "running");
    assert_eq!(last["stale"], true);
    assert!(last["finished_at"].is_null());

    let table = e.jobs(&["status"]);
    assert!(table.status.success(), "{}", describe(&table));
    assert!(out(&table).contains("running (stale)"), "{}", out(&table));
}

#[test]
fn test_jobs_status_when_running_row_is_recent_should_not_flag_stale() {
    let e = Env::new();
    let store = ghost_alpha::jobs::JobStore::open(&e.db()).unwrap();
    let mut row = run_row(
        "momentum-eod",
        "2026-01-01T00:00:00Z",
        ghost_alpha::jobs::RunStatus::Running,
    );
    row.started_at = chrono::Utc::now() - chrono::Duration::seconds(5);
    store.insert_run(&row).unwrap();

    let st = json(&e.jobs(&["status", "--format", "json"]));
    assert_eq!(job_entry(&st, "momentum-eod")["last_run"]["stale"], false);
    assert!(!out(&e.jobs(&["status"])).contains("(stale)"));
}

#[test]
fn test_jobs_status_when_table_should_show_pause_and_lock_state_and_job_names() {
    let e = Env::new();
    fs::write(e.pause_file(), "").unwrap();
    let o = e.jobs(&["status"]);
    assert!(o.status.success(), "{}", describe(&o));
    let s = out(&o).to_lowercase();
    assert!(s.contains("pause"), "{s}");
    assert!(s.contains("lock"), "{s}");
    for j in JOBS {
        assert!(s.contains(j), "{j} missing in {s}");
    }
}

// ------------------------------------------------------------------ install-systemd

fn exec_start(text: &str, job: &str) -> String {
    // the ExecStart line of the unit for `job` inside a multi-unit dry-run dump
    let marker = format!("jobs run {job}");
    text.lines()
        .find(|l| l.trim().starts_with("ExecStart=") && l.trim().ends_with(&marker))
        .unwrap_or_else(|| panic!("no ExecStart for {job} in:\n{text}"))
        .trim()
        .to_string()
}

#[test]
fn test_install_systemd_when_dry_run_should_print_units_next_steps_and_write_nothing() {
    let e = Env::new();
    let unit_dir = e.root().join("units");

    let o = e.jobs(&[
        "install-systemd",
        "--dry-run",
        "--unit-dir",
        unit_dir.to_str().unwrap(),
    ]);

    assert!(o.status.success(), "{}", describe(&o));
    let s = out(&o);
    for j in JOBS {
        assert!(s.contains(&format!("ghost-alpha-{j}.service")), "{j}\n{s}");
        assert!(s.contains(&format!("ghost-alpha-{j}.timer")), "{j}\n{s}");
    }
    let cfg = fs::canonicalize(e.config()).unwrap();
    let line = exec_start(&s, "backup");
    assert!(line.starts_with("ExecStart=/"), "absolute binary: {line}");
    assert!(
        line.ends_with(&format!(" -c {} jobs run backup", cfg.display())),
        "{line}"
    );
    assert!(s.lines().any(|l| l.trim() == "Type=oneshot"));
    assert!(s
        .lines()
        .any(|l| l.trim().starts_with("WorkingDirectory=/")));
    assert!(s
        .lines()
        .any(|l| l.trim() == "OnCalendar=Mon..Fri 13:30 Europe/Berlin"));
    assert!(s.lines().any(|l| l.trim() == "Persistent=true"));
    assert!(s
        .lines()
        .any(|l| l.trim() == "EnvironmentFile=-%h/.config/ghost-alpha/env"));
    // follow-up commands are printed, not run
    assert!(s.contains("systemctl --user daemon-reload"), "{s}");
    assert!(
        s.contains("systemctl --user enable --now ghost-alpha-backup.timer"),
        "{s}"
    );
    assert!(s.contains("loginctl enable-linger"), "{s}");
    assert!(!unit_dir.exists() || fs::read_dir(&unit_dir).unwrap().next().is_none());
    e.assert_no_tool_called();
}

#[test]
fn test_install_systemd_when_write_mode_should_create_service_and_timer_per_job() {
    let e = Env::new();
    let unit_dir = e.root().join("units");

    let o = e.jobs(&["install-systemd", "--unit-dir", unit_dir.to_str().unwrap()]);

    assert!(o.status.success(), "{}", describe(&o));
    for j in JOBS {
        let svc = fs::read_to_string(unit_dir.join(format!("ghost-alpha-{j}.service")))
            .unwrap_or_else(|_| panic!("service for {j} not written"));
        assert!(svc.contains(&format!("jobs run {j}")));
        let timer = fs::read_to_string(unit_dir.join(format!("ghost-alpha-{j}.timer")))
            .unwrap_or_else(|_| panic!("timer for {j} not written"));
        assert!(timer.contains(&format!("Unit=ghost-alpha-{j}.service")));
    }
    assert_eq!(fs::read_dir(&unit_dir).unwrap().count(), 6);
    assert!(out(&o).contains("systemctl --user daemon-reload"));
    e.assert_no_tool_called();
}

#[test]
fn test_install_systemd_when_rerun_with_identical_files_should_skip_them() {
    let e = Env::new();
    let dir = e.root().join("units");
    let args = ["install-systemd", "--unit-dir", dir.to_str().unwrap()];
    assert!(e.jobs(&args).status.success());
    let before = fs::read_to_string(dir.join("ghost-alpha-backup.service")).unwrap();

    let o = e.jobs(&args);

    assert!(o.status.success(), "{}", describe(&o));
    let all = format!("{}{}", out(&o), err(&o)).to_lowercase();
    assert!(all.contains("skip"), "{all}");
    assert_eq!(
        fs::read_to_string(dir.join("ghost-alpha-backup.service")).unwrap(),
        before
    );
    e.assert_no_tool_called();
}

#[test]
fn test_install_systemd_when_existing_file_differs_should_refuse_until_force() {
    let e = Env::new();
    let dir = e.root().join("units");
    let args = ["install-systemd", "--unit-dir", dir.to_str().unwrap()];
    assert!(e.jobs(&args).status.success());
    let path = dir.join("ghost-alpha-backup.timer");
    let pristine = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{pristine}# hand edit\n")).unwrap();

    let refused = e.jobs(&args);

    assert!(!refused.status.success(), "{}", describe(&refused));
    assert!(err(&refused).contains("--force"), "{}", describe(&refused));
    assert!(fs::read_to_string(&path).unwrap().contains("# hand edit"));

    let forced = e.jobs(&[
        "install-systemd",
        "--unit-dir",
        dir.to_str().unwrap(),
        "--force",
    ]);
    assert!(forced.status.success(), "{}", describe(&forced));
    assert_eq!(fs::read_to_string(&path).unwrap(), pristine);
    e.assert_no_tool_called();
}

// ------------------------------------------------------------------ install-launchd

#[test]
fn test_install_launchd_when_dry_run_should_print_plists_and_bootstrap_commands_only() {
    let e = Env::new();
    let agents = e.root().join("agents");

    let o = e.jobs(&[
        "install-launchd",
        "--dry-run",
        "--agent-dir",
        agents.to_str().unwrap(),
    ]);

    assert!(o.status.success(), "{}", describe(&o));
    let s = out(&o);
    for j in JOBS {
        assert!(s.contains(&format!("com.ghost-alpha.{j}")), "{j}\n{s}");
    }
    assert!(s.contains("<key>StartCalendarInterval</key>"), "{s}");
    assert!(s.contains("<key>ProgramArguments</key>"), "{s}");
    assert!(s.contains("Europe/Berlin"), "timezone note in header\n{s}");
    assert!(s.contains("launchctl bootstrap gui/"), "{s}");
    assert!(!agents.exists() || fs::read_dir(&agents).unwrap().next().is_none());
    e.assert_no_tool_called();
}

#[test]
fn test_install_launchd_when_write_mode_should_create_one_plist_per_job() {
    let e = Env::new();
    let agents = e.root().join("agents");

    let o = e.jobs(&["install-launchd", "--agent-dir", agents.to_str().unwrap()]);

    assert!(o.status.success(), "{}", describe(&o));
    for j in JOBS {
        let p = agents.join(format!("com.ghost-alpha.{j}.plist"));
        let text = fs::read_to_string(&p).unwrap_or_else(|_| panic!("{} missing", p.display()));
        assert!(text.contains(&format!("<string>{j}</string>")));
    }
    assert_eq!(fs::read_dir(&agents).unwrap().count(), 3);
    assert!(out(&o).contains("launchctl bootstrap gui/"));
    e.assert_no_tool_called();
}

#[test]
fn test_install_launchd_when_rerun_or_edited_should_skip_identical_and_refuse_differing_until_force(
) {
    let e = Env::new();
    let dir = e.root().join("agents");
    let args = ["install-launchd", "--agent-dir", dir.to_str().unwrap()];
    assert!(e.jobs(&args).status.success());

    let again = e.jobs(&args);
    assert!(again.status.success(), "{}", describe(&again));
    assert!(format!("{}{}", out(&again), err(&again))
        .to_lowercase()
        .contains("skip"));

    let path = dir.join("com.ghost-alpha.health.plist");
    let pristine = fs::read_to_string(&path).unwrap();
    fs::write(&path, format!("{pristine}<!-- edited -->\n")).unwrap();
    let refused = e.jobs(&args);
    assert!(!refused.status.success(), "{}", describe(&refused));
    assert!(err(&refused).contains("--force"), "{}", describe(&refused));
    assert!(fs::read_to_string(&path)
        .unwrap()
        .contains("<!-- edited -->"));

    let forced = e.jobs(&[
        "install-launchd",
        "--agent-dir",
        dir.to_str().unwrap(),
        "--force",
    ]);
    assert!(forced.status.success(), "{}", describe(&forced));
    assert_eq!(fs::read_to_string(&path).unwrap(), pristine);
    e.assert_no_tool_called();
}

#[test]
fn test_install_when_dry_run_without_dir_flags_should_not_touch_home() {
    let e = Env::new();
    for sub in ["install-systemd", "install-launchd"] {
        let o = e.jobs(&[sub, "--dry-run"]);
        assert!(o.status.success(), "{sub}: {}", describe(&o));
    }
    assert_eq!(
        fs::read_dir(e.root().join("home")).unwrap().count(),
        0,
        "dry-run must not create files under HOME"
    );
    e.assert_no_tool_called();
}

// ------------------------------------------------------------------ R1: lock wait via config

#[test]
fn test_jobs_run_when_lock_stays_held_should_wait_lock_wait_secs_then_exit_5() {
    let e = Env::new();
    e.write_config_with(1, "");
    let held = fs::File::create(e.lock_file()).unwrap();
    held.try_lock().unwrap();

    let t0 = std::time::Instant::now();
    let o = e.jobs(&["run", "backup"]);
    let elapsed = t0.elapsed();

    assert_eq!(code(&o), 5, "{}", describe(&o));
    assert!(
        elapsed >= std::time::Duration::from_millis(900),
        "should have waited ~1 s, took {elapsed:?}"
    );
    assert!(elapsed < std::time::Duration::from_secs(8), "{elapsed:?}");
    drop(held);
}

// ------------------------------------------------------------------ m2: launchd log dir

#[test]
fn test_install_launchd_when_write_mode_should_create_home_library_logs_dir() {
    let e = Env::new();
    let agents = e.root().join("agents");
    let logs = e.root().join("home/Library/Logs/ghost-alpha");
    assert!(!logs.exists());

    let o = e.jobs(&["install-launchd", "--agent-dir", agents.to_str().unwrap()]);

    assert!(o.status.success(), "{}", describe(&o));
    assert!(logs.is_dir(), "{} not created", logs.display());
}

#[test]
fn test_install_launchd_when_dry_run_should_not_create_logs_dir() {
    let e = Env::new();
    let o = e.jobs(&["install-launchd", "--dry-run"]);
    assert!(o.status.success(), "{}", describe(&o));
    assert!(!e.root().join("home/Library").exists());
}

// ------------------------------------------------------------------ m4: no Finnhub key needed

fn drop_finnhub_key(e: &Env) {
    let t = fs::read_to_string(e.config()).unwrap();
    let t = t.replace("[finnhub]\napi_key = \"k\"\n", "").replace(
        "active_provider = \"yahoo\"",
        "active_provider = \"finnhub\"",
    );
    assert!(!t.contains("api_key"), "{t}");
    fs::write(e.config(), t).unwrap();
}

#[test]
fn test_jobs_list_status_and_backup_when_no_finnhub_key_should_still_work() {
    let e = Env::new();
    drop_finnhub_key(&e);

    let l = e.jobs(&["list", "--format", "json"]);
    assert!(l.status.success(), "list: {}", describe(&l));
    let s = e.jobs(&["status", "--format", "json"]);
    assert!(s.status.success(), "status: {}", describe(&s));
    let r = e.jobs(&["run", "backup"]);
    assert_eq!(code(&r), 0, "run backup: {}", describe(&r));
    assert_eq!(fs::read_dir(e.backup_dir()).unwrap().count(), 1);
}

// ------------------------------------------------------------------ m5: resolved paths

#[test]
fn test_install_when_db_missing_should_print_resolved_paths_and_warn() {
    let e = Env::new();
    fs::remove_file(e.db()).unwrap();
    for sub in ["install-systemd", "install-launchd"] {
        let o = e.jobs(&[sub, "--dry-run"]);
        assert!(o.status.success(), "{sub}: {}", describe(&o));
        let all = format!("{}{}", out(&o), err(&o));
        assert!(all.contains("ga.db"), "{sub}: DB path not printed\n{all}");
        assert!(all.contains("logs"), "{sub}: log dir not printed\n{all}");
        assert!(
            all.contains("backups"),
            "{sub}: backup dir not printed\n{all}"
        );
        assert!(
            all.to_lowercase().contains("warn"),
            "{sub}: missing DB must produce a warning\n{all}"
        );
    }
}

#[test]
fn test_install_when_db_exists_should_print_paths_without_warning() {
    let e = Env::new();
    assert!(e.db().exists(), "Env::new pre-creates the DB");
    for sub in ["install-systemd", "install-launchd"] {
        let o = e.jobs(&[sub, "--dry-run"]);
        assert!(o.status.success(), "{sub}: {}", describe(&o));
        let all = format!("{}{}", out(&o), err(&o));
        assert!(all.contains("ga.db"), "{sub}\n{all}");
        assert!(!all.to_lowercase().contains("warn"), "{sub}\n{all}");
    }
}

// ------------------------------------------------------------------ nit: --days clamp

#[test]
fn test_jobs_status_when_days_zero_or_huge_should_clamp_without_panic() {
    let e = Env::new();
    let zero = json(&e.jobs(&["status", "--days", "0", "--format", "json"]));
    assert_eq!(zero["days"], 1);
    let huge = json(&e.jobs(&["status", "--days", "4294967295", "--format", "json"]));
    assert_eq!(huge["days"], 3650);
    let edge = json(&e.jobs(&["status", "--days", "3650", "--format", "json"]));
    assert_eq!(edge["days"], 3650);
}

// ------------------------------------------------------------------ N1: config, secrets file, DB

/// Names of everything under `dir`, recursively (to prove "nothing was created").
fn tree(dir: &std::path::Path) -> Vec<String> {
    let mut out = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            out.push(p.strip_prefix(dir).unwrap().display().to_string());
            if p.is_dir() {
                stack.push(p);
            }
        }
    }
    out.sort();
    out
}

/// The dotenvy secrets file `ghost-alpha` auto-loads from the working directory.
fn secrets_file(e: &Env) -> PathBuf {
    e.root().join("cwd").join(".env")
}

/// Drop `[storage]` from the config so the DB path comes only from the secrets file or default.
fn drop_storage_section(e: &Env) {
    let t = fs::read_to_string(e.config()).unwrap();
    let start = t.find("[storage]").unwrap();
    let end = t[start..].find("[jobs]").unwrap() + start;
    fs::write(e.config(), format!("{}{}", &t[..start], &t[end..])).unwrap();
}

/// A pre-migrated DB holding a marker table, to tell it apart from any freshly created one.
fn marker_db(path: &std::path::Path) {
    ghost_alpha::jobs::JobStore::open(path).unwrap();
    let c = rusqlite::Connection::open(path).unwrap();
    c.execute_batch(
        "CREATE TABLE marker_real_db (x INTEGER); INSERT INTO marker_real_db VALUES (42);",
    )
    .unwrap();
}

#[test]
fn test_jobs_run_when_db_path_only_in_secrets_file_should_back_up_that_db() {
    let e = Env::new();
    drop_storage_section(&e);
    let real = e.root().join("real.db");
    marker_db(&real);
    fs::write(
        secrets_file(&e),
        format!("GHOST_ALPHA_DB_PATH={}\n", real.display()),
    )
    .unwrap();

    let o = e.jobs(&["run", "backup"]);

    assert_eq!(code(&o), 0, "{}", describe(&o));
    assert!(
        !e.root().join("cwd").join("ghost_alpha.db").exists(),
        "a new empty default DB must not be created in the working dir"
    );
    let files: Vec<_> = fs::read_dir(e.backup_dir())
        .unwrap()
        .map(|d| d.unwrap().path())
        .collect();
    assert_eq!(files.len(), 1, "{files:?}");
    let conn = rusqlite::Connection::open(&files[0]).unwrap();
    let marker: i64 = conn
        .query_row("SELECT x FROM marker_real_db", [], |r| r.get(0))
        .expect("backup must contain the real DB's data");
    assert_eq!(marker, 42);
}

#[test]
fn test_jobs_run_when_pause_file_only_in_secrets_file_should_be_honoured() {
    let e = Env::new();
    let envpause = e.root().join("env-only-pause");
    fs::write(&envpause, "").unwrap();
    assert!(!e.pause_file().exists());
    fs::write(
        secrets_file(&e),
        format!("GHOST_ALPHA_PAUSE_FILE={}\n", envpause.display()),
    )
    .unwrap();

    let o = e.jobs(&["run", "backup"]);

    assert_eq!(code(&o), 0, "{}", describe(&o));
    assert!(!e.backup_dir().exists() || fs::read_dir(e.backup_dir()).unwrap().next().is_none());
    let st = json(&e.jobs(&["status", "--format", "json"]));
    assert_eq!(st["paused"], true);
    assert_eq!(job_entry(&st, "backup")["last_run"]["status"], "paused");
}

#[test]
fn test_jobs_commands_when_config_file_missing_should_exit_64_naming_path_and_create_nothing() {
    let e = Env::new();
    let missing = e.root().join("nope").join("missing.toml");
    let before = tree(&e.root());
    for args in [
        vec!["run", "backup"],
        vec!["status"],
        vec!["list"],
        vec!["status", "--format", "json"],
    ] {
        let o = e
            .ghost_bare()
            .arg("-c")
            .arg(&missing)
            .arg("jobs")
            .args(&args)
            .output()
            .unwrap();
        assert_eq!(code(&o), 64, "{args:?}: {}", describe(&o));
        assert!(
            err(&o).contains(missing.to_str().unwrap()),
            "{args:?} stderr must name the path: {}",
            describe(&o)
        );
    }
    assert_eq!(tree(&e.root()), before, "nothing may be created");
}

#[test]
fn test_jobs_run_and_status_when_db_missing_should_exit_64_with_migrate_hint_and_not_create_it() {
    let e = Env::new();
    fs::remove_file(e.db()).unwrap();
    let before = tree(&e.root());
    for args in [vec!["run", "backup"], vec!["status"]] {
        let o = e.jobs(&args);
        assert_eq!(code(&o), 64, "{args:?}: {}", describe(&o));
        assert!(err(&o).contains("migrate"), "{args:?}: {}", describe(&o));
        assert!(!e.db().exists(), "{args:?} must not create the DB");
    }
    assert_eq!(tree(&e.root()), before, "no DB, backups or logs created");
}

// ------------------------------------------------------------------ m9: default lock wait in units

#[test]
fn test_install_systemd_when_lock_wait_not_configured_should_add_default_2400_to_timeout_start() {
    let e = Env::new();
    let t = fs::read_to_string(e.config())
        .unwrap()
        .replace("lock_wait_secs = 0\n", "");
    assert!(!t.contains("lock_wait_secs"));
    fs::write(e.config(), t).unwrap();
    let list = json(&e.jobs(&["list", "--format", "json"]));
    let mut want: Vec<String> = list
        .as_array()
        .unwrap()
        .iter()
        .map(|j| {
            format!(
                "TimeoutStartSec={}",
                j["timeout_secs"].as_u64().unwrap() + 2400 + 60
            )
        })
        .collect();
    want.sort();

    let o = e.jobs(&["install-systemd", "--dry-run"]);

    assert!(o.status.success(), "{}", describe(&o));
    let mut got: Vec<String> = out(&o)
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| l.starts_with("TimeoutStartSec="))
        .collect();
    got.sort();
    assert_eq!(
        got, want,
        "one TimeoutStartSec = timeout + 2400 + 60 per job"
    );
}

// ------------------------------------------------------------------ round 4: DB removed mid-wait

#[test]
fn test_jobs_run_when_db_removed_during_lock_wait_should_fail_and_not_recreate_it() {
    let e = Env::new();
    e.write_config_with(8, "");
    let held = fs::File::create(e.lock_file()).unwrap();
    held.try_lock().unwrap();
    let db = e.db();
    // The process starts well within 1.5 s and opens the DB, which then disappears; one second
    // later the lock is released and the run proceeds. (A very slow start only makes the test
    // pass vacuously via exit 64, never fail.)
    let h = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(1500));
        fs::remove_file(&db).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1000));
        drop(held);
    });

    let o = e.jobs(&["run", "backup"]);
    h.join().unwrap();

    assert_ne!(code(&o), 0, "{}", describe(&o));
    assert!(!err(&o).trim().is_empty(), "{}", describe(&o));
    for suffix in ["", "-journal", "-wal", "-shm"] {
        let p = format!("{}{suffix}", e.db().display());
        assert!(!std::path::Path::new(&p).exists(), "{p} was re-created");
    }
    let backups: Vec<_> = fs::read_dir(e.backup_dir())
        .map(|d| d.map(|x| x.unwrap().file_name()).collect())
        .unwrap_or_default();
    assert!(
        backups.is_empty(),
        "no backup of a new empty DB: {backups:?}"
    );
}
