//! S1 jobs runner: `Schedule` rendering and DST-correct "was a run expected in (t0, t1]?".
//!
//! Contract pinned (module `ghost_alpha::jobs`):
//!
//! ```text
//! pub enum Days { Weekdays /* Mon..Fri */, Daily }
//! pub struct Schedule { pub days: Days, pub hour: u32, pub minute: u32 }   // Debug, Clone, PartialEq
//! Schedule::weekdays(hour, minute) -> Schedule      Schedule::daily(hour, minute) -> Schedule
//! Schedule::on_calendar(&self, tz: &str) -> String
//! Schedule::launchd_intervals(&self) -> Vec<CalendarInterval>
//! pub struct CalendarInterval { pub weekday: Option<u32>, pub hour: u32, pub minute: u32 }
//!     // launchd numbering: 1 = Monday .. 5 = Friday; None = every day
//! Schedule::last_fire_in(&self, tz: &str, t0: DateTime<Utc>, t1: DateTime<Utc>)
//!     -> Option<DateTime<Utc>>      // latest scheduled instant in the half-open window (t0, t1]
//! Schedule::expected_in_window(&self, tz: &str, t0, t1) -> bool   // == last_fire_in(..).is_some()
//! ```
//!
//! Ambiguity resolved: systemd text is `Mon..Fri HH:MM <tz>` for weekdays and
//! `*-*-* HH:MM <tz>` for daily. `tz` is an IANA name; the implementation uses chrono-tz.
//! Schedule times that do not exist on a DST day are not exercised here.

use chrono::{DateTime, Utc};
use ghost_alpha::jobs::{CalendarInterval, Days, Schedule};

const LA: &str = "America/Los_Angeles";

fn ts(s: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
}

// ------------------------------------------------------------------ rendering

#[test]
fn test_on_calendar_when_weekdays_should_render_mon_fri_with_timezone() {
    assert_eq!(
        Schedule::weekdays(13, 30).on_calendar(LA),
        "Mon..Fri 13:30 America/Los_Angeles"
    );
}

#[test]
fn test_on_calendar_when_daily_should_render_every_day_with_zero_padded_time() {
    assert_eq!(
        Schedule::daily(14, 0).on_calendar(LA),
        "*-*-* 14:00 America/Los_Angeles"
    );
    assert_eq!(
        Schedule::daily(7, 5).on_calendar("Europe/Berlin"),
        "*-*-* 07:05 Europe/Berlin"
    );
}

#[test]
fn test_schedule_constructors_when_called_should_set_days_and_time() {
    let s = Schedule::weekdays(13, 30);
    assert_eq!(s.days, Days::Weekdays);
    assert_eq!((s.hour, s.minute), (13, 30));
    assert_eq!(Schedule::daily(23, 0).days, Days::Daily);
}

#[test]
fn test_launchd_intervals_when_weekdays_should_give_one_entry_per_weekday_1_to_5() {
    let iv = Schedule::weekdays(13, 30).launchd_intervals();
    let expected: Vec<CalendarInterval> = (1..=5)
        .map(|d| CalendarInterval {
            weekday: Some(d),
            hour: 13,
            minute: 30,
        })
        .collect();
    assert_eq!(iv, expected);
}

#[test]
fn test_launchd_intervals_when_daily_should_give_single_entry_without_weekday() {
    let iv = Schedule::daily(23, 0).launchd_intervals();
    assert_eq!(
        iv,
        vec![CalendarInterval {
            weekday: None,
            hour: 23,
            minute: 0
        }]
    );
}

// ------------------------------------------------------------------ window: weekend

#[test]
fn test_expected_in_window_when_window_spans_only_weekend_should_be_false() {
    // Fri 2026-12-04 13:30 PST = 21:30Z has passed; next fire is Mon 2026-12-07 21:30Z.
    let s = Schedule::weekdays(13, 30);
    assert!(!s.expected_in_window(LA, ts("2026-12-05T00:00:00Z"), ts("2026-12-07T12:00:00Z")));
}

#[test]
fn test_expected_in_window_when_window_reaches_monday_fire_should_be_true_with_exact_instant() {
    let s = Schedule::weekdays(13, 30);
    let (t0, t1) = (ts("2026-12-05T00:00:00Z"), ts("2026-12-07T22:00:00Z"));
    assert!(s.expected_in_window(LA, t0, t1));
    assert_eq!(s.last_fire_in(LA, t0, t1), Some(ts("2026-12-07T21:30:00Z")));
}

#[test]
fn test_last_fire_in_when_several_fires_in_window_should_return_the_latest() {
    let s = Schedule::weekdays(13, 30);
    let got = s.last_fire_in(LA, ts("2026-12-07T00:00:00Z"), ts("2026-12-09T00:00:00Z"));
    assert_eq!(got, Some(ts("2026-12-08T21:30:00Z")));
}

#[test]
fn test_expected_in_window_when_fire_is_exactly_t0_should_be_excluded() {
    let s = Schedule::weekdays(13, 30);
    assert!(!s.expected_in_window(LA, ts("2026-12-07T21:30:00Z"), ts("2026-12-07T22:30:00Z")));
}

