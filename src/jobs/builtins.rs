//! The jobs shipped in this slice (`momentum-eod`, `health`, `backup`) and the in-process
//! built-ins. Time and paths are injected so everything here is testable without the clock
//! or the network.

use std::path::Path;
use std::time::Duration;

use chrono::{DateTime, Utc};
use chrono_tz::Tz;

use super::config::JobsConfig;
use super::runner::{Builtin, JobKind, JobSpec, Registry};
use super::schedule::Schedule;
use super::store::JobStore;
use super::{JobError, RunStatus};

/// A run is "late" when a scheduled fire in the last this many hours has no healthy run.
const HEALTH_LOOKBACK_HOURS: i64 = 26;
const BACKUP_PREFIX: &str = "ghost_alpha-";
const BACKUP_SUFFIX: &str = ".db";

/// What a built-in job returns to the runner.
#[derive(Debug, Clone, PartialEq)]
pub struct BuiltinOutcome {
    /// `Ok` or `Partial`.
    pub status: RunStatus,
    pub rows_touched: Option<i64>,
    pub message: Option<String>,
}

/// The three jobs of this slice, in order. Pure: the binary and config paths are injected.
pub fn builtin_registry(_cfg: &JobsConfig, exe: &Path, config_path: &Path) -> Registry {
    let screen_args: Vec<String> = [
        "-c",
        &config_path.to_string_lossy(),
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

    Registry::new(vec![
        JobSpec {
            name: "momentum-eod".to_string(),
            description: "End-of-day momentum screen (Minervini, top 50)".to_string(),
            schedules: vec![Schedule::weekdays(13, 30)],
            timeout: Duration::from_secs(30 * 60),
            max_attempts: 3,
            backoff: vec![Duration::from_secs(30), Duration::from_secs(120)],
            kind: JobKind::Command {
                program: exe.to_string_lossy().into_owned(),
                args: screen_args,
            },
        },
        JobSpec {
            name: "health".to_string(),
            description: "Flags jobs that missed their schedule or whose last run went wrong"
                .to_string(),
            schedules: vec![Schedule::daily(14, 45)],
            timeout: Duration::from_secs(5 * 60),
            max_attempts: 1,
            backoff: vec![],
            kind: JobKind::Builtin(Builtin::Health),
        },
        JobSpec {
            name: "backup".to_string(),
            description: "Consistent copy of the database, keeping the newest backups".to_string(),
            schedules: vec![Schedule::daily(23, 0)],
            timeout: Duration::from_secs(10 * 60),
            max_attempts: 2,
            backoff: vec![Duration::from_secs(30)],
            kind: JobKind::Builtin(Builtin::Backup),
        },
    ])
}

/// Check every other scheduled job.
///
/// A job is *late* when one of its schedules fired in `(now - 26 h, now]` and it has no `ok` or
/// `paused` row started after the latest such fire. Independently, a job whose most recent row
/// is `failed`, `timeout` or `blocked` is reported. Any late or bad job gives `Partial`.
pub fn run_health(
    store: &JobStore,
    registry: &Registry,
    timezone: &str,
    now: DateTime<Utc>,
) -> Result<BuiltinOutcome, JobError> {
    let since = now - chrono::Duration::hours(HEALTH_LOOKBACK_HOURS);
    let mut problems: Vec<String> = Vec::new();
    let mut checked = 0i64;

    for spec in registry.iter() {
        if matches!(spec.kind, JobKind::Builtin(Builtin::Health)) || spec.name == "health" {
            continue;
        }
        if spec.schedules.is_empty() {
            continue;
        }
        checked += 1;
        let rows = store.runs(Some(&spec.name))?;

        let last_fire = spec
            .schedules
            .iter()
            .filter_map(|s| s.last_fire_in(timezone, since, now))
            .max();
        if let Some(fire) = last_fire {
            let healthy = rows.iter().any(|r| {
                r.started_at > fire && matches!(r.status, RunStatus::Ok | RunStatus::Paused)
            });
            if !healthy {
                problems.push(format!(
                    "{}: late (expected {}, no ok run since)",
                    spec.name,
                    fire.to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
                ));
            }
        }
        if let Some(last) = rows.last() {
            if matches!(
                last.status,
                RunStatus::Failed | RunStatus::Timeout | RunStatus::Blocked
            ) {
                problems.push(format!(
                    "{}: last run {} at {}",
                    spec.name,
                    last.status.as_str(),
                    last.started_at
                        .to_rfc3339_opts(chrono::SecondsFormat::Secs, true)
                ));
            }
        }
    }

    if problems.is_empty() {
        Ok(BuiltinOutcome {
            status: RunStatus::Ok,
            rows_touched: Some(checked),
            message: Some(format!("{checked} scheduled job(s) healthy")),
        })
    } else {
        Ok(BuiltinOutcome {
            status: RunStatus::Partial,
            rows_touched: Some(checked),
            message: Some(problems.join("\n")),
        })
    }
}

/// `VACUUM INTO` a dated copy in `backup_dir`, then keep only the newest `keep`
/// `ghost_alpha-*.db` files in that directory.
pub fn run_backup(
    store: &JobStore,
    backup_dir: &Path,
    keep: usize,
    timezone: &str,
    now: DateTime<Utc>,
) -> Result<BuiltinOutcome, JobError> {
    let tz: Tz = timezone
        .parse()
        .map_err(|_| JobError::Other(format!("invalid time zone '{timezone}'")))?;
    let date = now.with_timezone(&tz).format("%Y-%m-%d");
    std::fs::create_dir_all(backup_dir)?;
    let final_name = format!("{BACKUP_PREFIX}{date}{BACKUP_SUFFIX}");
    let tmp_name = format!("{final_name}.tmp");
    let final_path = backup_dir.join(&final_name);
    let tmp_path = backup_dir.join(&tmp_name);

    // Remove stale temp files left by an earlier crashed run (exact names only, other days).
    for entry in std::fs::read_dir(backup_dir)?.filter_map(|e| e.ok()) {
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name != tmp_name
            && name.strip_suffix(".tmp").is_some_and(is_backup_name)
            && entry.file_type().map(|t| t.is_file()).unwrap_or(false)
        {
            std::fs::remove_file(entry.path())?;
        }
    }

    // VACUUM INTO refuses an existing file.
    if tmp_path.exists() {
        std::fs::remove_file(&tmp_path)?;
    }
    let conn = store.connect()?;
    conn.execute("VACUUM INTO ?1", [tmp_path.to_string_lossy().as_ref()])?;
    drop(conn);
    // Make the copy durable before it takes the final name.
    std::fs::OpenOptions::new()
        .write(true)
        .open(&tmp_path)?
        .sync_all()?;
    std::fs::rename(&tmp_path, &final_path)?;
    #[cfg(unix)]
    std::fs::File::open(backup_dir)?.sync_all()?;

    let mut names: Vec<String> = std::fs::read_dir(backup_dir)?
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map(|t| t.is_file()).unwrap_or(false))
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| is_backup_name(n))
        .collect();
    names.sort();
    let excess = names.len().saturating_sub(keep.max(1));
    let mut pruned = 0i64;
    for name in names.iter().take(excess) {
        std::fs::remove_file(backup_dir.join(name))?;
        pruned += 1;
    }

    Ok(BuiltinOutcome {
        status: RunStatus::Ok,
        rows_touched: Some(1),
        message: Some(format!(
            "wrote {} (pruned {pruned} old backup(s))",
            final_path.display()
        )),
    })
}

/// Exactly `ghost_alpha-YYYY-MM-DD.db` with a real calendar date.
fn is_backup_name(name: &str) -> bool {
    name.strip_prefix(BACKUP_PREFIX)
        .and_then(|rest| rest.strip_suffix(BACKUP_SUFFIX))
        .is_some_and(|date| {
            date.len() == 10
                && date.bytes().all(|b| b.is_ascii_digit() || b == b'-')
                && chrono::NaiveDate::parse_from_str(date, "%Y-%m-%d").is_ok()
        })
}
