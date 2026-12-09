//! T1 pure adjustment tests (spec section 2.4 / 2.5 / 3). No DuckDB, no feature flag: they run in the
//! default `cargo test` and cover `ghost_alpha::market::{adjust, unadjust_split_basis}`.
//!
//! Contract pinned here (every number below is hand-computed in the comment above its test):
//!
//! - Basis at date E = "all splits with ex_date <= E applied". A bar at date t is divided by the product
//!   of the ratios of splits with `t < ex_date` (strict: the bar ON the ex-date is already post-split),
//!   volume is multiplied by the same product.
//! - A dividend amount is quoted on the basis AT its ex-date. Its factor is `f = 1 - amount / c_prev`,
//!   where `c_prev` is the close of the last bar strictly before the ex-date, expressed on the basis at
//!   the ex-date (`raw_close / product of ratios of splits with prev_date < ex_date <= E`). A later split
//!   must therefore NOT change `f` (see `test_total_when_split_follows_dividend_*`).
//! - Dividend factors multiply prices of bars with `t < E` only. Volume is never touched by dividends.
//! - `Total` closes used for `c_prev` are the split-adjusted (not dividend-adjusted) closes.
//! - Assumption (spec silent): `adjust` never panics and never emits non-finite output. A split with a
//!   ratio <= 0 or non-finite is IGNORED (bars come out as if the split were absent) and reported as one
//!   `AdjustIssue` carrying that split's `ex_date`, in `Split` and `Total` modes. Same for
//!   `unadjust_split_basis` (ignored, no panic). `Raw` mode reports nothing.
//! - A skipped dividend (no prior bar, or f outside (0, 1) including NaN) is reported as exactly one
//!   `AdjustIssue { ex_date, reason }` with a non-empty reason, only in `Total` mode.
//! - Output has one bar per input bar, same order, same dates. Input is ascending by date; the order of
//!   the `actions` slice is irrelevant.
//! - `unadjust_split_basis`: raw = vendor * product(ratio of splits with ex_date > t); raw volume =
//!   vendor volume / that product, rounded to the nearest integer.

use chrono::NaiveDate;
use ghost_alpha::market::{
    adjust, unadjust_split_basis, ActionKind, Adjustment, CorporateAction, RawBar,
};
use support::*;

#[path = "market_support/mod.rs"]
mod support;

// ---------------------------------------------------------------------------------------------------
// Raw mode
// ---------------------------------------------------------------------------------------------------

/// Raw ignores every action, reports nothing, and widens volume to f64.
#[test]
fn test_adjust_when_mode_is_raw_should_return_stored_values_and_ignore_actions() {
    let bars = vec![
        ohlc("2024-01-02", 99.0, 101.0, 98.0, 100.0, 1000),
        ohlc("2024-01-03", 100.0, 103.0, 99.0, 102.0, 1200),
        ohlc("2024-01-04", 51.0, 53.0, 50.0, 52.0, 3000),
    ];
    let actions = vec![split("2024-01-04", 2.0), dividend("2024-01-03", 1.0)];
    let (out, issues) = adjust(&bars, &actions, Adjustment::Raw);
    assert!(issues.is_empty(), "{issues:?}");
    assert_eq!(out.len(), 3);
    assert_adj(&out[0], "2024-01-02", 99.0, 101.0, 98.0, 100.0, 1000.0);
    assert_adj(&out[1], "2024-01-03", 100.0, 103.0, 99.0, 102.0, 1200.0);
    assert_adj(&out[2], "2024-01-04", 51.0, 53.0, 50.0, 52.0, 3000.0);
}

#[test]
fn test_adjust_when_no_bars_should_return_empty_for_every_mode() {
    for mode in [Adjustment::Raw, Adjustment::Split, Adjustment::Total] {
        let (out, _) = adjust(&[], &[split("2024-01-04", 2.0)], mode);
        assert!(out.is_empty());
    }
}

#[test]
fn test_adjust_when_no_actions_should_equal_raw_in_every_mode() {
    let bars = vec![bar("2024-01-02", 10.0, 5), bar("2024-01-03", 11.0, 6)];
    for mode in [Adjustment::Raw, Adjustment::Split, Adjustment::Total] {
        let (out, issues) = adjust(&bars, &[], mode);
        assert!(issues.is_empty());
        assert_adj(&out[0], "2024-01-02", 10.0, 10.0, 10.0, 10.0, 5.0);
        assert_adj(&out[1], "2024-01-03", 11.0, 11.0, 11.0, 11.0, 6.0);
    }
}

// ---------------------------------------------------------------------------------------------------
// Splits
// ---------------------------------------------------------------------------------------------------

/// 2-for-1 ex 2024-01-04. Bars before it are divided by 2 and volume doubled; the ex-date bar is untouched.
///   01-02: 99/2=49.5  101/2=50.5  98/2=49  100/2=50   vol 1000*2=2000
///   01-03: 100/2=50   103/2=51.5  99/2=49.5 102/2=51  vol 1200*2=2400
///   01-04: unchanged  (51, 53, 50, 52, 3000)
#[test]
fn test_adjust_when_two_for_one_split_should_halve_earlier_prices_and_double_volume() {
    let bars = vec![
        ohlc("2024-01-02", 99.0, 101.0, 98.0, 100.0, 1000),
        ohlc("2024-01-03", 100.0, 103.0, 99.0, 102.0, 1200),
        ohlc("2024-01-04", 51.0, 53.0, 50.0, 52.0, 3000),
    ];
    let (out, issues) = adjust(&bars, &[split("2024-01-04", 2.0)], Adjustment::Split);
    assert!(issues.is_empty(), "{issues:?}");
    assert_adj(&out[0], "2024-01-02", 49.5, 50.5, 49.0, 50.0, 2000.0);
    assert_adj(&out[1], "2024-01-03", 50.0, 51.5, 49.5, 51.0, 2400.0);
    assert_adj(&out[2], "2024-01-04", 51.0, 53.0, 50.0, 52.0, 3000.0);
}

