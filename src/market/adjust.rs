//! Pure price adjustment (no DuckDB).
//!
//! Conventions, fixed by the tests in `tests/market_adjust.rs`:
//!
//! - A split at `ex_date` affects bars strictly before it (`t < ex_date`): prices are divided by the
//!   split ratio and volume multiplied by it. The bar ON the ex-date is already post-split.
//! - A dividend amount is quoted on the split basis AT its ex-date. Its factor is
//!   `f = 1 - amount / c_prev`, where `c_prev` is the raw close of the last bar strictly before the
//!   ex-date, divided by the splits in `(prev_date, ex_date]`. A later split therefore never distorts `f`.
//! - Dividend factors multiply prices of bars strictly before the ex-date; volume is never touched.
//! - Invalid split ratios and unusable dividends are skipped and reported as [`AdjustIssue`]s, so the
//!   output is always finite.

use super::{ActionKind, CorporateAction, RawBar};
use chrono::NaiveDate;
use std::borrow::Cow;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Adjustment {
    /// The stored values.
    Raw,
    /// Split-adjusted.
    Split,
    /// Split-adjusted, then dividend-adjusted (total return).
    Total,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AdjustedBar {
    pub date: NaiveDate,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

/// An action that could not be applied.
#[derive(Debug, Clone, PartialEq)]
pub struct AdjustIssue {
    pub ex_date: NaiveDate,
    pub reason: String,
}

fn valid_ratio(r: f64) -> bool {
    r.is_finite() && r > 0.0
}

/// Valid splits as `(ex_date, ratio)`, ascending by ex-date; invalid ones are reported.
fn collect_splits(
    actions: &[CorporateAction],
    issues: &mut Vec<AdjustIssue>,
) -> Vec<(NaiveDate, f64)> {
    let mut splits = Vec::new();
    for a in actions {
        if let ActionKind::Split { ratio } = a.kind {
            if valid_ratio(ratio) {
                splits.push((a.ex_date, ratio));
            } else {
                issues.push(AdjustIssue {
                    ex_date: a.ex_date,
                    reason: format!("split ratio {ratio} is not a positive finite number; ignored"),
                });
            }
        }
    }
    splits.sort_by_key(|s| s.0);
    splits
}

/// `suffix[i]` = product of `values[i..]` (so `suffix[len] == 1`).
fn suffix_products(values: impl DoubleEndedIterator<Item = f64> + ExactSizeIterator) -> Vec<f64> {
    let n = values.len();
    let mut out = vec![1.0; n + 1];
    for (i, v) in values.enumerate().rev() {
        out[i] = out[i + 1] * v;
    }
    out
}

/// Product of the entries of `dated` (ascending) whose date is strictly after `t`.
fn product_after(dated: &[(NaiveDate, f64)], suffix: &[f64], t: NaiveDate) -> f64 {
    let first_after = dated.partition_point(|(d, _)| *d <= t);
    suffix[first_after]
}

/// Adjusts `bars` for the actions given. The order of both slices does not matter: bars are sorted by
/// date, so the output is ascending. Returns one output bar per input bar plus the issues for actions
/// that had to be skipped.
///
/// Dividends with the same ex-date add up and are judged as one. A bar whose adjusted value overflows to
/// a non-finite number keeps its stored values and is reported against the first split after it.
pub fn adjust(
    bars: &[RawBar],
    actions: &[CorporateAction],
    mode: Adjustment,
) -> (Vec<AdjustedBar>, Vec<AdjustIssue>) {
    let widen = |b: &RawBar| AdjustedBar {
        date: b.date,
        open: b.open,
        high: b.high,
        low: b.low,
        close: b.close,
        volume: b.volume as f64,
    };
    let bars: Cow<'_, [RawBar]> = if bars.windows(2).all(|w| w[0].date <= w[1].date) {
        Cow::Borrowed(bars)
    } else {
        let mut v = bars.to_vec();
        v.sort_by_key(|b| b.date);
        Cow::Owned(v)
    };
    if mode == Adjustment::Raw {
        return (bars.iter().map(widen).collect(), Vec::new());
    }

    let mut issues = Vec::new();
    let splits = collect_splits(actions, &mut issues);
    let split_suffix = suffix_products(splits.iter().map(|s| s.1));

    // Dividend factors, only for Total. Same-day amounts add.
    let mut div_factors: Vec<(NaiveDate, f64)> = Vec::new();
    if mode == Adjustment::Total {
        let mut divs: Vec<(NaiveDate, f64)> = actions
            .iter()
            .filter_map(|a| match a.kind {
                ActionKind::Dividend { amount } => Some((a.ex_date, amount)),
                ActionKind::Split { .. } => None,
            })
            .collect();
        divs.sort_by_key(|d| d.0);
        let mut merged: Vec<(NaiveDate, f64)> = Vec::with_capacity(divs.len());
        for (ex, amount) in divs {
            match merged.last_mut() {
                Some(last) if last.0 == ex => last.1 += amount,
                _ => merged.push((ex, amount)),
            }
        }
        for (ex, amount) in merged {
            let prev_idx = bars.partition_point(|b| b.date < ex);
            if prev_idx == 0 {
                issues.push(AdjustIssue {
                    ex_date: ex,
                    reason: "no bar before the ex-date; dividend skipped".to_string(),
                });
                continue;
            }
            let prev = &bars[prev_idx - 1];
            // Splits in (prev.date, ex] move the previous close onto the basis at the ex-date.
            let basis = product_after(&splits, &split_suffix, prev.date)
                / product_after(&splits, &split_suffix, ex);
            let c_prev = prev.close / basis;
            let f = 1.0 - amount / c_prev;
            if f.is_finite() && f > 0.0 && f < 1.0 {
                div_factors.push((ex, f));
            } else {
                issues.push(AdjustIssue {
                    ex_date: ex,
                    reason: format!(
                        "dividend factor {f} is outside (0, 1) (amount {amount}, previous close {c_prev}); skipped"
                    ),
                });
            }
        }
    }
    let div_suffix = suffix_products(div_factors.iter().map(|d| d.1));

    let mut overflowed: Vec<NaiveDate> = Vec::new();
    let out = bars
        .iter()
        .map(|b| {
            let pi = product_after(&splits, &split_suffix, b.date);
            let f = product_after(&div_factors, &div_suffix, b.date);
            let adj = AdjustedBar {
                date: b.date,
                open: b.open / pi * f,
                high: b.high / pi * f,
                low: b.low / pi * f,
                close: b.close / pi * f,
                volume: b.volume as f64 * pi,
            };
            let finite = [adj.open, adj.high, adj.low, adj.close, adj.volume]
                .iter()
                .all(|x| x.is_finite());
            if finite {
                adj
            } else {
                // Extreme ratios overflowed: keep the stored values (never emit inf/NaN) and report it
                // against the first split after the bar, whose ratio (or the product with later ones) caused it.
                let first_after = splits.partition_point(|(d, _)| *d <= b.date);
                let culprit = splits.get(first_after).map_or(b.date, |s| s.0);
                if !overflowed.contains(&culprit) {
                    overflowed.push(culprit);
                }
                widen(b)
            }
        })
        .collect();
    for ex_date in overflowed {
        issues.push(AdjustIssue {
            ex_date,
            reason: "split adjustment overflows f64; stored values kept for the affected bars"
                .to_string(),
        });
    }
    (out, issues)
}

/// Converts a vendor series that is already split-adjusted (for example Yahoo `close`) back to raw
/// values: prices are multiplied by the product of the ratios of every split with `ex_date > t`, and
/// volume divided by it.
///
/// LOSSY BY DESIGN: volume is rounded to the nearest integer. Invalid ratios (zero, negative, NaN, inf)
/// are ignored. Re-fetching the same dates after a new split yields identical raw values, which is what
/// lets a vendor re-adjustment pass without creating false revisions.
pub fn unadjust_split_basis(vendor: &[RawBar], splits: &[CorporateAction]) -> Vec<RawBar> {
    let mut valid: Vec<(NaiveDate, f64)> = splits
        .iter()
        .filter_map(|a| match a.kind {
            ActionKind::Split { ratio } if valid_ratio(ratio) => Some((a.ex_date, ratio)),
            _ => None,
        })
        .collect();
    valid.sort_by_key(|s| s.0);
    let suffix = suffix_products(valid.iter().map(|s| s.1));
    vendor
        .iter()
        .map(|b| {
            let pi = product_after(&valid, &suffix, b.date);
            let volume = (b.volume as f64 / pi).round();
            RawBar {
                date: b.date,
                open: b.open * pi,
                high: b.high * pi,
                low: b.low * pi,
                close: b.close * pi,
                // `as` saturates and maps NaN to 0, which is the intended clamp for absurd inputs.
                volume: volume as u64,
            }
        })
        .collect()
}
