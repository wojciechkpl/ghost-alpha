//! Job registry and the runner: pause file, lock, attempts, backoff and a whole-run timeout.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use chrono_tz::Tz;

use super::builtins::{run_backup, run_health};
use super::schedule::Schedule;
use super::secrets::redact_secrets;
use super::store::{JobRun, JobStore};
use super::{JobError, RunStatus, EXIT_INTERRUPTED, EXIT_USAGE, LOCK_FILE_NAME};

/// How many trailing bytes of stderr are kept in the `error` column.
const ERROR_TAIL_BYTES: usize = 2048;
/// How often a running child is polled for exit.
const POLL_INTERVAL: Duration = Duration::from_millis(20);
/// How often a busy lock is retried.
const LOCK_POLL: Duration = Duration::from_millis(100);

/// In-process jobs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    Health,
    Backup,
}

/// What a job runs.
#[derive(Debug, Clone)]
pub enum JobKind {
    /// A child process.
    Command { program: String, args: Vec<String> },
    /// Runs inside the runner process.
    Builtin(Builtin),
}

/// A registered job.
#[derive(Debug, Clone)]
pub struct JobSpec {
    /// Kebab-case, unique.
    pub name: String,
    pub description: String,
    pub schedules: Vec<Schedule>,
    /// Covers the whole run: all attempts and backoff sleeps.
    pub timeout: Duration,
    /// 1 means no retry.
    pub max_attempts: u32,
    /// `backoff[i]` is slept after failed attempt `i + 1`.
    pub backoff: Vec<Duration>,
    pub kind: JobKind,
}

/// Jobs in registration order.
#[derive(Debug, Clone, Default)]
pub struct Registry {
    jobs: Vec<JobSpec>,
}

impl Registry {
    pub fn new(jobs: Vec<JobSpec>) -> Self {
        Self { jobs }
    }

    pub fn get(&self, name: &str) -> Option<&JobSpec> {
        self.jobs.iter().find(|j| j.name == name)
    }

    pub fn iter(&self) -> impl Iterator<Item = &JobSpec> {
        self.jobs.iter()
    }

    pub fn len(&self) -> usize {
        self.jobs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }
}

/// Paths and identity the runner needs.
#[derive(Debug, Clone)]
pub struct RunnerSettings {
    pub pause_file: PathBuf,
    pub lock_dir: PathBuf,
    pub log_dir: PathBuf,
    pub backup_dir: PathBuf,
    pub backup_keep: usize,
    /// IANA name; used for log-file dates and built-ins.
    pub timezone: String,
    pub host: String,
    /// How long to poll for a busy lock before recording `locked` (zero = no wait). The wait
    /// is not part of the job timeout.
    pub lock_wait: Duration,
    /// Per stream (stdout, stderr) and attempt: output above this is cut to a head and a tail
    /// with an `[... N bytes omitted ...]` marker in the log.
    pub output_cap_bytes: u64,
}

/// Result of [`Runner::run`].
#[derive(Debug, Clone, PartialEq)]
pub struct RunReport {
    /// The process exit code for this run.
    pub exit_code: i32,
    /// `None` for an unknown job (nothing is recorded).
    pub status: Option<RunStatus>,
    pub attempts: u32,
    pub run_id: Option<i64>,
    /// Built-in job output (for example the health summary).
    pub message: Option<String>,
}

pub struct Runner {
    registry: Registry,
    store: JobStore,
    settings: RunnerSettings,
    interrupt: Arc<AtomicBool>,
}

/// Held for the whole run; closing the file (also on crash) releases the flock.
struct LockGuard {
    file: File,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

enum Lock {
    Held(LockGuard),
    Busy,
    Interrupted,
}

enum Sleep {
    Done,
    Deadline,
    Interrupted,
}

enum Attempt {
    /// Final: ok, blocked or partial.
    Done {
        status: RunStatus,
        exit_code: Option<i32>,
        rows: Option<i64>,
        message: Option<String>,
    },
    /// Failure that may be retried.
    Retry {
        exit_code: Option<i32>,
        error: String,
    },
    TimedOut {
        error: String,
    },
    Interrupted,
}

struct Outcome {
    status: RunStatus,
    exit_code: Option<i32>,
    attempts: u32,
    rows: Option<i64>,
    message: Option<String>,
    interrupted: bool,
}

impl Runner {
    pub fn new(registry: Registry, store: JobStore, settings: RunnerSettings) -> Self {
        Self {
            registry,
            store,
            settings,
            interrupt: Arc::new(AtomicBool::new(false)),
        }
    }