/// 1-for-10 reverse split (ratio 0.1) ex 2024-01-04: earlier prices / 0.1 = x10, volume x0.1.
///   01-02: 4.9/0.1=49  5.1/0.1=51  4.8/0.1=48  5.0/0.1=50   vol 100000*0.1=10000
///   01-03: 5.0/0.1=50  5.2/0.1=52  4.9/0.1=49  5.1/0.1=51   vol 120000*0.1=12000
#[test]
fn test_adjust_when_reverse_split_should_scale_earlier_prices_up_and_volume_down() {
    let bars = vec![
        ohlc("2024-01-02", 4.9, 5.1, 4.8, 5.0, 100_000),
        ohlc("2024-01-03", 5.0, 5.2, 4.9, 5.1, 120_000),
        ohlc("2024-01-04", 51.0, 53.0, 50.0, 52.0, 30_000),
    ];
    let (out, issues) = adjust(&bars, &[split("2024-01-04", 0.1)], Adjustment::Split);
    assert!(issues.is_empty());
    assert_adj(&out[0], "2024-01-02", 49.0, 51.0, 48.0, 50.0, 10_000.0);
    assert_adj(&out[1], "2024-01-03", 50.0, 52.0, 49.0, 51.0, 12_000.0);
    assert_adj(&out[2], "2024-01-04", 51.0, 53.0, 50.0, 52.0, 30_000.0);
}

/// Two splits compound: 2:1 ex 01-04, 3:1 ex 01-05.
///   01-03 raw 600, vol 100: before both -> 600/(2*3)=100, vol 100*6=600
///   01-04 raw 300, vol 200: before only the 3:1 -> 300/3=100, vol 200*3=600
///   01-05 raw 100, vol 600: on/after both -> 100, 600
///   01-08 raw 101, vol 600 -> 101, 600
#[test]
fn test_adjust_when_two_splits_should_compound_and_leave_series_continuous() {
    let bars = vec![
        bar("2024-01-03", 600.0, 100),
        bar("2024-01-04", 300.0, 200),
        bar("2024-01-05", 100.0, 600),
        bar("2024-01-08", 101.0, 600),
    ];
    // Deliberately given newest first: the order of `actions` must not matter.
    let actions = vec![split("2024-01-05", 3.0), split("2024-01-04", 2.0)];
    let (out, issues) = adjust(&bars, &actions, Adjustment::Split);
    assert!(issues.is_empty());
    for (b, (date, close, vol)) in out.iter().zip([
        ("2024-01-03", 100.0, 600.0),
        ("2024-01-04", 100.0, 600.0),
        ("2024-01-05", 100.0, 600.0),
        ("2024-01-08", 101.0, 600.0),
    ]) {
        assert_adj(b, date, close, close, close, close, vol);
    }
}

/// A split whose ex-date lies after the last bar still applies to every bar (the store only passes
/// actions with ex_date <= as_of, so a known-but-not-yet-traded split is legitimate).
///   2:1 ex 2024-01-10, bars 01-08 (100) and 01-09 (102) -> 50 and 51, volume doubled.
#[test]
fn test_adjust_when_split_is_after_last_bar_should_adjust_all_bars() {
    let bars = vec![bar("2024-01-08", 100.0, 10), bar("2024-01-09", 102.0, 20)];
    let (out, _) = adjust(&bars, &[split("2024-01-10", 2.0)], Adjustment::Split);
    assert_adj(&out[0], "2024-01-08", 50.0, 50.0, 50.0, 50.0, 20.0);
    assert_adj(&out[1], "2024-01-09", 51.0, 51.0, 51.0, 51.0, 40.0);
}

/// A split whose ex-date is on or before the first bar changes nothing (strict t < ex_date).
#[test]
fn test_adjust_when_split_is_on_first_bar_date_should_not_change_any_bar() {
    let bars = vec![bar("2024-01-04", 52.0, 10), bar("2024-01-05", 53.0, 20)];
    let (out, issues) = adjust(&bars, &[split("2024-01-04", 2.0)], Adjustment::Split);
    assert!(issues.is_empty());
    assert_adj(&out[0], "2024-01-04", 52.0, 52.0, 52.0, 52.0, 10.0);
    assert_adj(&out[1], "2024-01-05", 53.0, 53.0, 53.0, 53.0, 20.0);
}

/// Split mode ignores dividends entirely.
#[test]
fn test_adjust_when_mode_is_split_should_ignore_dividends() {
    let bars = vec![bar("2024-01-03", 100.0, 10), bar("2024-01-04", 99.0, 10)];
    let (out, issues) = adjust(&bars, &[dividend("2024-01-04", 1.0)], Adjustment::Split);
    assert!(issues.is_empty());
    assert_close(&out[0], "2024-01-03", 100.0);
    assert_close(&out[1], "2024-01-04", 99.0);
}

