//! F1a final mini-round (two review nits).
//!
//! - **Anchorless quarter label.** A non-December filer whose only filings are 10-Qs without a YTD span has
//!   no anchoring context. Its quarter number `n` comes from `fp`, and its fiscal year is labelled by the
//!   IMPLIED fiscal-year end `end + 3 * (4 - n)` months with the usual FY label rule. The label must not
//!   change when a later 10-Q adds a YTD span or more quarters (no relabelling).
//! - **Derivations must not write into a row of another span.** Around a fiscal-year-end change, a row key
//!   can be won by a different span than the one a Q4 (FY - 9M) or YTD (6M - Q1) value was computed for. A
//!   derived value may only land in the row whose own end it was computed for; otherwise the item stays
//!   missing. (The property is checked as: every emitted quarter/FY value equals the true value for that
//!   row's end date.)

use ghost_alpha::fundamentals::{ConceptTable, FiscalPeriod, LineItem, StandardPeriod};
use std::collections::HashMap;
use support::*;

#[path = "fundamentals_support/mod.rs"]
mod support;

const REV: &str = "us-gaap:Revenues";
const CFO: &str = "us-gaap:NetCashProvidedByUsedInOperatingActivities";
const CAPEX: &str = "us-gaap:PaymentsToAcquirePropertyPlantAndEquipment";

fn builtin() -> ConceptTable {
    ConceptTable::builtin()
}

fn keys(ps: &[StandardPeriod]) -> Vec<(i32, FiscalPeriod, String)> {
    ps.iter()
        .map(|p| (p.fiscal_year, p.fiscal_period, p.end.to_string()))
        .collect()
}

// ─── Anchorless quarter label ────────────────────────────────────────────────

fn june_q1_filings() -> Vec<Fx> {
    vec![
        Fx::quarter(
            REV,
            "Q1",
            "2015-07-01",
            "2015-09-30",
            100.0,
            "2015-11-05",
            "Q1-16",
        ),
        Fx::quarter(
            REV,
            "Q1",
            "2014-07-01",
            "2014-09-30",
            90.0,
            "2015-11-05",
            "Q1-16",
        ),
    ]
}

fn june_q2_filings() -> Vec<Fx> {
    vec![
        Fx::quarter(
            REV,
            "Q2",
            "2015-10-01",
            "2015-12-31",
            110.0,
            "2016-02-05",
            "Q2-16",
        ),
        Fx::quarter(
            REV,
            "Q2",
            "2014-10-01",
            "2014-12-31",
            95.0,
            "2016-02-05",
            "Q2-16",
        ),
        Fx::quarter(
            CFO,
            "Q2",
            "2015-07-01",
            "2015-12-31",
            60.0,
            "2016-02-05",
            "Q2-16",
        ),
        Fx::quarter(
            CFO,
            "Q2",
            "2014-07-01",
            "2014-12-31",
            50.0,
            "2016-02-05",
            "Q2-16",
        ),
    ]
}

#[test]
fn test_label_when_june_filer_has_only_a_q1_10q_should_label_by_implied_year_end() {
    // Q1 ending 2015-09-30 -> implied FY end 2016-06-30 -> FY2016; the comparative -> FY2015.
    let ps = run(&june_q1_filings(), &builtin(), "2015-12-31");
    assert_eq!(
        keys(&ps),
        vec![
            (2015, FiscalPeriod::Q1, "2014-09-30".to_string()),
            (2016, FiscalPeriod::Q1, "2015-09-30".to_string()),
        ]
    );
    assert_val(&ps[1], LineItem::Revenue, 100.0);
    assert_val(&ps[0], LineItem::Revenue, 90.0);
}

#[test]
fn test_label_when_the_q2_10q_arrives_later_should_not_relabel_the_q1_rows() {
    let mut rows = june_q1_filings();
    rows.extend(june_q2_filings());
    let before = run(&rows, &builtin(), "2015-12-31");
    let after = run(&rows, &builtin(), "2016-06-30");
    let q1 = |ps: &[StandardPeriod]| -> Vec<(i32, String)> {
        ps.iter()
            .filter(|p| p.fiscal_period == FiscalPeriod::Q1)
            .map(|p| (p.fiscal_year, p.end.to_string()))
            .collect()
    };
    let expected = vec![
        (2015, "2014-09-30".to_string()),
        (2016, "2015-09-30".to_string()),
    ];
    assert_eq!(q1(&before), expected);
    assert_eq!(
        q1(&after),
        expected,
        "labels stay FY2016 / FY2015 after the Q2 10-Q"
    );
    let q2: Vec<(i32, String)> = after
        .iter()
        .filter(|p| p.fiscal_period == FiscalPeriod::Q2)
        .map(|p| (p.fiscal_year, p.end.to_string()))
        .collect();
    assert_eq!(
        q2,
        vec![
            (2015, "2014-12-31".to_string()),
            (2016, "2015-12-31".to_string())
        ]
    );
}