#[test]
fn test_expected_in_window_when_fire_is_exactly_t1_should_be_included() {
    let s = Schedule::weekdays(13, 30);
    assert!(s.expected_in_window(LA, ts("2026-12-07T21:00:00Z"), ts("2026-12-07T21:30:00Z")));
}

#[test]
fn test_expected_in_window_when_daily_should_fire_on_saturday_and_sunday_too() {
    let s = Schedule::daily(14, 0);
    // Sat 2026-12-05 14:00 PST = 22:00Z
    assert!(s.expected_in_window(LA, ts("2026-12-05T21:00:00Z"), ts("2026-12-05T22:00:00Z")));
    // Sun 2026-12-06 14:00 PST = 22:00Z
    assert!(s.expected_in_window(LA, ts("2026-12-06T21:00:00Z"), ts("2026-12-06T22:00:00Z")));
}

// ------------------------------------------------------------------ window: DST

#[test]
fn test_expected_in_window_when_spring_forward_2026_03_08_should_use_pdt_offset_after_it() {
    // Mon 2026-03-09 13:30 PDT (UTC-7) = 20:30Z. A fixed UTC-8 rule would say 21:30Z.
    let s = Schedule::weekdays(13, 30);
    let early = (ts("2026-03-09T20:00:00Z"), ts("2026-03-09T21:00:00Z"));
    let late = (ts("2026-03-09T21:00:00Z"), ts("2026-03-09T22:00:00Z"));
    assert!(s.expected_in_window(LA, early.0, early.1));
    assert_eq!(
        s.last_fire_in(LA, early.0, early.1),
        Some(ts("2026-03-09T20:30:00Z"))
    );
    assert!(!s.expected_in_window(LA, late.0, late.1));
}

#[test]
fn test_expected_in_window_when_before_spring_forward_should_use_pst_offset() {
    // Fri 2026-03-06 13:30 PST (UTC-8) = 21:30Z.
    let s = Schedule::weekdays(13, 30);
    assert!(s.expected_in_window(LA, ts("2026-03-06T21:00:00Z"), ts("2026-03-06T22:00:00Z")));
    assert!(!s.expected_in_window(LA, ts("2026-03-06T20:00:00Z"), ts("2026-03-06T21:00:00Z")));
}

#[test]
fn test_expected_in_window_when_daily_on_spring_forward_day_should_fire_at_pdt_instant() {
    // Sun 2026-03-08 14:00 PDT = 21:00Z.
    let s = Schedule::daily(14, 0);
    assert!(s.expected_in_window(LA, ts("2026-03-08T20:00:00Z"), ts("2026-03-08T21:00:00Z")));
    assert!(!s.expected_in_window(LA, ts("2026-03-08T21:00:00Z"), ts("2026-03-08T22:00:00Z")));
}

#[test]
fn test_expected_in_window_when_fall_back_2026_11_01_should_use_pst_offset_after_it() {
    // Mon 2026-11-02 13:30 PST (UTC-8) = 21:30Z. A stale UTC-7 rule would say 20:30Z.
    let s = Schedule::weekdays(13, 30);
    let early = (ts("2026-11-02T20:00:00Z"), ts("2026-11-02T21:00:00Z"));
    let late = (ts("2026-11-02T21:00:00Z"), ts("2026-11-02T22:00:00Z"));
    assert!(!s.expected_in_window(LA, early.0, early.1));
    assert!(s.expected_in_window(LA, late.0, late.1));
    assert_eq!(
        s.last_fire_in(LA, late.0, late.1),
        Some(ts("2026-11-02T21:30:00Z"))
    );
}

#[test]
fn test_expected_in_window_when_before_fall_back_should_use_pdt_offset() {
    // Fri 2026-10-30 13:30 PDT (UTC-7) = 20:30Z.
    let s = Schedule::weekdays(13, 30);
    assert!(s.expected_in_window(LA, ts("2026-10-30T20:00:00Z"), ts("2026-10-30T21:00:00Z")));
    assert!(!s.expected_in_window(LA, ts("2026-10-30T21:00:00Z"), ts("2026-10-30T22:00:00Z")));
}

#[test]
fn test_expected_in_window_when_daily_on_fall_back_day_should_fire_at_pst_instant() {
    // Sun 2026-11-01 14:00 PST = 22:00Z.
    let s = Schedule::daily(14, 0);
    assert!(s.expected_in_window(LA, ts("2026-11-01T21:00:00Z"), ts("2026-11-01T22:00:00Z")));
    assert!(!s.expected_in_window(LA, ts("2026-11-01T20:00:00Z"), ts("2026-11-01T21:00:00Z")));
}

#[test]
fn test_expected_in_window_when_other_timezone_should_follow_that_zone() {
    // Berlin in December is UTC+1: 13:30 local = 12:30Z.
    let s = Schedule::weekdays(13, 30);
    assert_eq!(
        s.last_fire_in(
            "Europe/Berlin",
            ts("2026-12-08T12:00:00Z"),
            ts("2026-12-08T13:00:00Z")
        ),
        Some(ts("2026-12-08T12:30:00Z"))
    );
}