/// Invalid split ratios are ignored and reported (see header). Output must stay finite.
#[test]
fn test_adjust_when_split_ratio_is_invalid_should_ignore_it_and_report_an_issue() {
    for ratio in [0.0, -2.0, f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        for mode in [Adjustment::Split, Adjustment::Total] {
            let bars = vec![bar("2024-01-03", 100.0, 10), bar("2024-01-04", 98.0, 10)];
            let (out, issues) = adjust(&bars, &[split("2024-01-04", ratio)], mode);
            assert_eq!(out.len(), 2, "ratio {ratio}");
            assert_adj(&out[0], "2024-01-03", 100.0, 100.0, 100.0, 100.0, 10.0);
            assert_adj(&out[1], "2024-01-04", 98.0, 98.0, 98.0, 98.0, 10.0);
            assert_eq!(issues.len(), 1, "ratio {ratio}: {issues:?}");
            assert_eq!(issues[0].ex_date, d("2024-01-04"));
            assert!(!issues[0].reason.is_empty());
        }
    }
}

// ---------------------------------------------------------------------------------------------------
// Dividends (Total)
// ---------------------------------------------------------------------------------------------------

/// Dividend 1.0 ex 01-04; c_prev = close of 01-03 = 100; f = 1 - 1/100 = 0.99.
/// Bars before 01-04 are multiplied by 0.99 (all four prices); volume is untouched.
///   01-02 (99,101,98,100,v1000)  -> 98.01, 99.99, 97.02, 99, v1000
///   01-03 (100,101,99,100,v2000) -> 99, 99.99, 98.01, 99, v2000
///   01-04 (99,100,98,99,v3000)   -> unchanged
#[test]
fn test_adjust_when_total_with_dividend_should_scale_earlier_prices_by_f_but_not_volume() {
    let bars = vec![
        ohlc("2024-01-02", 99.0, 101.0, 98.0, 100.0, 1000),
        ohlc("2024-01-03", 100.0, 101.0, 99.0, 100.0, 2000),
        ohlc("2024-01-04", 99.0, 100.0, 98.0, 99.0, 3000),
    ];
    let (out, issues) = adjust(&bars, &[dividend("2024-01-04", 1.0)], Adjustment::Total);
    assert!(issues.is_empty(), "{issues:?}");
    assert_adj(&out[0], "2024-01-02", 98.01, 99.99, 97.02, 99.0, 1000.0);
    assert_adj(&out[1], "2024-01-03", 99.0, 99.99, 98.01, 99.0, 2000.0);
    assert_adj(&out[2], "2024-01-04", 99.0, 100.0, 98.0, 99.0, 3000.0);
}

/// Two dividends. c_prev is the RAW (here also split-adjusted) close, not the dividend-adjusted one.
///   closes: 01-02 100, 01-03 100, 01-04 99, 01-05 99, 01-08 97
///   div 1.0 ex 01-04: c_prev 100 -> f1 = 0.99
///   div 2.0 ex 01-08: c_prev 99  -> f2 = 1 - 2/99 = 97/99
///   01-02: 100 * 0.99 * 97/99 = 97     01-03: 97
///   01-04: 99 * 97/99 = 97             01-05: 97      01-08: 97 (ex-date bar untouched)
#[test]
fn test_adjust_when_total_with_two_dividends_should_chain_factors_using_unadjusted_prev_close() {
    let bars = vec![
        bar("2024-01-02", 100.0, 1),
        bar("2024-01-03", 100.0, 1),
        bar("2024-01-04", 99.0, 1),
        bar("2024-01-05", 99.0, 1),
        bar("2024-01-08", 97.0, 1),
    ];
    let actions = vec![dividend("2024-01-08", 2.0), dividend("2024-01-04", 1.0)];
    let (out, issues) = adjust(&bars, &actions, Adjustment::Total);
    assert!(issues.is_empty(), "{issues:?}");
    for (b, date) in out.iter().zip([
        "2024-01-02",
        "2024-01-03",
        "2024-01-04",
        "2024-01-05",
        "2024-01-08",
    ]) {
        assert_close(b, date, 97.0);
    }
}

/// Ex-date on a non-trading day (Saturday 01-06): c_prev is the last bar before it (01-05).
///   closes 01-04 100, 01-05 100, 01-08 99; div 1.0 ex 01-06 -> f = 0.99
///   01-04: 99, 01-05: 99, 01-08: 99 (after the ex-date, untouched)
#[test]
fn test_adjust_when_dividend_ex_date_is_not_a_trading_day_should_use_last_bar_before_it() {
    let bars = vec![
        bar("2024-01-04", 100.0, 1),
        bar("2024-01-05", 100.0, 1),
        bar("2024-01-08", 99.0, 1),
    ];
    let (out, issues) = adjust(&bars, &[dividend("2024-01-06", 1.0)], Adjustment::Total);
    assert!(issues.is_empty());
    assert_close(&out[0], "2024-01-04", 99.0);
    assert_close(&out[1], "2024-01-05", 99.0);
    assert_close(&out[2], "2024-01-08", 99.0);
}

