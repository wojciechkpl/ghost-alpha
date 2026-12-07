//! `ghost-alpha jobs ...`: list, run and inspect jobs, and render systemd / launchd units.
//!
//! The install commands only render and write files and print the commands to run next.
//! They never execute `systemctl`, `loginctl` or `launchctl`.

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use chrono::{DateTime, SecondsFormat, Utc};
use clap::{Subcommand, ValueEnum};
use serde_json::json;

use crate::config::{StorageConfig, ENV_DB_PATH};
use crate::jobs::{
    builtin_registry, is_stale_running, plist_file_name, render_plist, render_service,
    render_timer, resolve_lock_dir, resolve_pause_file, service_file_name, timer_file_name, JobRun,
    JobSpec, JobStore, JobsConfig, Registry, Runner, RunnerSettings, UnitContext, EXIT_USAGE,
    LOCK_FILE_NAME,
};

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum JobsFormat {
    Table,
    Json,
}

#[derive(Subcommand, Debug)]
pub enum JobsCommand {
    /// List registered jobs with their schedules, timeouts and attempts
    List {
        /// Output format
        #[arg(long, value_enum, default_value = "table")]
        format: JobsFormat,
    },
    /// Run one job now (pause file, lock, timeout and retries apply). Exits with the run's code
    Run {
        /// Job name (see `jobs list`)
        job: String,
    },
    /// Last run per job, run counts, and the pause and lock state
    Status {
        /// Count runs started in the last N days
        #[arg(long, default_value_t = 14)]
        days: u32,
        /// Output format
        #[arg(long, value_enum, default_value = "table")]
        format: JobsFormat,
    },
    /// Render systemd user units (service + timer per job); never runs systemctl
    InstallSystemd {
        /// Print the units instead of writing them
        #[arg(long)]
        dry_run: bool,
        /// Target directory (default ~/.config/systemd/user)
        #[arg(long)]
        unit_dir: Option<PathBuf>,
        /// Overwrite files whose content differs
        #[arg(long)]
        force: bool,
    },
    /// Render launchd plists (one per job); never runs launchctl
    InstallLaunchd {
        /// Print the plists instead of writing them
        #[arg(long)]
        dry_run: bool,
        /// Target directory (default ~/Library/LaunchAgents)
        #[arg(long)]
        agent_dir: Option<PathBuf>,
        /// Overwrite files whose content differs
        #[arg(long)]
        force: bool,
    },
}

/// The slice of `config.toml` the jobs commands need. Loaded on its own, so a missing Finnhub
/// key (or any other section) never blocks `health` or `backup`.
pub struct JobsEnv {
    pub jobs: JobsConfig,
    pub db_path: String,
}

#[derive(serde::Deserialize, Default)]
struct JobsFile {
    #[serde(default)]
    storage: StorageConfig,
    #[serde(default)]
    jobs: JobsConfig,
}

/// Read `[jobs]` and `[storage]` from `path` (defaults if the file is absent); the
/// `GHOST_ALPHA_DB_PATH` override applies as for the other commands.
pub fn load_env(path: &str) -> Result<JobsEnv> {
    let file: JobsFile = match std::fs::read_to_string(path) {
        Ok(text) => toml::from_str(&text).with_context(|| format!("cannot parse config {path}"))?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => JobsFile::default(),
        Err(e) => return Err(e).with_context(|| format!("cannot read config {path}")),
    };
    file.jobs
        .validate()
        .map_err(|e| anyhow::anyhow!("invalid [jobs] config: {e}"))?;
    let mut db_path = file.storage.db_path;
    if let Ok(p) = std::env::var(ENV_DB_PATH) {
        if !p.trim().is_empty() {
            db_path = p;
        }
    }
    Ok(JobsEnv {
        jobs: file.jobs,
        db_path,
    })
}

