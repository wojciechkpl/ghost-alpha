//! Pure point-in-time rules: validation, equality and the `known_from` of a new version (spec 2.3).
//!
//! `known_from` is the first date on which a stored version is visible. A day is the smallest unit:
//! a write whose `known_from` would not be later than the latest version's replaces that version in place
//! (same-day last write wins, no duplicate key, and history before the latest version is never rewritten).

use super::{ActionKind, CorporateAction, MarketError, RawBar};
use chrono::NaiveDate;
use std::collections::HashSet;

/// Split ratios outside this range are data errors (a 1-for-a-million reverse split is not real).
pub const MIN_SPLIT_RATIO: f64 = 1e-6;
pub const MAX_SPLIT_RATIO: f64 = 1e6;

/// Relative tolerance under which two prices count as equal (re-ingesting is idempotent).
pub const REL_TOL: f64 = 1e-9;

pub fn approx_eq(a: f64, b: f64) -> bool {
    (a - b).abs() <= REL_TOL * a.abs().max(b.abs())
}

/// OHLC within [`REL_TOL`], volume exact. The date is not compared.
pub fn bar_unchanged(a: &RawBar, b: &RawBar) -> bool {
    approx_eq(a.open, b.open)
        && approx_eq(a.high, b.high)
        && approx_eq(a.low, b.low)
        && approx_eq(a.close, b.close)
        && a.volume == b.volume
}

/// The `known_from` of a write and whether it replaces the latest version in place.
///
/// - `natural` is the bar date or the action's ex-date.
/// - `latest` is the `known_from` of the latest stored version, or `None` for a first insert.
///
/// A first insert is known from `natural` (a daily bar is knowable at that day's close). A revision is
/// known from `max(ingest, natural)`, but never earlier than the latest version's `known_from`; when it
/// would not be later than that, it replaces the latest version.
pub fn next_known_from(
    natural: NaiveDate,
    ingest: NaiveDate,
    latest: Option<NaiveDate>,
) -> (NaiveDate, bool) {
    match latest {
        None => (natural, false),
        Some(latest) => {
            let kf = ingest.max(natural);
            if kf <= latest {
                (latest, true)
            } else {
                (kf, false)
            }
        }
    }
}

fn check_price(name: &str, v: f64, date: NaiveDate) -> Result<(), MarketError> {
    if !v.is_finite() {
        return Err(MarketError::Validation(format!(
            "{date}: {name} is not finite ({v})"
        )));
    }
    if v < 0.0 {
        return Err(MarketError::Validation(format!(
            "{date}: {name} is negative ({v})"
        )));
    }
    Ok(())
}

/// Rejects the whole batch on the first problem: non-finite or negative prices, `high < low`, or a
/// date repeated within the batch.
pub fn validate_bars(bars: &[RawBar]) -> Result<(), MarketError> {
    let mut seen = HashSet::with_capacity(bars.len());
    for b in bars {
        check_price("open", b.open, b.date)?;
        check_price("high", b.high, b.date)?;
        check_price("low", b.low, b.date)?;
        check_price("close", b.close, b.date)?;
        if b.high < b.low {
            return Err(MarketError::Validation(format!(
                "{}: high {} is below low {}",
                b.date, b.high, b.low
            )));
        }
        if !seen.insert(b.date) {
            return Err(MarketError::Validation(format!(
                "{}: date appears more than once in one ingest call",
                b.date
            )));
        }
    }
    Ok(())
}

/// A dividend amount must be > 0 and a split ratio within [`MIN_SPLIT_RATIO`, `MAX_SPLIT_RATIO`]. Duplicate `(ex_date, kind)` pairs
/// within the batch are rejected.
pub fn validate_actions(actions: &[CorporateAction]) -> Result<(), MarketError> {
    let mut seen = HashSet::with_capacity(actions.len());
    for a in actions {
        let v = a.kind.value();
        let what = match a.kind {
            ActionKind::Split { .. } => "split ratio",
            ActionKind::Dividend { .. } => "dividend amount",
        };
        let in_range = match a.kind {
            ActionKind::Split { .. } => (MIN_SPLIT_RATIO..=MAX_SPLIT_RATIO).contains(&v),
            ActionKind::Dividend { .. } => v.is_finite() && v > 0.0,
        };
        if !in_range {
            return Err(MarketError::Validation(format!(
                "{}: {what} {v} is out of range (dividend > 0, split ratio in [{MIN_SPLIT_RATIO}, {MAX_SPLIT_RATIO}])",
                a.ex_date
            )));
        }
        if !seen.insert((a.ex_date, a.kind.tag())) {
            return Err(MarketError::Validation(format!(
                "{}: {:?} appears more than once in one ingest call",
                a.ex_date,
                a.kind.tag()
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(s: &str) -> NaiveDate {
        NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn test_next_known_from_when_first_insert_should_use_natural_date() {
        assert_eq!(
            next_known_from(d("2024-03-01"), d("2024-03-20"), None),
            (d("2024-03-01"), false)
        );
    }

    #[test]
    fn test_next_known_from_when_ingest_is_later_should_add_a_version() {
        let latest = Some(d("2024-03-04"));
        assert_eq!(
            next_known_from(d("2024-03-04"), d("2024-03-10"), latest),
            (d("2024-03-10"), false)
        );
    }

    #[test]
    fn test_next_known_from_when_same_day_or_earlier_should_replace_latest() {
        let latest = Some(d("2024-03-10"));
        for ingest in ["2024-03-10", "2024-03-05"] {
            assert_eq!(
                next_known_from(d("2024-03-04"), d(ingest), latest),
                (d("2024-03-10"), true)
            );
        }
    }

    #[test]
    fn test_approx_eq_when_zero_should_be_equal() {
        assert!(approx_eq(0.0, 0.0));
        assert!(!approx_eq(0.0, 1e-12));
    }
}