/// The basis trap: dividend 1.0 ex 01-04 (basis at that date = no split yet), THEN a 2:1 split ex 01-05.
///   raw closes: 01-02 100, 01-03 100, 01-04 100, 01-05 50, 01-08 50
///   split-adjusted: 50, 50, 50, 50, 50
///   f = 1 - 1.0/100 = 0.99   (c_prev=100 on the basis at 01-04, NOT the split-adjusted 50:
///   using 50 would give 0.98 and 49.0 below)
///   Total: 01-02 50*0.99=49.5, 01-03 49.5, 01-04 50, 01-05 50, 01-08 50
#[test]
fn test_total_when_split_follows_dividend_should_not_distort_the_dividend_factor() {
    let bars = vec![
        bar("2024-01-02", 100.0, 10),
        bar("2024-01-03", 100.0, 10),
        bar("2024-01-04", 100.0, 10),
        bar("2024-01-05", 50.0, 20),
        bar("2024-01-08", 50.0, 20),
    ];
    let actions = vec![dividend("2024-01-04", 1.0), split("2024-01-05", 2.0)];
    let (out, issues) = adjust(&bars, &actions, Adjustment::Total);
    assert!(issues.is_empty(), "{issues:?}");
    assert_close(&out[0], "2024-01-02", 49.5);
    assert_close(&out[1], "2024-01-03", 49.5);
    assert_close(&out[2], "2024-01-04", 50.0);
    assert_close(&out[3], "2024-01-05", 50.0);
    assert_close(&out[4], "2024-01-08", 50.0);
    // Volume: split-adjusted only. 01-02 vol 10 * 2 = 20.
    assert!(near(out[0].volume, 20.0), "{:?}", out[0]);
}

/// A split and a dividend on the same ex-date (2:1 and 0.5 per share, both ex 01-04).
/// The dividend is quoted on the post-split basis. c_prev = 100 (01-03 raw) / 2 = 50; f = 1 - 0.5/50 = 0.99.
///   01-03: 100/2 = 50, * 0.99 = 49.5, vol 10*2 = 20
///   01-04: 50 (untouched)   01-05: 50
#[test]
fn test_total_when_split_and_dividend_share_an_ex_date_should_quote_dividend_post_split() {
    let bars = vec![
        bar("2024-01-03", 100.0, 10),
        bar("2024-01-04", 50.0, 20),
        bar("2024-01-05", 50.0, 20),
    ];
    let actions = vec![dividend("2024-01-04", 0.5), split("2024-01-04", 2.0)];
    let (out, issues) = adjust(&bars, &actions, Adjustment::Total);
    assert!(issues.is_empty(), "{issues:?}");
    assert_adj(&out[0], "2024-01-03", 49.5, 49.5, 49.5, 49.5, 20.0);
    assert_close(&out[1], "2024-01-04", 50.0);
    assert_close(&out[2], "2024-01-05", 50.0);
}

/// No bar strictly before the ex-date: dividend skipped and reported; prices equal Split mode.
/// (Covers ex-date == first bar date, and ex-date before all data.)
#[test]
fn test_total_when_dividend_has_no_prior_bar_should_skip_and_report_issue() {
    for ex in ["2024-01-02", "2023-12-01"] {
        let bars = vec![bar("2024-01-02", 100.0, 10), bar("2024-01-03", 101.0, 10)];
        let (out, issues) = adjust(&bars, &[dividend(ex, 1.0)], Adjustment::Total);
        assert_close(&out[0], "2024-01-02", 100.0);
        assert_close(&out[1], "2024-01-03", 101.0);
        assert_eq!(issues.len(), 1, "ex {ex}: {issues:?}");
        assert_eq!(issues[0].ex_date, d(ex));
        assert!(!issues[0].reason.is_empty());
    }
}

/// f outside (0, 1) is skipped and reported; valid dividends around it still apply.
///   closes 01-02 100, 01-03 100, 01-04 99, 01-05 99, 01-08 99
///   div 100 ex 01-03: c_prev 100 -> f = 0      (not in (0,1): skipped)
///   div 1   ex 01-04: c_prev 100 -> f = 0.99   (applied)
///   div 500 ex 01-05: c_prev 99  -> f = -4.05  (skipped)
///   Total: 01-02 100*0.99 = 99, 01-03 99, 01-04 99, 01-05 99, 01-08 99
#[test]
fn test_total_when_dividend_factor_is_out_of_range_should_skip_it_and_keep_others() {
    let bars = vec![
        bar("2024-01-02", 100.0, 1),
        bar("2024-01-03", 100.0, 1),
        bar("2024-01-04", 99.0, 1),
        bar("2024-01-05", 99.0, 1),
        bar("2024-01-08", 99.0, 1),
    ];
    let actions = vec![
        dividend("2024-01-03", 100.0),
        dividend("2024-01-04", 1.0),
        dividend("2024-01-05", 500.0),
    ];
    let (out, issues) = adjust(&bars, &actions, Adjustment::Total);
    for (b, date) in out.iter().zip([
        "2024-01-02",
        "2024-01-03",
        "2024-01-04",
        "2024-01-05",
        "2024-01-08",
    ]) {
        assert_close(b, date, 99.0);
    }
    let mut dates: Vec<NaiveDate> = issues.iter().map(|i| i.ex_date).collect();
    dates.sort();
    assert_eq!(dates, vec![d("2024-01-03"), d("2024-01-05")], "{issues:?}");
}

/// Degenerate closes must not poison the output: close 0 and dividend 0 give 0/0 = NaN -> skipped.
#[test]
fn test_total_when_prev_close_is_zero_should_skip_dividend_without_nan() {
    for amount in [0.0, 1.0] {
        let bars = vec![bar("2024-01-02", 0.0, 1), bar("2024-01-03", 5.0, 1)];
        let (out, issues) = adjust(&bars, &[dividend("2024-01-03", amount)], Adjustment::Total);
        assert!(out.iter().all(finite), "amount {amount}: {out:?}");
        assert_close(&out[0], "2024-01-02", 0.0);
        assert_eq!(issues.len(), 1, "amount {amount}: {issues:?}");
        assert_eq!(issues[0].ex_date, d("2024-01-03"));
    }
}