#[test]
fn test_label_when_december_filer_has_only_a_q1_10q_should_keep_the_calendar_year() {
    let rows = [Fx::quarter(
        REV,
        "Q1",
        "2023-01-01",
        "2023-03-31",
        100.0,
        "2023-05-05",
        "Q1",
    )];
    let ps = run(&rows, &builtin(), "2023-12-31");
    assert_eq!(ps[0].fiscal_year, 2023);
}

#[test]
fn test_label_when_52_53_week_quarter_implies_a_year_end_in_early_january_should_use_the_previous_year(
) {
    // Q3 ending 2022-10-02 -> implied end 2023-01-02 -> first 7 days of January -> label 2022.
    let rows = [Fx::quarter(
        REV,
        "Q3",
        "2022-07-04",
        "2022-10-02",
        100.0,
        "2022-11-05",
        "Q3",
    )];
    let ps = run(&rows, &builtin(), "2022-12-31");
    assert_eq!(ps[0].fiscal_year, 2022);
}

// ─── Derivations stay in their own row ───────────────────────────────────────

/// The reviewer's September -> December year-end change (probe r4). True quarter values by end date:
/// old FY2022 (Oct 2021 - Sep 2022): Q1..Q4 revenue 100/110/120/130, cfo 10/11/12/13, capex 5/6/7/8;
/// transition Oct-Dec 2022: revenue 140, cfo 14, capex 12 (absent when `capex_missing`);
/// calendar 2023: revenue 150/160/170/180, cfo 15/16/17/18, capex 9/10/11/12.
fn fye_change(with_cal_fy: bool, capex_missing: bool) -> Vec<Fx> {
    let q = |a: &str, fp: &str, s: &str, e: &str, v: f64, filed: &str, accn: &str| {
        Fx::quarter(a, fp, s, e, v, filed, accn)
    };
    let k = |a: &str, s: &str, e: &str, v: f64, filed: &str, accn: &str| {
        Fx::annual(a, s, e, v, filed, accn)
    };
    let mut v = vec![
        q(
            REV,
            "Q1",
            "2021-10-01",
            "2021-12-31",
            100.0,
            "2022-02-05",
            "Q1-22",
        ),
        q(
            CFO,
            "Q1",
            "2021-10-01",
            "2021-12-31",
            10.0,
            "2022-02-05",
            "Q1-22",
        ),
        q(
            CAPEX,
            "Q1",
            "2021-10-01",
            "2021-12-31",
            5.0,
            "2022-02-05",
            "Q1-22",
        ),
        q(
            REV,
            "Q2",
            "2022-01-01",
            "2022-03-31",
            110.0,
            "2022-05-05",
            "Q2-22",
        ),
        q(
            CFO,
            "Q2",
            "2021-10-01",
            "2022-03-31",
            21.0,
            "2022-05-05",
            "Q2-22",
        ),
        q(
            CAPEX,
            "Q2",
            "2021-10-01",
            "2022-03-31",
            11.0,
            "2022-05-05",
            "Q2-22",
        ),
        q(
            REV,
            "Q3",
            "2022-04-01",
            "2022-06-30",
            120.0,
            "2022-08-05",
            "Q3-22",
        ),
        q(
            CFO,
            "Q3",
            "2021-10-01",
            "2022-06-30",
            33.0,
            "2022-08-05",
            "Q3-22",
        ),
        q(
            CAPEX,
            "Q3",
            "2021-10-01",
            "2022-06-30",
            18.0,
            "2022-08-05",
            "Q3-22",
        ),
        k(REV, "2021-10-01", "2022-09-30", 460.0, "2022-11-20", "K-22"),
        k(CFO, "2021-10-01", "2022-09-30", 46.0, "2022-11-20", "K-22"),
        k(
            CAPEX,
            "2021-10-01",
            "2022-09-30",
            26.0,
            "2022-11-20",
            "K-22",
        ),
        q(
            REV,
            "Q1",
            "2023-01-01",
            "2023-03-31",
            150.0,
            "2023-05-05",
            "Q1-23",
        ),
        q(
            REV,
            "Q1",
            "2022-01-01",
            "2022-03-31",
            110.0,
            "2023-05-05",
            "Q1-23",
        ),
        q(
            CFO,
            "Q1",
            "2023-01-01",
            "2023-03-31",
            15.0,
            "2023-05-05",
            "Q1-23",
        ),
        q(
            CAPEX,
            "Q1",
            "2023-01-01",
            "2023-03-31",
            9.0,
            "2023-05-05",
            "Q1-23",
        ),
        q(
            REV,
            "Q2",
            "2023-04-01",
            "2023-06-30",
            160.0,
            "2023-08-05",
            "Q2-23",
        ),
        q(
            REV,
            "Q2",
            "2022-04-01",
            "2022-06-30",
            120.0,
            "2023-08-05",
            "Q2-23",
        ),
        q(
            CFO,
            "Q2",
            "2023-01-01",
            "2023-06-30",
            31.0,
            "2023-08-05",
            "Q2-23",
        ),
        q(
            CAPEX,
            "Q2",
            "2023-01-01",
            "2023-06-30",
            19.0,
            "2023-08-05",
            "Q2-23",
        ),
        q(
            REV,
            "Q3",
            "2023-07-01",
            "2023-09-30",
            170.0,
            "2023-11-05",
            "Q3-23",
        ),
        q(
            REV,
            "Q3",
            "2022-07-01",
            "2022-09-30",
            130.0,
            "2023-11-05",
            "Q3-23",
        ),
        q(
            CFO,
            "Q3",
            "2023-01-01",
            "2023-09-30",
            48.0,
            "2023-11-05",
            "Q3-23",
        ),
        q(
            CAPEX,
            "Q3",
            "2023-01-01",
            "2023-09-30",
            30.0,
            "2023-11-05",
            "Q3-23",
        ),
        k(REV, "2023-01-01", "2023-12-31", 660.0, "2024-02-20", "K-23"),
        k(CFO, "2023-01-01", "2023-12-31", 66.0, "2024-02-20", "K-23"),
        k(
            CAPEX,
            "2023-01-01",
            "2023-12-31",
            42.0,
            "2024-02-20",
            "K-23",
        ),
        k(REV, "2022-10-01", "2022-12-31", 140.0, "2024-02-20", "K-23"),
        k(CFO, "2022-10-01", "2022-12-31", 14.0, "2024-02-20", "K-23"),
        k(REV, "2021-10-01", "2022-09-30", 460.0, "2024-02-20", "K-23"),
        k(CFO, "2021-10-01", "2022-09-30", 46.0, "2024-02-20", "K-23"),
        k(
            CAPEX,
            "2021-10-01",
            "2022-09-30",
            26.0,
            "2024-02-20",
            "K-23",
        ),
    ];
    if !capex_missing {
        v.push(k(
            CAPEX,
            "2022-10-01",
            "2022-12-31",
            12.0,
            "2024-02-20",
            "K-23",
        ));
    }
    if with_cal_fy {
        v.push(k(
            REV,
            "2022-01-01",
            "2022-12-31",
            500.0,
            "2024-02-20",
            "K-23",
        ));
        v.push(k(
            CFO,
            "2022-01-01",
            "2022-12-31",
            50.0,
            "2024-02-20",
            "K-23",
        ));
        v.push(k(
            CAPEX,
            "2022-01-01",
            "2022-12-31",
            33.0,
            "2024-02-20",
            "K-23",
        ));
    }
    v
}