/// Run a jobs subcommand and return the process exit code.
pub fn run(action: JobsCommand, config_path: &str) -> Result<i32> {
    // Same as `AppConfig::from_file`: the secrets file may set GHOST_ALPHA_DB_PATH etc.
    crate::config::load_dotenv();
    if !Path::new(config_path).is_file() {
        eprintln!("config file not found: {config_path}");
        return Ok(EXIT_USAGE);
    }
    let cfg = &load_env(config_path)?;
    let exe = std::env::current_exe()
        .and_then(std::fs::canonicalize)
        .context("cannot determine the ghost-alpha binary path")?;
    let config_abs = absolute(Path::new(config_path))?;
    let registry = builtin_registry(&cfg.jobs, &exe, &config_abs);
    let home = std::env::var_os("HOME").map(PathBuf::from);

    match action {
        JobsCommand::List { format } => {
            list(&registry, &cfg.jobs.timezone, format)?;
            Ok(0)
        }
        JobsCommand::Run { job } => {
            let Some(store) = open_db(cfg)? else {
                return Ok(EXIT_USAGE);
            };
            let settings = settings(cfg, home.as_deref())?;
            let flag = interrupt_flag()?;
            let runner = Runner::new(registry.clone(), store, settings).with_interrupt_flag(flag);
            let report = runner.run(&job)?;
            match report.status {
                None => {
                    let known: Vec<&str> = registry.iter().map(|j| j.name.as_str()).collect();
                    eprintln!("unknown job '{job}' (known: {})", known.join(", "));
                    Ok(EXIT_USAGE)
                }
                Some(status) => {
                    if let Some(msg) = &report.message {
                        println!("{msg}");
                    }
                    println!("{job}: {status} (attempts: {})", report.attempts);
                    Ok(report.exit_code)
                }
            }
        }
        JobsCommand::Status { days, format } => {
            let days = days.clamp(1, 3650);
            let Some(store) = open_db(cfg)? else {
                return Ok(EXIT_USAGE);
            };
            let settings = settings(cfg, home.as_deref())?;
            status(&registry, &store, &settings, days, format)?;
            Ok(0)
        }
        JobsCommand::InstallSystemd {
            dry_run,
            unit_dir,
            force,
        } => {
            let ctx = unit_context(cfg, exe, config_abs, home.clone())?;
            let dir = match unit_dir {
                Some(d) => d,
                None => home_dir(&home)?.join(".config/systemd/user"),
            };
            let mut files = Vec::new();
            for spec in registry.iter() {
                files.push((service_file_name(&spec.name), render_service(spec, &ctx)));
                files.push((timer_file_name(&spec.name), render_timer(spec, &ctx)));
            }
            write_units(&dir, &files, dry_run, force)?;
            let lock_dir = settings(cfg, home.as_deref())?.lock_dir;
            print_resolved_paths(cfg, &ctx.data_dir, lock_dir);
            println!();
            println!("Next steps (nothing was run for you):");
            println!("  systemctl --user daemon-reload");
            for spec in registry.iter() {
                println!(
                    "  systemctl --user enable --now {}",
                    timer_file_name(&spec.name)
                );
            }
            println!("  loginctl enable-linger $USER");
            Ok(0)
        }
        JobsCommand::InstallLaunchd {
            dry_run,
            agent_dir,
            force,
        } => {
            let ctx = unit_context(cfg, exe, config_abs, home.clone())?;
            let dir = match agent_dir {
                Some(d) => d,
                None => home_dir(&home)?.join("Library/LaunchAgents"),
            };
            let files: Vec<(String, String)> = registry
                .iter()
                .map(|spec| (plist_file_name(&spec.name), render_plist(spec, &ctx)))
                .collect();
            write_units(&dir, &files, dry_run, force)?;
            if !dry_run {
                let logs = ctx.home.join("Library/Logs/ghost-alpha");
                std::fs::create_dir_all(&logs)
                    .with_context(|| format!("cannot create {}", logs.display()))?;
            }
            let lock_dir = settings(cfg, home.as_deref())?.lock_dir;
            print_resolved_paths(cfg, &ctx.data_dir, lock_dir);
            println!();
            println!("Next steps (nothing was run for you):");
            for (name, _) in &files {
                println!(
                    "  launchctl bootstrap gui/$(id -u) {}",
                    shell_quote(&dir.join(name).to_string_lossy())
                );
            }
            Ok(0)
        }
    }
}