/// Raw mode never reports issues, even for an impossible dividend or a bad ratio.
#[test]
fn test_adjust_when_raw_with_bad_actions_should_report_nothing() {
    let bars = vec![bar("2024-01-02", 100.0, 1), bar("2024-01-03", 100.0, 1)];
    let actions = vec![dividend("2024-01-03", 1e9), split("2024-01-03", 0.0)];
    let (out, issues) = adjust(&bars, &actions, Adjustment::Raw);
    assert!(issues.is_empty());
    assert_close(&out[0], "2024-01-02", 100.0);
}

// ---------------------------------------------------------------------------------------------------
// unadjust_split_basis
// ---------------------------------------------------------------------------------------------------

fn raw_of(b: &RawBar) -> (NaiveDate, f64, f64, f64, f64, u64) {
    (b.date, b.open, b.high, b.low, b.close, b.volume)
}

/// Inverse of the 2:1 example above. vendor bars before ex 01-04 are multiplied by 2, volume / 2.
///   01-02 vendor (49.5, 50.5, 49, 50, v2000) -> (99, 101, 98, 100, v1000)
///   01-03 vendor (50, 51.5, 49.5, 51, v2400) -> (100, 103, 99, 102, v1200)
///   01-04 vendor (51, 53, 50, 52, v3000)     -> unchanged
#[test]
fn test_unadjust_when_two_for_one_split_should_restore_prior_raw_values() {
    let vendor = vec![
        ohlc("2024-01-02", 49.5, 50.5, 49.0, 50.0, 2000),
        ohlc("2024-01-03", 50.0, 51.5, 49.5, 51.0, 2400),
        ohlc("2024-01-04", 51.0, 53.0, 50.0, 52.0, 3000),
    ];
    let raw = unadjust_split_basis(&vendor, &[split("2024-01-04", 2.0)]);
    assert_eq!(raw.len(), 3);
    let want = [
        ohlc("2024-01-02", 99.0, 101.0, 98.0, 100.0, 1000),
        ohlc("2024-01-03", 100.0, 103.0, 99.0, 102.0, 1200),
        ohlc("2024-01-04", 51.0, 53.0, 50.0, 52.0, 3000),
    ];
    for (g, w) in raw.iter().zip(&want) {
        let (g, w) = (raw_of(g), raw_of(w));
        assert_eq!(g.0, w.0);
        for (a, b) in [(g.1, w.1), (g.2, w.2), (g.3, w.3), (g.4, w.4)] {
            assert!(near(a, b), "{g:?} vs {w:?}");
        }
        assert_eq!(g.5, w.5, "volume {g:?} vs {w:?}");
    }
}

/// Two splits (2:1 ex 01-04, 3:1 ex 01-05); vendor series fully adjusted to the latest basis.
///   01-03 vendor 100, v600: ex > t are both -> *6 = 600, v600/6 = 100
///   01-04 vendor 100, v600: only ex 01-05 -> *3 = 300, v600/3 = 200
///   01-05 vendor 100, v600: none -> 100, 600
///   01-08 vendor 101, v600 -> 101, 600
#[test]
fn test_unadjust_when_two_splits_should_multiply_ratios_of_later_splits_only() {
    let vendor = vec![
        bar("2024-01-03", 100.0, 600),
        bar("2024-01-04", 100.0, 600),
        bar("2024-01-05", 100.0, 600),
        bar("2024-01-08", 101.0, 600),
    ];
    let splits = vec![split("2024-01-05", 3.0), split("2024-01-04", 2.0)];
    let raw = unadjust_split_basis(&vendor, &splits);
    let want = [(600.0, 100u64), (300.0, 200), (100.0, 600), (101.0, 600)];
    assert_eq!(raw.len(), 4);
    for (r, (close, vol)) in raw.iter().zip(want) {
        assert!(near(r.close, close) && near(r.open, close), "{r:?}");
        assert_eq!(r.volume, vol, "{r:?}");
    }
}

/// Reverse split 0.1 ex 01-04, vendor 01-03 close 50, v10000 -> raw 50*0.1 = 5, v10000/0.1 = 100000.
#[test]
fn test_unadjust_when_reverse_split_should_scale_prices_down_and_volume_up() {
    let vendor = vec![
        bar("2024-01-03", 50.0, 10_000),
        bar("2024-01-04", 52.0, 30_000),
    ];
    let raw = unadjust_split_basis(&vendor, &[split("2024-01-04", 0.1)]);
    assert!(near(raw[0].close, 5.0), "{:?}", raw[0]);
    assert_eq!(raw[0].volume, 100_000);
    assert!(near(raw[1].close, 52.0));
    assert_eq!(raw[1].volume, 30_000);
}

#[test]
fn test_unadjust_when_no_splits_should_be_identity() {
    let vendor = vec![
        ohlc("2024-01-02", 1.0, 2.0, 0.5, 1.5, 7),
        ohlc("2024-01-03", 1.5, 2.5, 1.0, 2.0, 9),
    ];
    let raw = unadjust_split_basis(&vendor, &[]);
    assert_eq!(raw.len(), 2);
    for (g, w) in raw.iter().zip(&vendor) {
        assert_eq!(raw_of(g), raw_of(w));
    }
}

/// Splits dated at or before the first vendor bar do not apply (strict ex_date > t); one after the
/// last bar applies to all.
#[test]
fn test_unadjust_when_split_dates_are_outside_series_should_apply_only_later_ones() {
    let vendor = vec![bar("2024-01-05", 10.0, 100), bar("2024-01-08", 11.0, 100)];
    let early = unadjust_split_basis(&vendor, &[split("2024-01-05", 2.0)]);
    assert!(near(early[0].close, 10.0) && near(early[1].close, 11.0));
    let late = unadjust_split_basis(&vendor, &[split("2024-01-10", 2.0)]);
    assert!(near(late[0].close, 20.0) && near(late[1].close, 22.0));
    assert_eq!((late[0].volume, late[1].volume), (50, 50));
}