/// True quarter value of `item` ending on `end`, if the data holds one.
fn quarter_truth(item: LineItem, end: &str, capex_missing: bool) -> Option<f64> {
    let table: &[(&str, f64, f64, f64)] = &[
        // end, revenue, cfo, capex
        ("2021-12-31", 100.0, 10.0, 5.0),
        ("2022-03-31", 110.0, 11.0, 6.0),
        ("2022-06-30", 120.0, 12.0, 7.0),
        ("2022-09-30", 130.0, 13.0, 8.0),
        ("2022-12-31", 140.0, 14.0, 12.0),
        ("2023-03-31", 150.0, 15.0, 9.0),
        ("2023-06-30", 160.0, 16.0, 10.0),
        ("2023-09-30", 170.0, 17.0, 11.0),
        ("2023-12-31", 180.0, 18.0, 12.0),
    ];
    let row = table.iter().find(|r| r.0 == end)?;
    match item {
        LineItem::Revenue => Some(row.1),
        LineItem::Cfo => Some(row.2),
        LineItem::Capex if end == "2022-12-31" && capex_missing => None,
        LineItem::Capex => Some(row.3),
        _ => None,
    }
}

fn fy_truth(item: LineItem, end: &str, with_cal_fy: bool) -> Option<f64> {
    match (item, end) {
        (LineItem::Revenue, "2022-09-30") => Some(460.0),
        (LineItem::Cfo, "2022-09-30") => Some(46.0),
        (LineItem::Capex, "2022-09-30") => Some(26.0),
        (LineItem::Revenue, "2023-12-31") => Some(660.0),
        (LineItem::Cfo, "2023-12-31") => Some(66.0),
        (LineItem::Capex, "2023-12-31") => Some(42.0),
        (LineItem::Revenue, "2022-12-31") if with_cal_fy => Some(500.0),
        (LineItem::Cfo, "2022-12-31") if with_cal_fy => Some(50.0),
        (LineItem::Capex, "2022-12-31") if with_cal_fy => Some(33.0),
        _ => None,
    }
}

