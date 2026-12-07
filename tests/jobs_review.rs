//! S1 jobs runner, review round 1 (spec section 5): lock wait (R1), interrupt (R2), timeout keeps
//! the last error (m1) and backoff reuse (nit).
//!
//! API added to the contract in tests/jobs_runner.rs:
//!
//! ```text
//! RunnerSettings.lock_wait: Duration        // how long to poll for a busy lock before `locked`
//! pub const EXIT_INTERRUPTED: i32 = 130;
//! Runner::with_interrupt_flag(self, flag: Arc<AtomicBool>) -> Runner
//! ```
//!
//! Interrupt semantics: when the flag turns true during an attempt, the child's whole process
//! group is killed, the row is finished `failed` with an error containing "interrupted", the
//! report has exit_code 130 and status `Failed`, and the lock is released.
//! The lock wait is not part of the job timeout.

#![cfg(unix)]

#[path = "jobs_support/mod.rs"]
mod support;

use ghost_alpha::jobs::{
    JobSpec, Registry, RunStatus, Runner, EXIT_INTERRUPTED, EXIT_LOCKED, EXIT_OK, EXIT_TIMEOUT,
};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use support::*;

fn runner_waiting(sb: &Sandbox, specs: Vec<JobSpec>, wait: Duration) -> Runner {
    let mut s = sb.settings();
    s.lock_wait = wait;
    Runner::new(Registry::new(specs), sb.store(), s)
}

/// Take the lock now, release it after `hold`. Returns once the lock is held.
fn hold_lock_for(path: &Path, hold: Duration) -> std::thread::JoinHandle<()> {
    let f = std::fs::File::create(path).unwrap();
    f.try_lock().unwrap();
    std::thread::spawn(move || {
        std::thread::sleep(hold);
        drop(f);
    })
}

#[test]
fn test_exit_interrupted_constant_should_be_130() {
    assert_eq!(EXIT_INTERRUPTED, 130);
}

// ------------------------------------------------------------------ R1: lock wait

#[test]
fn test_run_when_lock_released_during_wait_should_run_the_job_and_exit_0() {
    let sb = Sandbox::new();
    let marker = sb.marker("ran");
    let runner = runner_waiting(
        &sb,
        vec![sh_job("demo", &format!("touch '{}'", marker.display()))],
        Duration::from_secs(4),
    );
    let h = hold_lock_for(&sb.lock_file(), Duration::from_millis(500));

    let t0 = Instant::now();
    let rep = runner.run("demo").unwrap();
    h.join().unwrap();

    assert_eq!(rep.exit_code, EXIT_OK);
    assert_eq!(rep.status, Some(RunStatus::Ok));
    assert!(marker.exists());
    assert!(
        t0.elapsed() >= Duration::from_millis(400),
        "must have waited for the holder"
    );
    let rows = sb.store().runs(Some("demo")).unwrap();
    assert_eq!(rows.len(), 1, "no `locked` row while the wait succeeds");
    assert_eq!(rows[0].status, RunStatus::Ok);
}

#[test]
fn test_run_when_lock_never_released_should_record_locked_exit_5_after_roughly_the_wait() {
    let sb = Sandbox::new();
    let marker = sb.marker("ran");
    let runner = runner_waiting(
        &sb,
        vec![sh_job("demo", &format!("touch '{}'", marker.display()))],
        Duration::from_secs(1),
    );
    let h = hold_lock_for(&sb.lock_file(), Duration::from_secs(6));

    let t0 = Instant::now();
    let rep = runner.run("demo").unwrap();
    let elapsed = t0.elapsed();

    assert_eq!(rep.exit_code, EXIT_LOCKED);
    assert_eq!(rep.status, Some(RunStatus::Locked));
    assert!(!marker.exists());
    assert!(
        elapsed >= Duration::from_millis(900),
        "waited only {elapsed:?}"
    );
    assert!(elapsed < Duration::from_secs(4), "waited {elapsed:?}");
    assert_eq!(
        sb.store().runs(Some("demo")).unwrap()[0].status,
        RunStatus::Locked
    );
    drop(h); // detached holder thread ends on its own
}