#[test]
fn test_unadjust_when_split_ratio_is_invalid_should_ignore_it_without_panicking() {
    for ratio in [0.0, -3.0, f64::NAN, f64::INFINITY] {
        let vendor = vec![bar("2024-01-03", 50.0, 10), bar("2024-01-04", 52.0, 10)];
        let raw = unadjust_split_basis(&vendor, &[split("2024-01-04", ratio)]);
        assert_eq!(raw.len(), 2);
        assert!(near(raw[0].close, 50.0), "ratio {ratio}: {:?}", raw[0]);
        assert_eq!(raw[0].volume, 10);
    }
}

// ---------------------------------------------------------------------------------------------------
// Properties (hand-rolled, deterministic seeds)
// ---------------------------------------------------------------------------------------------------

struct Case {
    dates: Vec<NaiveDate>,
    /// True continuous (final-basis) close path.
    path: Vec<f64>,
    /// Final-basis volume.
    base_vol: Vec<f64>,
    raw: Vec<RawBar>,
    splits: Vec<CorporateAction>,
}

fn ratio_of(a: &CorporateAction) -> f64 {
    match a.kind {
        ActionKind::Split { ratio } => ratio,
        _ => 1.0,
    }
}

/// Product of ratios of splits with `lo < ex_date <= hi`-style filters is built by the callers.
fn product(splits: &[CorporateAction], keep: impl Fn(NaiveDate) -> bool) -> f64 {
    splits
        .iter()
        .filter(|s| keep(s.ex_date))
        .map(ratio_of)
        .product()
}

fn gen_case(seed: u64) -> Case {
    let mut rng = Rng(seed);
    let n = 40usize;
    let start = d("2024-01-02");
    let dates: Vec<NaiveDate> = (0..n).map(|i| plus_days(start, i as u64)).collect();
    let mut splits = Vec::new();
    let mut used = Vec::new();
    for _ in 0..rng.below(4) {
        let i = 1 + rng.below(n - 1);
        if used.contains(&i) {
            continue;
        }
        used.push(i);
        let ratio = rng.pick(&[2.0, 3.0, 0.5, 4.0, 0.25, 5.0, 0.2]);
        splits.push(CorporateAction {
            ex_date: dates[i],
            kind: ActionKind::Split { ratio },
        });
    }
    let mut path = Vec::new();
    let mut p = rng.range(50.0, 200.0);
    for _ in 0..n {
        path.push(p);
        p *= 1.0 + rng.range(-0.03, 0.03);
    }
    let base_vol: Vec<f64> = (0..n).map(|_| rng.range(1e9, 2e9).round()).collect();
    let raw = (0..n)
        .map(|t| {
            let pi = product(&splits, |ex| ex > dates[t]);
            RawBar {
                date: dates[t],
                open: path[t] * 0.99 * pi,
                high: path[t] * 1.02 * pi,
                low: path[t] * 0.98 * pi,
                close: path[t] * pi,
                volume: (base_vol[t] / pi).round() as u64,
            }
        })
        .collect();
    Case {
        dates,
        path,
        base_vol,
        raw,
        splits,
    }
}

/// Split-adjusting a series that is a smooth path with split jumps recovers the smooth path, so the
/// adjusted series is continuous across every split (no daily move beyond the path's own +-3%).
#[test]
fn test_property_split_adjust_should_make_series_continuous_across_splits() {
    for seed in 0..200 {
        let c = gen_case(seed);
        let (out, issues) = adjust(&c.raw, &c.splits, Adjustment::Split);
        assert!(issues.is_empty(), "seed {seed}: {issues:?}");
        assert_eq!(out.len(), c.raw.len());
        for t in 0..out.len() {
            assert_eq!(out[t].date, c.dates[t]);
            assert!(
                near(out[t].close, c.path[t]),
                "seed {seed} t {t}: {} vs {}",
                out[t].close,
                c.path[t]
            );
            assert!(near(out[t].open, c.path[t] * 0.99), "seed {seed} t {t}");
            assert!(near(out[t].high, c.path[t] * 1.02), "seed {seed} t {t}");
            assert!(near(out[t].low, c.path[t] * 0.98), "seed {seed} t {t}");
            assert!(
                near_tol(out[t].volume, c.base_vol[t], 1e-6),
                "seed {seed} t {t}: vol {} vs {}",
                out[t].volume,
                c.base_vol[t]
            );
            if t > 0 {
                let step = out[t].close / out[t - 1].close - 1.0;
                assert!(step.abs() <= 0.0301, "seed {seed} t {t}: step {step}");
            }
        }
    }
}

/// unadjust_split_basis is the inverse of the Split adjustment (modulo integer volume rounding).
#[test]
fn test_property_unadjust_should_invert_split_adjustment() {
    for seed in 0..200 {
        let c = gen_case(seed);
        let (adj, _) = adjust(&c.raw, &c.splits, Adjustment::Split);
        let vendor: Vec<RawBar> = adj
            .iter()
            .map(|a| RawBar {
                date: a.date,
                open: a.open,
                high: a.high,
                low: a.low,
                close: a.close,
                volume: a.volume.round() as u64,
            })
            .collect();
        let back = unadjust_split_basis(&vendor, &c.splits);
        assert_eq!(back.len(), c.raw.len());
        for (t, (b, r)) in back.iter().zip(&c.raw).enumerate() {
            assert_eq!(b.date, r.date);
            assert!(near(b.close, r.close), "seed {seed} t {t}");
            assert!(near(b.open, r.open), "seed {seed} t {t}");
            assert!(near(b.high, r.high), "seed {seed} t {t}");
            assert!(near(b.low, r.low), "seed {seed} t {t}");
            assert!(
                near_tol(b.volume as f64, r.volume as f64, 1e-6),
                "seed {seed} t {t}: {} vs {}",
                b.volume,
                r.volume
            );
        }
    }
}