/// A flag set by SIGINT, SIGTERM and SIGHUP (unix); the runner then kills its child and exits 130.
fn interrupt_flag() -> Result<std::sync::Arc<std::sync::atomic::AtomicBool>> {
    let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    #[cfg(unix)]
    for sig in [
        signal_hook::consts::SIGINT,
        signal_hook::consts::SIGTERM,
        signal_hook::consts::SIGHUP,
    ] {
        signal_hook::flag::register(sig, flag.clone()).context("cannot register signal handler")?;
    }
    Ok(flag)
}

/// Open the existing database; a missing one is a usage error (exit 64), never created here.
fn open_db(cfg: &JobsEnv) -> Result<Option<JobStore>> {
    let path = Path::new(&cfg.db_path);
    if !path.is_file() {
        eprintln!(
            "database {} does not exist; run `ghost-alpha migrate` once first",
            path.display()
        );
        return Ok(None);
    }
    Ok(Some(
        JobStore::open_existing(path).context("cannot open the jobs database")?,
    ))
}

/// Single-quote a word for a POSIX shell.
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Show where the units will look for data (relative paths resolve against the working
/// directory the units use) and warn when the database file is not there yet.
fn print_resolved_paths(cfg: &JobsEnv, data_dir: &Path, lock_dir: PathBuf) {
    let resolve = |p: &str| data_dir.join(p);
    let db = resolve(&cfg.db_path);
    println!();
    println!("Resolved paths (working directory {}):", data_dir.display());
    println!("  database: {}", db.display());
    println!("  logs:     {}", resolve(&cfg.jobs.log_dir).display());
    println!("  backups:  {}", resolve(&cfg.jobs.backup_dir).display());
    println!("  lock:     {}", lock_dir.join(LOCK_FILE_NAME).display());
    if !db.exists() {
        println!(
            "WARNING: the database file {} does not exist; check the working directory and [storage] db_path",
            db.display()
        );
    }
}

fn absolute(p: &Path) -> Result<PathBuf> {
    match std::fs::canonicalize(p) {
        Ok(c) => Ok(c),
        Err(_) if p.is_absolute() => Ok(p.to_path_buf()),
        Err(_) => Ok(std::env::current_dir()?.join(p)),
    }
}

fn home_dir(home: &Option<PathBuf>) -> Result<&Path> {
    home.as_deref()
        .context("HOME is not set; pass the directory flag explicitly")
}

fn unit_context(
    cfg: &JobsEnv,
    exe: PathBuf,
    config: PathBuf,
    home: Option<PathBuf>,
) -> Result<UnitContext> {
    let data_dir = std::fs::canonicalize(std::env::current_dir()?)?;
    let home = match home {
        Some(h) => h,
        None => bail!("HOME is not set"),
    };
    Ok(UnitContext {
        exe,
        config,
        data_dir,
        timezone: cfg.jobs.timezone.clone(),
        lock_wait_secs: cfg.jobs.lock_wait_secs,
        home,
    })
}

fn settings(cfg: &JobsEnv, home: Option<&Path>) -> Result<RunnerSettings> {
    let env_pause = std::env::var("GHOST_ALPHA_PAUSE_FILE").ok();
    let xdg = std::env::var("XDG_RUNTIME_DIR").ok();
    let pause_set =
        env_pause.as_deref().is_some_and(|s| !s.is_empty()) || !cfg.jobs.pause_file.is_empty();
    let lock_set = !cfg.jobs.lock_dir.is_empty() || xdg.as_deref().is_some_and(|s| !s.is_empty());
    let home_path = match home {
        Some(h) => h.to_path_buf(),
        None if pause_set && lock_set => PathBuf::new(),
        None => bail!("HOME is not set; set it or configure [jobs] pause_file and lock_dir"),
    };
    Ok(RunnerSettings {
        pause_file: resolve_pause_file(env_pause.as_deref(), &cfg.jobs.pause_file, &home_path),
        lock_dir: resolve_lock_dir(&cfg.jobs.lock_dir, xdg.as_deref(), &home_path),
        log_dir: PathBuf::from(&cfg.jobs.log_dir),
        backup_dir: PathBuf::from(&cfg.jobs.backup_dir),
        backup_keep: cfg.jobs.backup_keep,
        timezone: cfg.jobs.timezone.clone(),
        host: hostname(),
        lock_wait: std::time::Duration::from_secs(cfg.jobs.lock_wait_secs),
        output_cap_bytes: 16 * 1024 * 1024,
    })
}

/// Best-effort host name, to tell machines apart in `job_runs`.
fn hostname() -> String {
    if let Ok(h) = std::env::var("HOSTNAME") {
        if !h.trim().is_empty() {
            return h.trim().to_string();
        }
    }
    if let Ok(h) = std::fs::read_to_string("/etc/hostname") {
        if !h.trim().is_empty() {
            return h.trim().to_string();
        }
    }
    std::process::Command::new("hostname")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "unknown".to_string())
}

