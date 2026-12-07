//! S1 jobs runner: systemd unit and launchd plist rendering (pure functions, golden lines only).
//!
//! Contract pinned (module `ghost_alpha::jobs`):
//!
//! ```text
//! pub struct UnitContext { pub exe: PathBuf, pub config: PathBuf, pub data_dir: PathBuf,
//!                          pub timezone: String, pub lock_wait_secs: u64, pub home: PathBuf }   // paths absolute
//! pub fn render_service(spec: &JobSpec, ctx: &UnitContext) -> String   // ghost-alpha-<job>.service
//! pub fn render_timer(spec: &JobSpec, ctx: &UnitContext) -> String     // ghost-alpha-<job>.timer
//! pub fn render_plist(spec: &JobSpec, ctx: &UnitContext) -> String     // com.ghost-alpha.<job>.plist
//! pub fn service_file_name(job: &str) -> String   // "ghost-alpha-<job>.service"
//! pub fn timer_file_name(job: &str) -> String     // "ghost-alpha-<job>.timer"
//! pub fn plist_label(job: &str) -> String         // "com.ghost-alpha.<job>"
//! pub fn plist_file_name(job: &str) -> String     // "com.ghost-alpha.<job>.plist"
//! ```
//!
//! Ambiguities resolved: `TimeoutStartSec=` is a plain integer number of seconds (timeout + 60);
//! the plist is well-formed XML (parsed here with roxmltree) and carries an XML comment naming
//! the timezone assumption; log paths are `<home>/Library/Logs/ghost-alpha/<job>.{out,err}.log`
//! (only the directory prefix is asserted).

use ghost_alpha::jobs::{
    plist_file_name, plist_label, render_plist, render_service, render_timer, service_file_name,
    timer_file_name, JobKind, JobSpec, Schedule, UnitContext,
};
use std::path::PathBuf;
use std::time::Duration;

fn ctx() -> UnitContext {
    UnitContext {
        exe: PathBuf::from("/opt/ga/bin/ghost-alpha"),
        config: PathBuf::from("/etc/ga/config.toml"),
        data_dir: PathBuf::from("/var/lib/ga"),
        timezone: "America/Los_Angeles".to_string(),
        lock_wait_secs: 0,
        home: PathBuf::from("/home/tester"),
    }
}

fn spec(name: &str, schedules: Vec<Schedule>, timeout_secs: u64) -> JobSpec {
    JobSpec {
        name: name.to_string(),
        description: "A demo job".to_string(),
        schedules,
        timeout: Duration::from_secs(timeout_secs),
        max_attempts: 3,
        backoff: vec![Duration::from_secs(30), Duration::from_secs(120)],
        kind: JobKind::Command {
            program: "sh".into(),
            args: vec![],
        },
    }
}

fn has_line(text: &str, line: &str) -> bool {
    text.lines().any(|l| l.trim() == line)
}

#[track_caller]
fn assert_line(text: &str, line: &str) {
    assert!(has_line(text, line), "missing line {line:?} in:\n{text}");
}

// ------------------------------------------------------------------ names

#[test]
fn test_unit_names_when_given_job_should_follow_spec_naming() {
    assert_eq!(service_file_name("backup"), "ghost-alpha-backup.service");
    assert_eq!(timer_file_name("backup"), "ghost-alpha-backup.timer");
    assert_eq!(plist_label("momentum-eod"), "com.ghost-alpha.momentum-eod");
    assert_eq!(
        plist_file_name("momentum-eod"),
        "com.ghost-alpha.momentum-eod.plist"
    );
}

// ------------------------------------------------------------------ service

#[test]
fn test_service_when_rendered_should_be_oneshot_with_absolute_exec_start() {
    let s = render_service(&spec("demo", vec![Schedule::weekdays(13, 30)], 300), &ctx());
    assert_line(&s, "Type=oneshot");
    assert_line(
        &s,
        "ExecStart=/opt/ga/bin/ghost-alpha -c /etc/ga/config.toml jobs run demo",
    );
    assert_line(&s, "WorkingDirectory=/var/lib/ga");
    assert!(s.contains("[Unit]") && s.contains("[Service]"), "{s}");
}