/// A vendor series fetched before a split and the same dates fetched after it (vendor re-adjusted, the
/// new split event now in the payload) unadjust to identical raw values. Generalised to two random
/// horizons H1 < H2 and every split the vendor knew by then.
#[test]
fn test_property_pre_and_post_split_vendor_fetches_should_unadjust_to_identical_raw() {
    for seed in 0..200 {
        let c = gen_case(seed);
        let mut rng = Rng(seed ^ 0xABCD);
        let h1 = 5 + rng.below(15);
        let h2 = h1 + 1 + rng.below(c.raw.len() - h1 - 1);
        let fetch = |h: usize| -> Vec<RawBar> {
            let horizon = c.dates[h];
            let known: Vec<CorporateAction> = c
                .splits
                .iter()
                .filter(|s| s.ex_date <= horizon)
                .cloned()
                .collect();
            let vendor: Vec<RawBar> = c.raw[..=h]
                .iter()
                .map(|r| {
                    let pi = product(&known, |ex| ex > r.date);
                    RawBar {
                        date: r.date,
                        open: r.open / pi,
                        high: r.high / pi,
                        low: r.low / pi,
                        close: r.close / pi,
                        volume: (r.volume as f64 * pi).round() as u64,
                    }
                })
                .collect();
            unadjust_split_basis(&vendor, &known)
        };
        let (a, b) = (fetch(h1), fetch(h2));
        for (t, x) in a.iter().enumerate() {
            let y = &b[t];
            let r = &c.raw[t];
            assert_eq!(x.date, y.date);
            for (name, p, q, w) in [
                ("open", x.open, y.open, r.open),
                ("high", x.high, y.high, r.high),
                ("low", x.low, y.low, r.low),
                ("close", x.close, y.close, r.close),
            ] {
                assert!(near(p, q), "seed {seed} t {t} {name}: {p} vs {q}");
                assert!(near(p, w), "seed {seed} t {t} {name}: {p} vs raw {w}");
            }
            assert!(
                near_tol(x.volume as f64, y.volume as f64, 1e-6),
                "seed {seed} t {t}"
            );
            assert!(near_tol(x.volume as f64, r.volume as f64, 1e-6));
        }
    }
}