fn schedules_of(spec: &JobSpec, tz: &str) -> Vec<String> {
    spec.schedules.iter().map(|s| s.on_calendar(tz)).collect()
}

fn list(registry: &Registry, tz: &str, format: JobsFormat) -> Result<()> {
    match format {
        JobsFormat::Json => {
            let arr: Vec<_> = registry
                .iter()
                .map(|j| {
                    json!({
                        "name": j.name,
                        "description": j.description,
                        "schedules": schedules_of(j, tz),
                        "timeout_secs": j.timeout.as_secs(),
                        "max_attempts": j.max_attempts,
                    })
                })
                .collect();
            println!("{}", serde_json::to_string_pretty(&arr)?);
        }
        JobsFormat::Table => {
            println!(
                "{:<14} {:<36} {:>8} {:>8}  DESCRIPTION",
                "JOB", "SCHEDULE", "TIMEOUT", "ATTEMPTS"
            );
            for j in registry.iter() {
                let sched = {
                    let s = schedules_of(j, tz).join("; ");
                    if s.is_empty() {
                        "(manual)".to_string()
                    } else {
                        s
                    }
                };
                println!(
                    "{:<14} {:<36} {:>7}s {:>8}  {}",
                    j.name,
                    sched,
                    j.timeout.as_secs(),
                    j.max_attempts,
                    j.description
                );
            }
        }
    }
    Ok(())
}