fn check_rows_carry_only_their_own_values(with_cal_fy: bool, capex_missing: bool) {
    let ps = run(
        &fye_change(with_cal_fy, capex_missing),
        &builtin(),
        "2024-06-30",
    );
    let mut bad: Vec<String> = Vec::new();
    for p in &ps {
        for item in [LineItem::Revenue, LineItem::Cfo, LineItem::Capex] {
            let Some(v) = val(p, item) else { continue };
            let end = p.end.to_string();
            let truth = if p.fiscal_period == FiscalPeriod::FY {
                fy_truth(item, &end, with_cal_fy)
            } else {
                quarter_truth(item, &end, capex_missing)
            };
            if truth.map(|t| (t - v).abs() < 1e-9) != Some(true) {
                bad.push(format!(
                    "FY{} {:?} ending {end}: {} = {v}, true value {truth:?}",
                    p.fiscal_year,
                    p.fiscal_period,
                    item.as_str()
                ));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "values in the wrong row:\n{}",
        bad.join("\n")
    );
}

#[test]
fn test_derived_values_when_fye_changes_without_a_calendar_fy_comparative_should_stay_in_their_rows(
) {
    check_rows_carry_only_their_own_values(false, false);
}

#[test]
fn test_derived_values_when_fye_changes_and_a_calendar_fy_comparative_is_filed_should_stay_in_their_rows(
) {
    check_rows_carry_only_their_own_values(true, false);
}

#[test]
fn test_derived_values_when_transition_capex_is_missing_should_not_borrow_the_old_year_q4() {
    // The reviewer's case: the (2022, Q4) key is won by the Oct-Dec 2022 transition quarter, which has no
    // capex. The old year's FY - 9M = 26 - 18 = 8 belongs to Jul-Sep 2022 and must not appear there.
    let ps = run(&fye_change(true, true), &builtin(), "2024-06-30");
    for p in ps
        .iter()
        .filter(|p| p.end == d("2022-12-31") && p.fiscal_period != FiscalPeriod::FY)
    {
        assert!(
            val(p, LineItem::Capex).is_none(),
            "transition quarter FY{} {:?} must have no capex, got {:?}",
            p.fiscal_year,
            p.fiscal_period,
            val(p, LineItem::Capex)
        );
    }
    check_rows_carry_only_their_own_values(true, true);
}

#[test]
fn test_derived_values_when_transition_capex_is_missing_without_calendar_fy_should_not_borrow_either(
) {
    check_rows_carry_only_their_own_values(false, true);
}

#[test]
fn test_derived_values_when_keys_compete_no_quarter_row_should_carry_capex_of_another_end() {
    // Same fixture, checked per end date over every non-FY row, so it also covers values derived from
    // year-to-date spans (old-year Q2/Q3 capex = YTD differences). No distinct YTD-only conflict could be built
    // beyond this fixture, so the YTD path is guarded here rather than by its own reproduction.
    let ps = run(&fye_change(true, true), &builtin(), "2024-06-30");
    let mut by_end: HashMap<String, Vec<f64>> = HashMap::new();
    for p in &ps {
        if p.fiscal_period != FiscalPeriod::FY {
            if let Some(v) = val(p, LineItem::Capex) {
                by_end.entry(p.end.to_string()).or_default().push(v);
            }
        }
    }
    for (end, vs) in by_end {
        let truth = quarter_truth(LineItem::Capex, &end, true);
        for v in vs {
            assert_eq!(Some(v), truth, "capex {v} in a row ending {end}");
        }
    }
}