/// Whatever the input (zero prices, huge dividends, invalid ratios), no mode ever emits NaN or inf, and
/// the bar count and dates are preserved.
#[test]
fn test_property_adjust_should_never_emit_nan_or_inf() {
    for seed in 0..300 {
        let mut rng = Rng(seed + 10_000);
        let n = 5 + rng.below(30);
        let start = d("2024-01-02");
        let bars: Vec<RawBar> = (0..n)
            .map(|i| {
                let c = if rng.chance(0.1) {
                    0.0
                } else {
                    10f64.powf(rng.range(-3.0, 6.0))
                };
                RawBar {
                    date: plus_days(start, i as u64),
                    open: c,
                    high: c * 1.01,
                    low: c * 0.99,
                    close: c,
                    volume: if rng.chance(0.1) {
                        0
                    } else {
                        rng.below(1_000_000_000) as u64 * 1000
                    },
                }
            })
            .collect();
        let mut actions = Vec::new();
        for _ in 0..rng.below(6) {
            let ex = plus_days(start, rng.below(n + 3) as u64);
            let kind = if rng.chance(0.5) {
                let ratio = rng.pick(&[2.0, 0.1, 3.0, 0.0, -1.0, f64::NAN, f64::INFINITY, 1e-9]);
                ActionKind::Split { ratio }
            } else {
                let amount = rng.pick(&[0.0, 0.01, 1.0, 100.0, 1e7, f64::NAN, f64::INFINITY]);
                ActionKind::Dividend { amount }
            };
            actions.push(CorporateAction { ex_date: ex, kind });
        }
        for mode in [Adjustment::Raw, Adjustment::Split, Adjustment::Total] {
            let (out, _issues) = adjust(&bars, &actions, mode);
            assert_eq!(out.len(), bars.len(), "seed {seed}");
            for (o, b) in out.iter().zip(&bars) {
                assert_eq!(o.date, b.date);
                assert!(finite(o), "seed {seed}: {o:?} from {actions:?}");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------
// Review round 1 (V8): sorting, same-day dividends, overflow
// ---------------------------------------------------------------------------------------------------

/// `adjust` sorts its input by date: shuffled bars give exactly the sorted result (ascending output).
///   closes 01-02 100, 01-03 100, 01-04 99; dividend 1.0 ex 01-04: c_prev = 100 (01-03), f = 0.99
///   -> 99, 99, 99. An implementation that trusts input order would take c_prev from the wrong bar.
#[test]
fn test_adjust_when_bars_are_unsorted_should_give_the_same_result_as_sorted_input() {
    let sorted = vec![
        bar("2024-01-02", 100.0, 10),
        bar("2024-01-03", 100.0, 20),
        bar("2024-01-04", 99.0, 30),
        bar("2024-01-05", 98.0, 40),
    ];
    let actions = vec![split("2024-01-05", 2.0), dividend("2024-01-04", 1.0)];
    for order in [[3, 1, 0, 2], [2, 3, 1, 0], [1, 0, 3, 2]] {
        let shuffled: Vec<RawBar> = order.iter().map(|&i| sorted[i].clone()).collect();
        for mode in [Adjustment::Raw, Adjustment::Split, Adjustment::Total] {
            let (a, ia) = adjust(&sorted, &actions, mode);
            let (b, ib) = adjust(&shuffled, &actions, mode);
            assert_eq!(a, b, "order {order:?} mode {mode:?}");
            assert_eq!(ia.len(), ib.len());
            let dates: Vec<_> = b.iter().map(|x| x.date).collect();
            let mut asc = dates.clone();
            asc.sort();
            assert_eq!(dates, asc, "output must be ascending by date");
        }
    }
    let (out, _) = adjust(
        &[sorted[2].clone(), sorted[0].clone(), sorted[1].clone()],
        &[dividend("2024-01-04", 1.0)],
        Adjustment::Total,
    );
    for (b, date) in out.iter().zip(["2024-01-02", "2024-01-03", "2024-01-04"]) {
        assert_close(b, date, 99.0);
    }
}

/// Two dividends with the same ex-date ADD: f = 1 - (1.0 + 2.0) / 100 = 0.97 (multiplying would give
/// 0.99 * 0.98 = 0.9702). Bars 01-02 and 01-03 close 100 -> 97; the ex-date bar (97) is untouched.
#[test]
fn test_total_when_two_dividends_share_an_ex_date_should_add_their_amounts() {
    let bars = vec![
        bar("2024-01-02", 100.0, 1),
        bar("2024-01-03", 100.0, 1),
        bar("2024-01-04", 97.0, 1),
    ];
    let actions = vec![dividend("2024-01-04", 1.0), dividend("2024-01-04", 2.0)];
    let (out, issues) = adjust(&bars, &actions, Adjustment::Total);
    assert!(issues.is_empty(), "{issues:?}");
    assert_close(&out[0], "2024-01-02", 97.0);
    assert_close(&out[1], "2024-01-03", 97.0);
    assert_close(&out[2], "2024-01-04", 97.0);
}

/// The summed dividend is judged as ONE: 60 + 50 on c_prev 100 gives f = -0.1, so it is skipped and
/// reported once (each alone would have been valid: f = 0.4 and 0.5).
#[test]
fn test_total_when_same_day_dividends_sum_past_the_price_should_skip_once_and_report_once() {
    let bars = vec![bar("2024-01-02", 100.0, 1), bar("2024-01-03", 100.0, 1)];
    let actions = vec![dividend("2024-01-03", 60.0), dividend("2024-01-03", 50.0)];
    let (out, issues) = adjust(&bars, &actions, Adjustment::Total);
    assert_close(&out[0], "2024-01-02", 100.0);
    assert_close(&out[1], "2024-01-03", 100.0);
    assert_eq!(issues.len(), 1, "{issues:?}");
    assert_eq!(issues[0].ex_date, d("2024-01-03"));
}

/// Dividend and split with the same ex-date are not merged: still f = 1 - 0.5/50 on the post-split basis
/// (same numbers as the existing same-day test, order of the action list reversed).
#[test]
fn test_total_when_action_order_is_reversed_should_not_change_the_result() {
    let bars = vec![
        bar("2024-01-03", 100.0, 10),
        bar("2024-01-04", 50.0, 20),
        bar("2024-01-05", 50.0, 20),
    ];
    let a = adjust(
        &bars,
        &[split("2024-01-04", 2.0), dividend("2024-01-04", 0.5)],
        Adjustment::Total,
    );
    let b = adjust(
        &bars,
        &[dividend("2024-01-04", 0.5), split("2024-01-04", 2.0)],
        Adjustment::Total,
    );
    assert_eq!(a.0, b.0);
    assert_close(&a.0[0], "2024-01-03", 49.5);
}

/// An adjustment that overflows to non-finite is reported, never silently replaced by the raw value:
/// close 1e308 divided by the smallest legal ratio 1e-6 is 1e314 = inf. Output stays finite and at least
/// one issue names the split's ex-date.
#[test]
fn test_adjust_when_split_adjustment_overflows_should_report_an_issue() {
    for mode in [Adjustment::Split, Adjustment::Total] {
        let bars = vec![bar("2024-01-02", 1e308, 1), bar("2024-01-03", 5.0, 1)];
        let (out, issues) = adjust(&bars, &[split("2024-01-03", 1e-6)], mode);
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(finite), "{mode:?}: {out:?}");
        assert!(
            issues.iter().any(|i| i.ex_date == d("2024-01-03")),
            "{mode:?}: overflow must be reported, got {issues:?}"
        );
    }
}

/// Volume overflow (u64::MAX * 1e6 is fine in f64, but 1e308-scale products are not) is reported too:
/// price 1.0, volume u64::MAX, ratios 1e6 twice -> volume 1.8e19 * 1e12 = 1.8e31 (finite, no issue);
/// a sanity check that legal extremes do NOT raise false alarms.
#[test]
fn test_adjust_when_legal_extreme_ratios_stay_finite_should_report_no_issue() {
    let bars = vec![bar("2024-01-02", 1.0, u64::MAX), bar("2024-01-05", 1.0, 1)];
    let actions = vec![split("2024-01-03", 1e6), split("2024-01-04", 1e6)];
    let (out, issues) = adjust(&bars, &actions, Adjustment::Split);
    assert!(issues.is_empty(), "{issues:?}");
    assert!(out.iter().all(finite));
    assert!(near(out[0].close, 1e-12), "{:?}", out[0]);
}