#[test]
fn test_run_when_waiting_for_lock_should_not_count_wait_toward_job_timeout() {
    // timeout 1 s, the lock is busy for 1.3 s, the child needs 0.4 s: only OK if the wait is free.
    let sb = Sandbox::new();
    let runner = runner_waiting(
        &sb,
        vec![with_timeout(sh_job("demo", "sleep 0.4"), 1)],
        Duration::from_secs(5),
    );
    let h = hold_lock_for(&sb.lock_file(), Duration::from_millis(1300));

    let rep = runner.run("demo").unwrap();
    h.join().unwrap();

    assert_eq!(rep.status, Some(RunStatus::Ok), "{rep:?}");
    assert_eq!(rep.exit_code, EXIT_OK);
}

#[test]
fn test_run_when_paused_should_not_wait_for_the_lock() {
    let sb = Sandbox::new();
    std::fs::write(sb.pause_file(), "").unwrap();
    let runner = runner_waiting(&sb, vec![sh_job("demo", "exit 0")], Duration::from_secs(5));
    let h = hold_lock_for(&sb.lock_file(), Duration::from_secs(3));
    let t0 = Instant::now();
    let rep = runner.run("demo").unwrap();
    assert_eq!(rep.status, Some(RunStatus::Paused));
    assert!(t0.elapsed() < Duration::from_secs(1));
    drop(h);
}

// ------------------------------------------------------------------ R2: interrupt

#[test]
fn test_run_when_interrupt_flag_set_should_kill_process_group_and_record_failed_130() {
    let sb = Sandbox::new();
    let grandchild = sb.marker("grandchild-ran");
    let script = format!("(sleep 2; touch '{}') & wait", grandchild.display());
    let flag = Arc::new(AtomicBool::new(false));
    let runner = Runner::new(
        Registry::new(vec![with_timeout(sh_job("demo", &script), 10)]),
        sb.store(),
        sb.settings(),
    )
    .with_interrupt_flag(flag.clone());
    let setter = {
        let flag = flag.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            flag.store(true, Ordering::SeqCst);
        })
    };

    let t0 = Instant::now();
    let rep = runner.run("demo").unwrap();
    setter.join().unwrap();

    assert!(
        t0.elapsed() < Duration::from_millis(1800),
        "run must stop promptly, took {:?}",
        t0.elapsed()
    );
    assert_eq!(rep.exit_code, EXIT_INTERRUPTED);
    assert_eq!(rep.status, Some(RunStatus::Failed));
    let row = sb.store().last_run("demo").unwrap().unwrap();
    assert_eq!(row.status, RunStatus::Failed, "row must not stay `running`");
    assert!(row.finished_at.is_some());
    assert!(
        row.error.as_deref().unwrap_or("").contains("interrupted"),
        "{:?}",
        row.error
    );
    assert_lock_released(&sb.lock_file());

    // the grandchild would touch the marker at ~2 s if the process group had survived
    std::thread::sleep(Duration::from_millis(2300));
    assert!(
        !grandchild.exists(),
        "grandchild survived: process group was not killed"
    );
}

#[test]
fn test_run_when_interrupt_flag_never_set_should_behave_normally() {
    let sb = Sandbox::new();
    let flag = Arc::new(AtomicBool::new(false));
    let runner = Runner::new(
        Registry::new(vec![sh_job("demo", "exit 0")]),
        sb.store(),
        sb.settings(),
    )
    .with_interrupt_flag(flag);
    let rep = runner.run("demo").unwrap();
    assert_eq!(rep.status, Some(RunStatus::Ok));
    assert_eq!(rep.exit_code, EXIT_OK);
}

// ------------------------------------------------------------------ m1: timeout keeps real error

