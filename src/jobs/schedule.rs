//! Job schedules: rendering for systemd and launchd, and DST-correct window queries.

use chrono::{DateTime, Datelike, Duration, LocalResult, NaiveDate, TimeZone, Utc, Weekday};
use chrono_tz::Tz;

/// Which days a schedule fires on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Days {
    /// Monday to Friday.
    Weekdays,
    Daily,
}

/// A wall-clock time (in the configured time zone) on some days.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Schedule {
    pub days: Days,
    pub hour: u32,
    pub minute: u32,
}

/// One launchd `StartCalendarInterval` entry (1 = Monday .. 5 = Friday; `None` = every day).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CalendarInterval {
    pub weekday: Option<u32>,
    pub hour: u32,
    pub minute: u32,
}

impl Schedule {
    pub fn weekdays(hour: u32, minute: u32) -> Self {
        Self {
            days: Days::Weekdays,
            hour,
            minute,
        }
    }

    pub fn daily(hour: u32, minute: u32) -> Self {
        Self {
            days: Days::Daily,
            hour,
            minute,
        }
    }

    /// systemd `OnCalendar=` value, for example `Mon..Fri 13:30 America/Los_Angeles`.
    pub fn on_calendar(&self, tz: &str) -> String {
        let days = match self.days {
            Days::Weekdays => "Mon..Fri",
            Days::Daily => "*-*-*",
        };
        format!("{days} {:02}:{:02} {tz}", self.hour, self.minute)
    }

    /// launchd `StartCalendarInterval` entries (local time of the machine).
    pub fn launchd_intervals(&self) -> Vec<CalendarInterval> {
        match self.days {
            Days::Weekdays => (1..=5)
                .map(|d| CalendarInterval {
                    weekday: Some(d),
                    hour: self.hour,
                    minute: self.minute,
                })
                .collect(),
            Days::Daily => vec![CalendarInterval {
                weekday: None,
                hour: self.hour,
                minute: self.minute,
            }],
        }
    }

    fn fires_on(&self, date: NaiveDate) -> bool {
        match self.days {
            Days::Daily => true,
            Days::Weekdays => !matches!(date.weekday(), Weekday::Sat | Weekday::Sun),
        }
    }

    /// The UTC instant of this schedule on `date` in `tz`. An ambiguous time (clocks go back)
    /// takes the earlier instant; a time skipped by a spring-forward gap fires one hour later.
    fn instant_on(&self, tz: Tz, date: NaiveDate) -> Option<DateTime<Utc>> {
        let naive = date.and_hms_opt(self.hour, self.minute, 0)?;
        match tz.from_local_datetime(&naive) {
            LocalResult::Single(dt) => Some(dt.with_timezone(&Utc)),
            LocalResult::Ambiguous(first, _) => Some(first.with_timezone(&Utc)),
            LocalResult::None => match tz.from_local_datetime(&(naive + Duration::hours(1))) {
                LocalResult::Single(dt) => Some(dt.with_timezone(&Utc)),
                _ => None,
            },
        }
    }

    /// The latest scheduled instant in the half-open window `(t0, t1]`, or `None`
    /// (also `None` for an unknown time zone name).
    pub fn last_fire_in(
        &self,
        tz: &str,
        t0: DateTime<Utc>,
        t1: DateTime<Utc>,
    ) -> Option<DateTime<Utc>> {
        let tz: Tz = tz.parse().ok()?;
        if t1 <= t0 {
            return None;
        }
        let first = t0.with_timezone(&tz).date_naive().pred_opt()?;
        let last = t1.with_timezone(&tz).date_naive().succ_opt()?;
        let mut best: Option<DateTime<Utc>> = None;
        let mut day = first;
        while day <= last {
            if self.fires_on(day) {
                if let Some(at) = self.instant_on(tz, day) {
                    if at > t0 && at <= t1 && best.is_none_or(|b| at > b) {
                        best = Some(at);
                    }
                }
            }
            day = day.succ_opt()?;
        }
        best
    }

    /// Whether a run was expected in `(t0, t1]`.
    pub fn expected_in_window(&self, tz: &str, t0: DateTime<Utc>, t1: DateTime<Utc>) -> bool {
        self.last_fire_in(tz, t0, t1).is_some()
    }
}