    /// Use `flag` as the interrupt switch: when it turns true the running child's process
    /// group is killed, the row finishes `failed` ("interrupted by signal") and the report
    /// carries exit code 130.
    pub fn with_interrupt_flag(mut self, flag: Arc<AtomicBool>) -> Self {
        self.interrupt = flag;
        self
    }

    fn interrupted(&self) -> bool {
        self.interrupt.load(Ordering::SeqCst)
    }

    /// Run one job following the flow in the spec: unknown (64), paused (0), locked (5),
    /// then attempts with retry and a whole-run timeout.
    pub fn run(&self, job: &str) -> Result<RunReport, JobError> {
        let Some(spec) = self.registry.get(job) else {
            return Ok(RunReport {
                exit_code: EXIT_USAGE,
                status: None,
                attempts: 0,
                run_id: None,
                message: None,
            });
        };

        if self.settings.pause_file.exists() {
            return self.record_skipped(spec, RunStatus::Paused);
        }

        let _lock = match self.acquire_lock()? {
            Lock::Held(guard) => guard,
            Lock::Busy => return self.record_skipped(spec, RunStatus::Locked),
            Lock::Interrupted => return self.record_interrupted_before_start(spec),
        };
        // A pause switched on while we waited for the lock still wins.
        if self.settings.pause_file.exists() {
            return self.record_skipped(spec, RunStatus::Paused);
        }

        let started_at = Utc::now();
        let mut row = JobRun {
            id: 0,
            job: spec.name.clone(),
            started_at,
            finished_at: None,
            status: RunStatus::Running,
            exit_code: None,
            attempts: 1,
            rows_touched: None,
            error: None,
            host: Some(self.settings.host.clone()),
        };
        row.id = self.store.insert_run(&row)?;

        let outcome = self.execute(spec);

        row.finished_at = Some(Utc::now());
        row.status = outcome.status;
        row.exit_code = outcome.exit_code;
        row.attempts = outcome.attempts;
        row.rows_touched = outcome.rows;
        let message = outcome.message.as_deref().map(redact_secrets);
        row.error = if outcome.status == RunStatus::Ok {
            None
        } else {
            message.clone()
        };
        self.store.finish_run(&row)?;

        Ok(RunReport {
            exit_code: if outcome.interrupted {
                EXIT_INTERRUPTED
            } else {
                outcome.status.exit_code()
            },
            status: Some(outcome.status),
            attempts: outcome.attempts,
            run_id: Some(row.id),
            message,
        })
    }

    fn record_interrupted_before_start(&self, spec: &JobSpec) -> Result<RunReport, JobError> {
        let now = Utc::now();
        let row = JobRun {
            id: 0,
            job: spec.name.clone(),
            started_at: now,
            finished_at: Some(now),
            status: RunStatus::Failed,
            exit_code: None,
            attempts: 0,
            rows_touched: None,
            error: Some("interrupted by signal while waiting for the lock".to_string()),
            host: Some(self.settings.host.clone()),
        };
        let id = self.store.insert_run(&row)?;
        Ok(RunReport {
            exit_code: EXIT_INTERRUPTED,
            status: Some(RunStatus::Failed),
            attempts: 0,
            run_id: Some(id),
            message: row.error,
        })
    }

    fn record_skipped(&self, spec: &JobSpec, status: RunStatus) -> Result<RunReport, JobError> {
        let now = Utc::now();
        let row = JobRun {
            id: 0,
            job: spec.name.clone(),
            started_at: now,
            finished_at: Some(now),
            status,
            exit_code: Some(status.exit_code()),
            attempts: 0,
            rows_touched: None,
            error: None,
            host: Some(self.settings.host.clone()),
        };
        let id = self.store.insert_run(&row)?;
        Ok(RunReport {
            exit_code: status.exit_code(),
            status: Some(status),
            attempts: 0,
            run_id: Some(id),
            message: None,
        })
    }

    /// Poll for the lock for up to `lock_wait`; the wait is not part of the job timeout.
    fn acquire_lock(&self) -> Result<Lock, JobError> {
        let start = Instant::now();
        loop {
            match self.try_lock()? {
                Lock::Busy => {}
                other => return Ok(other),
            }
            if self.interrupted() {
                return Ok(Lock::Interrupted);
            }
            let waited = start.elapsed();
            if waited >= self.settings.lock_wait {
                return Ok(Lock::Busy);
            }
            std::thread::sleep(LOCK_POLL.min(self.settings.lock_wait - waited));
        }
    }

    fn try_lock(&self) -> Result<Lock, JobError> {
        std::fs::create_dir_all(&self.settings.lock_dir)?;
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.settings.lock_dir.join(LOCK_FILE_NAME))?;
        match file.try_lock() {
            Ok(()) => Ok(Lock::Held(LockGuard { file })),
            Err(std::fs::TryLockError::WouldBlock) => Ok(Lock::Busy),
            Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
        }
    }