#[test]
fn test_run_when_backoff_crosses_deadline_should_record_timeout_with_first_attempt_error() {
    let sb = Sandbox::new();
    let mut job = with_timeout(
        with_attempts(sh_job("demo", "echo first-attempt-stderr >&2; exit 1"), 3),
        1,
    );
    job.backoff = vec![Duration::from_secs(3), Duration::from_secs(3)];
    let runner = sb.runner(vec![job]);

    let t0 = Instant::now();
    let rep = runner.run("demo").unwrap();

    assert_eq!(rep.status, Some(RunStatus::Timeout));
    assert_eq!(rep.exit_code, EXIT_TIMEOUT);
    assert!(
        t0.elapsed() < Duration::from_millis(2500),
        "backoff sleep must be cut at the deadline, took {:?}",
        t0.elapsed()
    );
    let row = sb.store().last_run("demo").unwrap().unwrap();
    assert_eq!(row.status, RunStatus::Timeout);
    assert_eq!(row.exit_code, Some(1), "last attempt's exit code is kept");
    assert!(
        row.error
            .as_deref()
            .unwrap_or("")
            .contains("first-attempt-stderr"),
        "{:?}",
        row.error
    );
}

// ------------------------------------------------------------------ nit: short backoff list

#[test]
fn test_run_when_backoff_list_shorter_than_retries_should_reuse_last_value() {
    // 3 attempts, one backoff of 0.4 s: both sleeps must be 0.4 s, so >= 0.75 s in total.
    let sb = Sandbox::new();
    let mut job = sh_job("demo", "exit 1");
    job.max_attempts = 3;
    job.backoff = vec![Duration::from_millis(400)];
    let runner = sb.runner(vec![job]);

    let t0 = Instant::now();
    let rep = runner.run("demo").unwrap();

    assert_eq!(rep.attempts, 3);
    assert_eq!(rep.status, Some(RunStatus::Failed));
    assert!(
        t0.elapsed() >= Duration::from_millis(750),
        "second backoff must reuse the last value, took {:?}",
        t0.elapsed()
    );
}

// ------------------------------------------------------------------ round 3 (spec section 6)
//
// API added: RunnerSettings.output_cap_bytes: u64 (head + tail kept around a
// "[... N bytes omitted ...]" marker; the text "bytes omitted" is what tests look for).

// N2: pause recheck after the lock wait

#[test]
fn test_run_when_pause_file_created_during_lock_wait_should_record_paused_and_not_run() {
    let sb = Sandbox::new();
    let ran = sb.marker("ran");
    let runner = runner_waiting(
        &sb,
        vec![sh_job("demo", &format!("touch '{}'", ran.display()))],
        Duration::from_secs(4),
    );
    let h = hold_lock_for(&sb.lock_file(), Duration::from_millis(1000));
    let pause = sb.pause_file();
    let creator = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(400));
        std::fs::write(pause, "").unwrap();
    });

    let rep = runner.run("demo").unwrap();
    creator.join().unwrap();
    h.join().unwrap();

    assert_eq!(rep.status, Some(RunStatus::Paused), "{rep:?}");
    assert_eq!(rep.exit_code, EXIT_OK);
    assert!(
        !ran.exists(),
        "job body must not run after a pause appeared"
    );
    let rows = sb.store().runs(Some("demo")).unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].status, RunStatus::Paused);
    assert_lock_released(&sb.lock_file());
}

// m10: interrupt checked before each attempt and before each backoff sleep

#[test]
fn test_run_when_interrupt_flag_set_before_run_should_start_no_attempt_and_exit_130() {
    let sb = Sandbox::new();
    let ran = sb.marker("ran");
    let flag = Arc::new(AtomicBool::new(true));
    let runner = Runner::new(
        Registry::new(vec![sh_job("demo", &format!("touch '{}'", ran.display()))]),
        sb.store(),
        sb.settings(),
    )
    .with_interrupt_flag(flag);

    let rep = runner.run("demo").unwrap();

    assert_eq!(rep.exit_code, EXIT_INTERRUPTED);
    assert_eq!(rep.status, Some(RunStatus::Failed));
    assert!(!ran.exists(), "no child may start once interrupted");
    let row = sb.store().last_run("demo").unwrap().unwrap();
    assert_eq!(row.status, RunStatus::Failed);
    assert!(row.finished_at.is_some());
    assert!(
        row.error.as_deref().unwrap_or("").contains("interrupted"),
        "{:?}",
        row.error
    );
    assert_lock_released(&sb.lock_file());
}