#[test]
fn test_service_when_rendered_should_load_env_file_optionally_and_embed_no_secrets() {
    let s = render_service(&spec("demo", vec![], 300), &ctx());
    assert_line(&s, "EnvironmentFile=-%h/.config/ghost-alpha/env");
    for forbidden in ["API_KEY", "TOKEN", "SECRET", "PASSWORD"] {
        assert!(!s.to_uppercase().contains(forbidden), "{forbidden} in {s}");
    }
}

#[test]
fn test_service_when_rendered_should_apply_resource_limits() {
    let s = render_service(&spec("demo", vec![], 300), &ctx());
    assert_line(&s, "Nice=10");
    assert_line(&s, "CPUQuota=50%");
    assert_line(&s, "IOSchedulingClass=idle");
    assert_line(&s, "MemoryMax=2G");
}

#[test]
fn test_service_when_rendered_should_set_timeout_start_sec_to_job_timeout_plus_60() {
    let s = render_service(&spec("demo", vec![], 300), &ctx());
    assert_line(&s, "TimeoutStartSec=360");
    let s2 = render_service(&spec("demo", vec![], 1800), &ctx());
    assert_line(&s2, "TimeoutStartSec=1860");
}

#[test]
fn test_service_when_lock_wait_set_should_add_it_to_timeout_start_sec() {
    // R1: TimeoutStartSec = timeout + lock_wait + 60
    let mut c = ctx();
    c.lock_wait_secs = 1200;
    let s = render_service(&spec("demo", vec![], 300), &c);
    assert_line(&s, "TimeoutStartSec=1560");
}

// ------------------------------------------------------------------ timer

#[test]
fn test_timer_when_weekday_schedule_should_render_on_calendar_with_timezone() {
    let t = render_timer(&spec("demo", vec![Schedule::weekdays(13, 30)], 300), &ctx());
    assert_line(&t, "OnCalendar=Mon..Fri 13:30 America/Los_Angeles");
    assert_line(&t, "Persistent=true");
    assert_line(&t, "Unit=ghost-alpha-demo.service");
    assert_line(&t, "WantedBy=timers.target");
    assert!(t.contains("[Timer]") && t.contains("[Install]"), "{t}");
}

#[test]
fn test_timer_when_two_schedules_should_render_one_on_calendar_line_each() {
    let t = render_timer(
        &spec(
            "demo",
            vec![Schedule::weekdays(13, 30), Schedule::daily(23, 0)],
            300,
        ),
        &ctx(),
    );
    let lines: Vec<&str> = t
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("OnCalendar="))
        .collect();
    assert_eq!(
        lines,
        [
            "OnCalendar=Mon..Fri 13:30 America/Los_Angeles",
            "OnCalendar=*-*-* 23:00 America/Los_Angeles"
        ]
    );
}

#[test]
fn test_timer_when_context_timezone_differs_should_use_it() {
    let mut c = ctx();
    c.timezone = "Europe/Berlin".into();
    let t = render_timer(&spec("demo", vec![Schedule::daily(14, 0)], 300), &c);
    assert_line(&t, "OnCalendar=*-*-* 14:00 Europe/Berlin");
}

// ------------------------------------------------------------------ plist

fn plist(job: &JobSpec) -> String {
    render_plist(job, &ctx())
}