    fn log_path(&self, job: &str) -> PathBuf {
        let now = Utc::now();
        let date = match self.settings.timezone.parse::<Tz>() {
            Ok(tz) => now.with_timezone(&tz).format("%Y-%m-%d").to_string(),
            Err(_) => now.format("%Y-%m-%d").to_string(),
        };
        self.settings.log_dir.join(format!("{job}-{date}.log"))
    }

    fn open_log(&self, job: &str) -> Result<File, JobError> {
        std::fs::create_dir_all(&self.settings.log_dir)?;
        Ok(OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.log_path(job))?)
    }

    /// All attempts, with one deadline for everything including backoff sleeps.
    fn execute(&self, spec: &JobSpec) -> Outcome {
        let deadline = Instant::now() + spec.timeout;
        let max_attempts = spec.max_attempts.max(1);
        let timeout_msg = format!("timed out after {}s", spec.timeout.as_secs());
        let mut attempt = 0u32;
        // The last failed attempt's result, kept for a timeout that follows it.
        let mut last_error = String::new();
        let timeout_outcome = |attempts, exit_code, error: &str| Outcome {
            status: RunStatus::Timeout,
            exit_code,
            attempts,
            rows: None,
            message: Some(if error.is_empty() {
                timeout_msg.clone()
            } else {
                format!("{timeout_msg}: {error}")
            }),
            interrupted: false,
        };
        loop {
            attempt += 1;
            if self.interrupted() {
                return Outcome {
                    status: RunStatus::Failed,
                    exit_code: None,
                    attempts: attempt - 1,
                    rows: None,
                    message: Some("interrupted by signal".to_string()),
                    interrupted: true,
                };
            }
            let result = match &spec.kind {
                JobKind::Command { program, args } => {
                    self.attempt_command(spec, program, args, deadline, attempt)
                }
                JobKind::Builtin(b) => self.attempt_builtin(spec, *b),
            };
            match result {
                Attempt::Done {
                    status,
                    exit_code,
                    rows,
                    message,
                } => {
                    return Outcome {
                        status,
                        exit_code,
                        attempts: attempt,
                        rows,
                        message,
                        interrupted: false,
                    }
                }
                Attempt::Interrupted => {
                    return Outcome {
                        status: RunStatus::Failed,
                        exit_code: None,
                        attempts: attempt,
                        rows: None,
                        message: Some("interrupted by signal".to_string()),
                        interrupted: true,
                    }
                }
                Attempt::TimedOut { error } => {
                    let error = if error.is_empty() { last_error } else { error };
                    return timeout_outcome(attempt, None, &error);
                }
                Attempt::Retry { exit_code, error } => {
                    if attempt >= max_attempts {
                        return Outcome {
                            status: RunStatus::Failed,
                            exit_code,
                            attempts: attempt,
                            rows: None,
                            message: Some(error),
                            interrupted: false,
                        };
                    }
                    last_error = error;
                    // A short backoff list reuses its last value.
                    let delay = spec
                        .backoff
                        .get(attempt as usize - 1)
                        .or(spec.backoff.last())
                        .copied()
                        .unwrap_or(Duration::ZERO);
                    match self.sleep_until(delay, deadline) {
                        Sleep::Done => {}
                        Sleep::Deadline => {
                            return timeout_outcome(attempt, exit_code, &last_error);
                        }
                        Sleep::Interrupted => {
                            return Outcome {
                                status: RunStatus::Failed,
                                exit_code: None,
                                attempts: attempt,
                                rows: None,
                                message: Some("interrupted by signal".to_string()),
                                interrupted: true,
                            };
                        }
                    }
                }
            }
        }
    }

    /// Sleep `delay`, cut short by the deadline or the interrupt flag.
    fn sleep_until(&self, delay: Duration, deadline: Instant) -> Sleep {
        let wake = Instant::now() + delay;
        loop {
            if self.interrupted() {
                return Sleep::Interrupted;
            }
            let now = Instant::now();
            if now >= deadline {
                return Sleep::Deadline;
            }
            if now >= wake {
                return Sleep::Done;
            }
            std::thread::sleep(POLL_INTERVAL.min(wake - now).min(deadline - now));
        }
    }

    fn attempt_builtin(&self, spec: &JobSpec, builtin: Builtin) -> Attempt {
        let now = Utc::now();
        let tz = &self.settings.timezone;
        // Built-ins run in-process and are not subject to the job timeout. `catch_unwind` is a
        // debug/test-only safety net: the release profile uses `panic = "abort"`, so there a
        // panicking built-in leaves a `running` row that `jobs status` marks stale.
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match builtin {
            Builtin::Health => run_health(&self.store, &self.registry, tz, now),
            Builtin::Backup => run_backup(
                &self.store,
                &self.settings.backup_dir,
                self.settings.backup_keep,
                tz,
                now,
            ),
        }));
        let result = match caught {
            Ok(r) => r,
            Err(_) => {
                return Attempt::Done {
                    status: RunStatus::Failed,
                    exit_code: None,
                    rows: None,
                    message: Some(format!("built-in job '{}' panicked", spec.name)),
                }
            }
        };
        match result {
            Ok(out) => {
                if let (Some(msg), Ok(mut log)) = (&out.message, self.open_log(&spec.name)) {
                    let _ = writeln!(log, "{}", redact_secrets(msg));
                }
                Attempt::Done {
                    status: out.status,
                    exit_code: Some(out.status.exit_code()),
                    rows: out.rows_touched,
                    message: out.message,
                }
            }
            Err(e) => Attempt::Retry {
                exit_code: None,
                error: e.to_string(),
            },
        }
    }

    fn attempt_command(
        &self,
        spec: &JobSpec,
        program: &str,
        args: &[String],
        deadline: Instant,
        attempt: u32,
    ) -> Attempt {
        let mut log = match self.open_log(&spec.name) {
            Ok(f) => f,
            Err(e) => {
                return Attempt::Retry {
                    exit_code: None,
                    error: format!("cannot open log: {e}"),
                }
            }
        };
        let _ = writeln!(
            log,
            "--- {} attempt {attempt} started {}",
            spec.name,
            Utc::now().to_rfc3339()
        );
        // stdout and stderr go to anonymous temp files (no pipe that a stray grandchild could
        // hold open). After the attempt both are appended to the log with secrets masked, and
        // the stderr tail is kept for the error column.
        let (mut out_file, mut err_file) = match (tempfile::tempfile(), tempfile::tempfile()) {
            (Ok(o), Ok(e)) => (o, e),
            (Err(e), _) | (_, Err(e)) => {
                return Attempt::Retry {
                    exit_code: None,
                    error: format!("cannot create output buffer: {e}"),
                }
            }
        };
        let child = (|| -> std::io::Result<Child> {
            let mut cmd = Command::new(program);
            cmd.args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::from(out_file.try_clone()?))
                .stderr(Stdio::from(err_file.try_clone()?));
            #[cfg(unix)]
            {
                use std::os::unix::process::CommandExt;
                // Own process group, so a timeout can kill the whole tree.
                cmd.process_group(0);
            }
            cmd.spawn()
        })();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                let msg = format!("cannot start '{program}': {e}");
                let _ = writeln!(log, "{msg}");
                return Attempt::Retry {
                    exit_code: None,
                    error: msg,
                };
            }
        };

        let mut interrupted = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {}
                Err(e) => {
                    kill_tree(&mut child);
                    return Attempt::Retry {
                        exit_code: None,
                        error: format!("wait failed: {e}"),
                    };
                }
            }
            if self.interrupted() {
                interrupted = true;
                break None;
            }
            let now = Instant::now();
            if now >= deadline {
                break None;
            }
            std::thread::sleep(POLL_INTERVAL.min(deadline - now));
        };

        if status.is_none() {
            // Kill first so nothing keeps writing while the buffers are read.
            kill_tree(&mut child);
        }
        let cap = self.settings.output_cap_bytes;
        append_redacted(&mut out_file, &mut log, cap);
        let tail = append_redacted(&mut err_file, &mut log, cap);
        match status {
            None if interrupted => {
                let _ = writeln!(log, "--- killed: interrupted by signal");
                Attempt::Interrupted
            }
            None => {
                let _ = writeln!(log, "--- killed: timeout");
                Attempt::TimedOut { error: tail }
            }
            Some(st) => match st.code() {
                Some(0) => Attempt::Done {
                    status: RunStatus::Ok,
                    exit_code: Some(0),
                    rows: None,
                    message: None,
                },
                Some(2) => Attempt::Done {
                    status: RunStatus::Blocked,
                    exit_code: Some(2),
                    rows: None,
                    message: non_empty(tail),
                },
                Some(3) => Attempt::Done {
                    status: RunStatus::Partial,
                    exit_code: Some(3),
                    rows: None,
                    message: non_empty(tail),
                },
                code => Attempt::Retry {
                    exit_code: code,
                    error: if tail.is_empty() {
                        match code {
                            Some(c) => format!("exit code {c}"),
                            None => "terminated by signal".to_string(),
                        }
                    } else {
                        tail
                    },
                },
            },
        }
    }
}