#[test]
fn test_run_when_interrupt_flag_set_during_backoff_should_stop_promptly() {
    let sb = Sandbox::new();
    let counter = sb.marker("count");
    let script = format!("echo x >> '{}'; exit 1", counter.display());
    let mut job = with_timeout(with_attempts(sh_job("demo", &script), 3), 30);
    job.backoff = vec![Duration::from_secs(10), Duration::from_secs(10)];
    let flag = Arc::new(AtomicBool::new(false));
    let runner = Runner::new(Registry::new(vec![job]), sb.store(), sb.settings())
        .with_interrupt_flag(flag.clone());
    let setter = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(500));
        flag.store(true, Ordering::SeqCst);
    });

    let t0 = Instant::now();
    let rep = runner.run("demo").unwrap();
    setter.join().unwrap();

    assert!(
        t0.elapsed() < Duration::from_secs(3),
        "backoff sleep must be interruptible, took {:?}",
        t0.elapsed()
    );
    assert_eq!(rep.exit_code, EXIT_INTERRUPTED);
    assert_eq!(rep.status, Some(RunStatus::Failed));
    assert_eq!(
        std::fs::read_to_string(&counter).unwrap().lines().count(),
        1,
        "no second attempt after the interrupt"
    );
    let row = sb.store().last_run("demo").unwrap().unwrap();
    assert_eq!(row.status, RunStatus::Failed);
    assert!(row.error.as_deref().unwrap_or("").contains("interrupted"));
}

// m8: output cap keeps head and tail

fn only_log(sb: &Sandbox) -> String {
    let logs: Vec<_> = std::fs::read_dir(sb.log_dir())
        .expect("log dir")
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(logs.len(), 1, "{logs:?}");
    std::fs::read_to_string(&logs[0]).unwrap()
}

#[test]
fn test_run_when_output_exceeds_cap_should_keep_head_and_tail_with_omitted_marker() {
    let sb = Sandbox::new();
    let script = "echo HEAD-OUT; head -c 200000 /dev/zero | tr '\\0' x; echo; echo END-OUT; \
                  echo HEAD-ERR >&2; head -c 200000 /dev/zero | tr '\\0' y >&2; echo >&2; \
                  echo END-ERR >&2; exit 1";
    let mut s = sb.settings();
    s.output_cap_bytes = 4096;
    let runner = Runner::new(Registry::new(vec![sh_job("demo", script)]), sb.store(), s);

    runner.run("demo").unwrap();

    let log = only_log(&sb);
    assert!(log.contains("bytes omitted"), "marker missing");
    assert!(log.contains("HEAD-OUT"), "head of the output kept");
    assert!(log.contains("END-OUT"), "tail of stdout kept");
    assert!(log.contains("END-ERR"), "tail of stderr kept");
    assert!(
        log.len() < 4 * 4096,
        "log must stay near the cap, was {} bytes",
        log.len()
    );
    let err = sb
        .store()
        .last_run("demo")
        .unwrap()
        .unwrap()
        .error
        .expect("error set");
    assert!(
        err.trim_end().ends_with("END-ERR"),
        "error is the true tail: {err:?}"
    );
    assert!(err.len() <= 2048);
}

#[test]
fn test_run_when_output_under_cap_should_have_no_omitted_marker() {
    let sb = Sandbox::new();
    let mut s = sb.settings();
    s.output_cap_bytes = 4096;
    let runner = Runner::new(
        Registry::new(vec![sh_job("demo", "echo small-out; echo small-err >&2")]),
        sb.store(),
        s,
    );
    runner.run("demo").unwrap();
    let log = only_log(&sb);
    assert!(!log.contains("bytes omitted"), "{log}");
    assert!(log.contains("small-out") && log.contains("small-err"));
}