fn ts(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// Whether another process currently holds the runner lock. Never creates the file.
fn lock_is_held(lock_file: &Path) -> bool {
    match File::open(lock_file) {
        Ok(f) => matches!(f.try_lock(), Err(std::fs::TryLockError::WouldBlock)),
        Err(_) => false,
    }
}

fn status(
    registry: &Registry,
    store: &JobStore,
    settings: &RunnerSettings,
    days: u32,
    format: JobsFormat,
) -> Result<()> {
    let now = Utc::now();
    let since = now - chrono::Duration::days(i64::from(days));
    let paused = settings.pause_file.exists();
    let lock_file = settings.lock_dir.join(LOCK_FILE_NAME);
    let locked = lock_is_held(&lock_file);

    struct Entry {
        name: String,
        last: Option<(JobRun, bool)>,
        counts: BTreeMap<String, usize>,
    }
    let mut entries = Vec::new();
    for spec in registry.iter() {
        let last = store
            .last_run(&spec.name)?
            .map(|r| (is_stale_running(&r, spec.timeout, now), r))
            .map(|(stale, r)| (r, stale));
        let mut counts = BTreeMap::new();
        for r in store.runs_since(Some(&spec.name), since)? {
            *counts.entry(r.status.as_str().to_string()).or_insert(0) += 1;
        }
        entries.push(Entry {
            name: spec.name.clone(),
            last,
            counts,
        });
    }

    match format {
        JobsFormat::Json => {
            let jobs: Vec<_> = entries
                .iter()
                .map(|e| {
                    let last = e.last.as_ref().map(|(r, stale)| {
                        json!({
                            "status": r.status.as_str(),
                            "started_at": ts(r.started_at),
                            "finished_at": r.finished_at.map(ts),
                            "attempts": r.attempts,
                            "error": r.error,
                            "stale": stale,
                        })
                    });
                    json!({"name": e.name, "last_run": last, "counts": e.counts})
                })
                .collect();
            let v = json!({
                "days": days,
                "paused": paused,
                "pause_file": settings.pause_file.display().to_string(),
                "locked": locked,
                "lock_file": lock_file.display().to_string(),
                "jobs": jobs,
            });
            println!("{}", serde_json::to_string_pretty(&v)?);
        }
        JobsFormat::Table => {
            println!(
                "Pause: {} ({})",
                if paused { "PAUSED" } else { "not paused" },
                settings.pause_file.display()
            );
            println!(
                "Lock:  {} ({})",
                if locked { "HELD" } else { "free" },
                lock_file.display()
            );
            println!();
            println!(
                "{:<14} {:<16} {:<21} {:>8} {:>4}  ERROR",
                "JOB", "LAST STATUS", "STARTED (UTC)", "DURATION", "TRY"
            );
            for e in &entries {
                match &e.last {
                    None => println!("{:<14} {:<16} {:<21}", e.name, "(never run)", "-"),
                    Some((r, stale)) => {
                        let status = if *stale {
                            "running (stale)".to_string()
                        } else {
                            r.status.as_str().to_string()
                        };
                        let dur = r
                            .finished_at
                            .map(|f| format!("{}s", (f - r.started_at).num_seconds()))
                            .unwrap_or_else(|| "-".to_string());
                        let err = r
                            .error
                            .as_deref()
                            .map(|s| s.lines().next().unwrap_or("").chars().take(60).collect())
                            .unwrap_or_else(String::new);
                        println!(
                            "{:<14} {:<16} {:<21} {:>8} {:>4}  {}",
                            e.name,
                            status,
                            ts(r.started_at),
                            dur,
                            r.attempts,
                            err
                        );
                    }
                }
            }
            println!();
            println!("Runs in the last {days} day(s):");
            for e in &entries {
                let c: Vec<String> = e.counts.iter().map(|(k, v)| format!("{k}={v}")).collect();
                println!(
                    "  {:<14} {}",
                    e.name,
                    if c.is_empty() {
                        "none".to_string()
                    } else {
                        c.join(" ")
                    }
                );
            }
        }
    }
    Ok(())
}

/// Print (dry run) or write the rendered files. Identical files are skipped; a differing file
/// is an error unless `force` is set, and nothing is written when any file would be refused.
fn write_units(dir: &Path, files: &[(String, String)], dry_run: bool, force: bool) -> Result<()> {
    if dry_run {
        for (name, content) in files {
            println!("# ===== {} =====", dir.join(name).display());
            println!("{content}");
        }
        return Ok(());
    }
    if !force {
        let refused: Vec<String> = files
            .iter()
            .filter(|(name, content)| {
                std::fs::read_to_string(dir.join(name)).is_ok_and(|old| old != *content)
            })
            .map(|(name, _)| dir.join(name).display().to_string())
            .collect();
        if !refused.is_empty() {
            bail!(
                "refusing to overwrite {} file(s) with different content: {}; re-run with --force to overwrite",
                refused.len(),
                refused.join(", ")
            );
        }
    }
    std::fs::create_dir_all(dir).with_context(|| format!("cannot create {}", dir.display()))?;
    for (name, content) in files {
        let path = dir.join(name);
        if std::fs::read_to_string(&path).is_ok_and(|old| old == *content) {
            println!("skip  {} (identical)", path.display());
            continue;
        }
        std::fs::write(&path, content)
            .with_context(|| format!("cannot write {}", path.display()))?;
        println!("wrote {}", path.display());
    }
    Ok(())
}