fn non_empty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

/// Kill the child and, on unix, its whole process group; then reap it.
fn kill_tree(child: &mut Child) {
    #[cfg(unix)]
    {
        if let Ok(pid) = i32::try_from(child.id()) {
            // SAFETY: plain syscall with integer arguments. The child was spawned with
            // `process_group(0)`, so its pid is also its group id, and the group cannot be
            // recycled while the (not yet reaped) child still exists.
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// Read the head and tail of a temp file around a gap when it is longer than `cap`.
/// Returns the masked text for the log and the masked text of the true tail.
fn read_capped(file: &mut File, cap: u64) -> Option<(Vec<u8>, Vec<u8>, u64)> {
    let len = file.seek(SeekFrom::End(0)).ok()?;
    let tail_len = (cap / 2).max(ERROR_TAIL_BYTES as u64);
    let head_len = cap / 2;
    if len <= head_len + tail_len {
        file.seek(SeekFrom::Start(0)).ok()?;
        let mut all = Vec::with_capacity(len as usize);
        file.take(len).read_to_end(&mut all).ok()?;
        return Some((all, Vec::new(), 0));
    }
    file.seek(SeekFrom::Start(0)).ok()?;
    let mut head = Vec::with_capacity(head_len as usize);
    (&mut *file).take(head_len).read_to_end(&mut head).ok()?;
    // Read one byte before the tail to learn whether the cut falls on a line start.
    let tail_start = len - tail_len;
    file.seek(SeekFrom::Start(tail_start - 1)).ok()?;
    let mut buf = Vec::with_capacity(tail_len as usize + 1);
    file.take(tail_len + 1).read_to_end(&mut buf).ok()?;
    let at_line_start = buf.first() == Some(&b'\n');
    let mut tail = buf.split_off(1);
    let mut omitted = tail_start - head_len;
    if !at_line_start {
        // Start the kept tail after the first newline, so no partial line (and no half of a
        // secret) is kept. Without any newline the raw tail stays.
        if let Some(nl) = tail.iter().position(|b| *b == b'\n') {
            tail.drain(..=nl);
            omitted += nl as u64 + 1;
        }
    }
    Some((head, tail, omitted))
}

/// Append a temp file's content to the log with secrets masked (head and tail around an
/// omitted-bytes marker when it exceeds `cap`), and return the last 2 KB of the masked output
/// (valid UTF-8, trimmed).
fn append_redacted(file: &mut File, log: &mut File, cap: u64) -> String {
    let Some((first, tail, omitted)) = read_capped(file, cap) else {
        return String::new();
    };
    let mut text = redact_secrets(&String::from_utf8_lossy(&first));
    if omitted > 0 {
        text.push_str(&format!("\n[... {omitted} bytes omitted ...]\n"));
        text.push_str(&redact_secrets(&String::from_utf8_lossy(&tail)));
    }
    let _ = log.write_all(text.as_bytes());
    let text = text.trim();
    let mut start = text.len().saturating_sub(ERROR_TAIL_BYTES);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_string()
}

/// `true` for a `running` row older than the job's timeout (a crashed run).
pub fn is_stale_running(run: &JobRun, timeout: Duration, now: DateTime<Utc>) -> bool {
    run.status == RunStatus::Running
        && chrono::Duration::from_std(timeout)
            .map(|t| now - run.started_at > t)
            .unwrap_or(false)
}

/// Pause file: `$GHOST_ALPHA_PAUSE_FILE` (passed as `env`), else `[jobs] pause_file`,
/// else `<home>/.config/ghost-alpha/pause`.
pub fn resolve_pause_file(env: Option<&str>, configured: &str, home: &Path) -> PathBuf {
    match env.filter(|s| !s.is_empty()) {
        Some(p) => PathBuf::from(p),
        None if !configured.is_empty() => PathBuf::from(configured),
        None => home.join(".config").join("ghost-alpha").join("pause"),
    }
}

/// Lock directory: the configured one; else `$XDG_RUNTIME_DIR/ghost-alpha`; else
/// `<home>/.local/state/ghost-alpha`.
pub fn resolve_lock_dir(configured: &str, xdg_runtime_dir: Option<&str>, home: &Path) -> PathBuf {
    if !configured.is_empty() {
        return PathBuf::from(configured);
    }
    match xdg_runtime_dir.filter(|s| !s.is_empty()) {
        Some(x) => Path::new(x).join("ghost-alpha"),
        None => home.join(".local").join("state").join("ghost-alpha"),
    }
}