#[test]
fn test_plist_when_rendered_should_be_well_formed_xml_plist() {
    let p = plist(&spec("demo", vec![Schedule::weekdays(13, 30)], 300));
    let doc = roxmltree::Document::parse_with_options(
        &p,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .unwrap_or_else(|e| panic!("plist is not well-formed XML ({e}):\n{p}"));
    assert_eq!(doc.root_element().tag_name().name(), "plist");
}

#[test]
fn test_plist_when_rendered_should_carry_label_program_arguments_and_working_directory() {
    let p = plist(&spec("demo", vec![Schedule::weekdays(13, 30)], 300));
    assert!(p.contains("<key>Label</key>"));
    assert!(p.contains("<string>com.ghost-alpha.demo</string>"), "{p}");
    assert!(p.contains("<key>ProgramArguments</key>"));
    // arguments appear in order
    let positions: Vec<usize> = [
        "<string>/opt/ga/bin/ghost-alpha</string>",
        "<string>-c</string>",
        "<string>/etc/ga/config.toml</string>",
        "<string>jobs</string>",
        "<string>run</string>",
        "<string>demo</string>",
    ]
    .iter()
    .map(|s| p.find(s).unwrap_or_else(|| panic!("missing {s} in:\n{p}")))
    .collect();
    assert!(positions.windows(2).all(|w| w[0] < w[1]), "{positions:?}");
    assert!(p.contains("<key>WorkingDirectory</key>"));
    assert!(p.contains("<string>/var/lib/ga</string>"));
}

#[test]
fn test_plist_when_weekday_schedule_should_have_one_interval_dict_per_weekday_1_to_5() {
    let p = plist(&spec("demo", vec![Schedule::weekdays(13, 30)], 300));
    assert!(p.contains("<key>StartCalendarInterval</key>"));
    assert_eq!(p.matches("<key>Weekday</key>").count(), 5, "{p}");
    for d in 1..=5 {
        assert!(
            p.contains(&format!("<integer>{d}</integer>")),
            "weekday {d}"
        );
    }
    assert!(!p.contains("<integer>0</integer>"), "no Sunday/0 entry");
    assert!(!p.contains("<integer>6</integer>"), "no Saturday entry");
    assert!(!p.contains("<integer>7</integer>"), "no Sunday/7 entry");
    assert_eq!(p.matches("<key>Hour</key>").count(), 5);
    assert_eq!(p.matches("<key>Minute</key>").count(), 5);
    assert!(p.contains("<integer>13</integer>"));
    assert!(p.contains("<integer>30</integer>"));
}

#[test]
fn test_plist_when_daily_schedule_should_have_single_interval_without_weekday() {
    let p = plist(&spec("demo", vec![Schedule::daily(23, 0)], 300));
    assert_eq!(p.matches("<key>Weekday</key>").count(), 0, "{p}");
    assert_eq!(p.matches("<key>Hour</key>").count(), 1);
    assert_eq!(p.matches("<key>Minute</key>").count(), 1);
    assert!(p.contains("<integer>23</integer>"));
}

#[test]
fn test_plist_when_rendered_should_set_low_priority_and_log_paths_under_home() {
    let p = plist(&spec("demo", vec![Schedule::daily(23, 0)], 300));
    assert!(p.contains("<key>Nice</key>"));
    assert!(p.contains("<integer>10</integer>"));
    assert!(p.contains("<key>LowPriorityIO</key>"));
    assert!(p.contains("<true/>"));
    assert!(p.contains("<key>StandardOutPath</key>"));
    assert!(p.contains("<key>StandardErrorPath</key>"));
    assert!(
        p.contains("<string>/home/tester/Library/Logs/ghost-alpha/"),
        "{p}"
    );
}

#[test]
fn test_plist_when_rendered_should_note_the_timezone_assumption_in_a_comment() {
    let p = plist(&spec("demo", vec![Schedule::weekdays(13, 30)], 300));
    let start = p.find("<!--").expect("header comment");
    let end = p.find("-->").expect("comment end");
    let comment = &p[start..end];
    assert!(comment.contains("America/Los_Angeles"), "{comment}");
    assert!(comment.to_lowercase().contains("local"), "{comment}");
}

#[test]
fn test_plist_when_rendered_should_embed_no_secrets() {
    let p = plist(&spec("demo", vec![Schedule::daily(23, 0)], 300));
    for forbidden in ["API_KEY", "TOKEN", "SECRET", "PASSWORD"] {
        assert!(!p.to_uppercase().contains(forbidden), "{forbidden} in {p}");
    }
}