// ------------------------------------------------------------------ round 4: tail cut at a line

/// Build a script printing: filler line, a line holding a secret, then a trailer line, sized so
/// the raw tail cut (the last 2048 bytes of the stream) lands `k` bytes into the secret line.
/// Returns (script, total_bytes). `redirect` is "" for stdout or ">&2" for stderr.
fn straddle_script(k: usize, redirect: &str) -> (String, usize) {
    const TAIL: usize = 2048; // tail window with output_cap_bytes = 4096
    let secret = "GET http://h/p?a=1&token=SECRETVALUE42&z=1\n";
    let filler = 6000usize; // includes its newline
    let trailer = TAIL + k - secret.len(); // includes its newline
    let script = format!(
        "{{ head -c {} /dev/zero | tr '\\0' a; echo; printf '%s\\n' '{}'; \
         head -c {} /dev/zero | tr '\\0' b; echo; }} {redirect}; exit 1",
        filler - 1,
        secret.trim_end(),
        trailer - 1
    );
    (script, filler + secret.len() + trailer)
}

fn marker_omitted(log: &str) -> (usize, usize) {
    let start = log.find("[... ").expect("omitted marker");
    let rest = &log[start + 5..];
    let n: usize = rest
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .expect("marker carries the omitted byte count");
    let end = log[start..].find("...]").unwrap() + start + 4;
    (n, end)
}

#[test]
fn test_run_when_cap_cuts_tail_inside_a_secret_line_should_drop_partial_line_and_leak_nothing() {
    // k = offsets inside "token" (20..24), at the start of the value (25), and inside the value.
    for k in [20usize, 21, 22, 24, 25, 28, 31, 33] {
        for redirect in ["", ">&2"] {
            let sb = Sandbox::new();
            let (script, total) = straddle_script(k, redirect);
            let mut s = sb.settings();
            s.output_cap_bytes = 4096;
            let runner = Runner::new(Registry::new(vec![sh_job("demo", &script)]), sb.store(), s);

            runner.run("demo").unwrap();

            let log = only_log(&sb);
            let ctx = format!("k={k} redirect={redirect:?}");
            assert!(log.contains("bytes omitted"), "{ctx}: marker missing");
            assert!(!log.contains("SECRETVALUE42"), "{ctx}: secret leaked");
            assert!(!log.contains("VALUE42"), "{ctx}: secret fragment leaked");
            let (omitted, marker_end) = marker_omitted(&log);
            let after = log[marker_end..].trim_start_matches('\n');
            assert!(
                after.starts_with('b'),
                "{ctx}: kept tail must start right after a newline, got {:?}",
                &after[..after.len().min(30)]
            );
            assert!(
                omitted >= total - 4096 && omitted <= total,
                "{ctx}: omitted {omitted} must count the dropped partial line (total {total})"
            );
            let err = sb
                .store()
                .last_run("demo")
                .unwrap()
                .unwrap()
                .error
                .unwrap_or_default();
            assert!(!err.contains("SECRETVALUE42"), "{ctx}: error leaked");
            assert!(!err.contains("VALUE42"), "{ctx}: error fragment leaked");
        }
    }
}

#[test]
fn test_run_when_cap_cuts_tail_on_a_line_start_should_keep_that_whole_line() {
    // k = 0: the raw cut falls exactly at the start of the secret line, which is already a
    // line start; nothing may be dropped beyond the cut.
    let sb = Sandbox::new();
    let (script, _) = straddle_script(0, "");
    let mut s = sb.settings();
    s.output_cap_bytes = 4096;
    let runner = Runner::new(Registry::new(vec![sh_job("demo", &script)]), sb.store(), s);
    runner.run("demo").unwrap();
    let log = only_log(&sb);
    let (_, marker_end) = marker_omitted(&log);
    let after = log[marker_end..].trim_start_matches('\n');
    assert!(
        after.starts_with("GET http://h/p?a=1&"),
        "{:?}",
        &after[..30]
    );
    assert!(!log.contains("SECRETVALUE42"), "the secret value is masked");
}
