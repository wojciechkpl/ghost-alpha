//! F1a round 4 (spec section 9, third review). Behaviour observable through the existing public API;
//! the debt-consistency test (P3) lives in `fundamentals_components.rs`. Earlier headers still apply.
//!
//! Decisions pinned here:
//! - **P1** (a) containment guard on EVERY subtraction: the subtrahend must start within 7 days of the
//!   minuend's start and end before the minuend's end; a violation leaves the item missing. (b) With no
//!   filed FY covering a span, a 6M/9M year-to-date span's start defines a provisional fiscal year
//!   `[start, start + 12 months)`; quarters and YTDs are placed in it by position and labelled by its END
//!   with the usual label rule (replaces the end-date-label fallback whenever a YTD exists).
//! - **P2** (fiscal_year, quarter) groups merge only when their ends are within 35 days. When distant groups
//!   compete for one key, the one placed inside a FILED FY wins and the one placed in an extrapolated or
//!   provisional year is dropped: conflicting transition periods are not emitted. 10-KT facts are not
//!   classified as periods at all.
//! - **nit (tie)** on an exact precedence tie (same filing, different starts) the canonical start wins,
//!   then the canonical end, independent of file order.
//! - **nit (sign)** for `positive_outflow` items, when every non-zero subtrahend has the opposite sign to
//!   the total, all inputs are made absolute before subtracting (10-Qs report -100, the 10-K +400 => Q4 100).

use ghost_alpha::fundamentals::{FiscalPeriod, LineItem, StandardPeriod};
use support::*;

#[path = "fundamentals_support/mod.rs"]
mod support;

const REV: &str = "us-gaap:Revenues";
const CFO: &str = "us-gaap:NetCashProvidedByUsedInOperatingActivities";
const CAPEX: &str = "us-gaap:PaymentsToAcquirePropertyPlantAndEquipment";

fn builtin() -> ghost_alpha::fundamentals::ConceptTable {
    ghost_alpha::fundamentals::ConceptTable::builtin()
}

fn find(ps: &[StandardPeriod], fy: i32, fp: FiscalPeriod) -> &StandardPeriod {
    let v: Vec<_> = ps
        .iter()
        .filter(|p| p.fiscal_year == fy && p.fiscal_period == fp)
        .collect();
    assert_eq!(
        v.len(),
        1,
        "expected exactly one FY{fy} {fp:?} row in {:?}",
        keys(ps)
    );
    v[0]
}

fn keys(ps: &[StandardPeriod]) -> Vec<(i32, FiscalPeriod, String)> {
    ps.iter()
        .map(|p| (p.fiscal_year, p.fiscal_period, p.end.to_string()))
        .collect()
}

// ─── P1 provisional fiscal year from YTD spans ───────────────────────────────

/// June-FYE company, newly public: two 10-Qs (Q2, Q3 of FY2025) with prior-year comparatives, no 10-K.
/// 3-month revenue; cfo is year-to-date only. True Q3 cfo: FY2025 90-60 = 30, FY2024 75-40 = 35.
fn june_filer() -> Vec<Fx> {
    vec![
        Fx::quarter(
            REV,
            "Q2",
            "2024-10-01",
            "2024-12-31",
            100.0,
            "2025-02-10",
            "Q2-25",
        ),
        Fx::quarter(
            REV,
            "Q2",
            "2023-10-01",
            "2023-12-31",
            90.0,
            "2025-02-10",
            "Q2-25",
        ),
        Fx::quarter(
            CFO,
            "Q2",
            "2024-07-01",
            "2024-12-31",
            60.0,
            "2025-02-10",
            "Q2-25",
        ),
        Fx::quarter(
            CFO,
            "Q2",
            "2023-07-01",
            "2023-12-31",
            40.0,
            "2025-02-10",
            "Q2-25",
        ),
        Fx::quarter(
            REV,
            "Q3",
            "2025-01-01",
            "2025-03-31",
            100.0,
            "2025-05-10",
            "Q3-25",
        ),
        Fx::quarter(
            REV,
            "Q3",
            "2024-01-01",
            "2024-03-31",
            90.0,
            "2025-05-10",
            "Q3-25",
        ),
        Fx::quarter(
            CFO,
            "Q3",
            "2024-07-01",
            "2025-03-31",
            90.0,
            "2025-05-10",
            "Q3-25",
        ),
        Fx::quarter(
            CFO,
            "Q3",
            "2023-07-01",
            "2024-03-31",
            75.0,
            "2025-05-10",
            "Q3-25",
        ),
    ]
}

#[test]
fn test_p1_when_june_filer_has_only_10qs_should_derive_q3_cfo_inside_each_provisional_year() {
    let ps = run(&june_filer(), &builtin(), "2025-06-30");
    assert_eq!(
        keys(&ps),
        vec![
            (2024, FiscalPeriod::Q2, "2023-12-31".to_string()),
            (2024, FiscalPeriod::Q3, "2024-03-31".to_string()),
            (2025, FiscalPeriod::Q2, "2024-12-31".to_string()),
            (2025, FiscalPeriod::Q3, "2025-03-31".to_string()),
        ]
    );
    assert_val(find(&ps, 2024, FiscalPeriod::Q3), LineItem::Cfo, 35.0); // not 15
    assert_val(find(&ps, 2025, FiscalPeriod::Q3), LineItem::Cfo, 30.0);
    assert_val(find(&ps, 2024, FiscalPeriod::Q3), LineItem::Revenue, 90.0);
    assert_val(find(&ps, 2025, FiscalPeriod::Q2), LineItem::Revenue, 100.0);
    // No Q1 cfo, so Q2 = 6M - Q1 cannot be derived and the 6M total is never shown as a quarter.
    assert!(val(find(&ps, 2025, FiscalPeriod::Q2), LineItem::Cfo).is_none());
    assert!(val(find(&ps, 2024, FiscalPeriod::Q2), LineItem::Cfo).is_none());
}

/// September-FYE company, no 10-K yet: Q1 and Q2 10-Qs with comparatives. True Q2 cfo: 50-20 = 30, 45-15 = 30.
fn september_filer() -> Vec<Fx> {
    vec![
        Fx::quarter(
            REV,
            "Q1",
            "2024-10-01",
            "2024-12-31",
            100.0,
            "2025-02-10",
            "Q1-25",
        ),
        Fx::quarter(
            REV,
            "Q1",
            "2023-10-01",
            "2023-12-31",
            90.0,
            "2025-02-10",
            "Q1-25",
        ),
        Fx::quarter(
            CFO,
            "Q1",
            "2024-10-01",
            "2024-12-31",
            20.0,
            "2025-02-10",
            "Q1-25",
        ),
        Fx::quarter(
            CFO,
            "Q1",
            "2023-10-01",
            "2023-12-31",
            15.0,
            "2025-02-10",
            "Q1-25",
        ),
        Fx::quarter(
            REV,
            "Q2",
            "2025-01-01",
            "2025-03-31",
            100.0,
            "2025-05-10",
            "Q2-25",
        ),
        Fx::quarter(
            REV,
            "Q2",
            "2024-01-01",
            "2024-03-31",
            90.0,
            "2025-05-10",
            "Q2-25",
        ),
        Fx::quarter(
            CFO,
            "Q2",
            "2024-10-01",
            "2025-03-31",
            50.0,
            "2025-05-10",
            "Q2-25",
        ),
        Fx::quarter(
            CFO,
            "Q2",
            "2023-10-01",
            "2024-03-31",
            45.0,
            "2025-05-10",
            "Q2-25",
        ),
    ]
}

#[test]
fn test_p1_when_september_filer_has_only_10qs_should_derive_q2_cfo_inside_each_provisional_year() {
    let ps = run(&september_filer(), &builtin(), "2025-06-30");
    assert_eq!(
        keys(&ps),
        vec![
            (2024, FiscalPeriod::Q1, "2023-12-31".to_string()),
            (2024, FiscalPeriod::Q2, "2024-03-31".to_string()),
            (2025, FiscalPeriod::Q1, "2024-12-31".to_string()),
            (2025, FiscalPeriod::Q2, "2025-03-31".to_string()),
        ]
    );
    assert_val(find(&ps, 2025, FiscalPeriod::Q1), LineItem::Cfo, 20.0);
    assert_val(find(&ps, 2025, FiscalPeriod::Q2), LineItem::Cfo, 30.0); // not 25
    assert_val(find(&ps, 2024, FiscalPeriod::Q1), LineItem::Cfo, 15.0);
    assert_val(find(&ps, 2024, FiscalPeriod::Q2), LineItem::Cfo, 30.0);
}

#[test]
fn test_p1_when_provisional_year_ends_after_the_calendar_year_should_label_by_its_end() {
    // February-start retailer, no 10-K: YTD start 2021-02-01 => provisional year [2021-02-01, 2022-02-01),
    // labelled 2022 (its end), not 2021 (the end year of the quarters themselves).
    let rows = [
        Fx::quarter(
            REV,
            "Q2",
            "2021-05-01",
            "2021-07-31",
            100.0,
            "2021-09-05",
            "Q2",
        ),
        Fx::quarter(
            CFO,
            "Q2",
            "2021-02-01",
            "2021-07-31",
            60.0,
            "2021-09-05",
            "Q2",
        ),
        Fx::quarter(
            REV,
            "Q3",
            "2021-08-01",
            "2021-10-30",
            100.0,
            "2021-12-05",
            "Q3",
        ),
        Fx::quarter(
            CFO,
            "Q3",
            "2021-02-01",
            "2021-10-30",
            90.0,
            "2021-12-05",
            "Q3",
        ),
    ];
    let ps = run(&rows, &builtin(), "2022-01-15");
    let fys: Vec<i32> = ps.iter().map(|p| p.fiscal_year).collect();
    assert_eq!(fys, vec![2022, 2022], "{:?}", keys(&ps));
    assert_val(find(&ps, 2022, FiscalPeriod::Q3), LineItem::Cfo, 30.0);
}

// Containment guard (direct): the subtrahend must belong to the same fiscal year as the minuend.

#[test]
fn test_p1_guard_when_only_a_prior_year_6m_exists_should_not_difference_a_9m_ytd() {
    // 9M YTD of the current year (75) and a 6M YTD of the PRIOR year (40): 75 - 40 = 35 would mix years.
    let rows = [
        Fx::quarter(
            REV,
            "Q3",
            "2024-01-01",
            "2024-03-31",
            90.0,
            "2024-05-10",
            "Q3-24",
        ),
        Fx::quarter(
            CFO,
            "Q3",
            "2023-07-01",
            "2024-03-31",
            75.0,
            "2024-05-10",
            "Q3-24",
        ),
        Fx::quarter(
            CFO,
            "Q2",
            "2022-07-01",
            "2022-12-31",
            40.0,
            "2023-02-10",
            "Q2-23",
        ),
    ];
    let ps = run(&rows, &builtin(), "2024-12-31");
    assert!(
        ps.iter().all(|p| val(p, LineItem::Cfo) != Some(35.0)),
        "no row may mix spans of different fiscal years: {:?}",
        ps.iter()
            .map(|p| (p.fiscal_year, p.fiscal_period, val(p, LineItem::Cfo)))
            .collect::<Vec<_>>()
    );
    let q3 = ps
        .iter()
        .find(|p| p.fiscal_period == FiscalPeriod::Q3 && p.end == d("2024-03-31"))
        .expect("Q3 row from revenue");
    assert!(val(q3, LineItem::Cfo).is_none());
}

#[test]
fn test_p1_guard_when_q1_starts_far_from_the_ytd_start_should_leave_q2_missing() {
    // Q2 = 6M (starts 2023-01-01) - Q1 (starts 2023-01-20, 19 days later): outside the 7-day start window.
    let rows = [
        Fx::quarter(
            REV,
            "Q1",
            "2023-01-01",
            "2023-03-31",
            250.0,
            "2023-05-05",
            "Q1",
        ),
        Fx::quarter(
            REV,
            "Q2",
            "2023-04-01",
            "2023-06-30",
            250.0,
            "2023-08-04",
            "Q2",
        ),
        Fx::quarter(
            CFO,
            "Q1",
            "2023-01-20",
            "2023-03-31",
            100.0,
            "2023-05-05",
            "Q1",
        ),
        Fx::quarter(
            CFO,
            "Q2",
            "2023-01-01",
            "2023-06-30",
            210.0,
            "2023-08-04",
            "Q2",
        ),
        Fx::annual(REV, "2023-01-01", "2023-12-31", 1000.0, "2024-02-15", "K"),
    ];
    let ps = run(&rows, &builtin(), "2024-12-31");
    let q2 = find(&ps, 2023, FiscalPeriod::Q2);
    assert_val(q2, LineItem::Revenue, 250.0);
    assert!(val(q2, LineItem::Cfo).is_none(), "Q2 cfo must not be 110");
}

#[test]
fn test_p1_guard_when_q1_starts_far_from_the_fy_start_should_leave_q4_missing() {
    let rows = [
        Fx::quarter(
            REV,
            "Q1",
            "2023-01-20",
            "2023-03-31",
            250.0,
            "2023-05-05",
            "Q1",
        ),
        Fx::quarter(
            REV,
            "Q2",
            "2023-04-01",
            "2023-06-30",
            250.0,
            "2023-08-04",
            "Q2",
        ),
        Fx::quarter(
            REV,
            "Q3",
            "2023-07-01",
            "2023-09-30",
            250.0,
            "2023-11-03",
            "Q3",
        ),
        Fx::annual(REV, "2023-01-01", "2023-12-31", 1000.0, "2024-02-15", "K"),
    ];
    let ps = run(&rows, &builtin(), "2024-12-31");
    assert!(
        ps.iter()
            .filter(|p| p.fiscal_period == FiscalPeriod::Q4)
            .all(|p| !p.items.contains_key(&LineItem::Revenue)),
        "Q4 revenue must not be derived from a Q1 that starts 19 days late"
    );
}

#[test]
fn test_p1_guard_when_the_9m_ytd_belongs_to_the_prior_year_should_leave_q4_missing() {
    // FY2023 cfo 460 is known; the only 9M YTD (330) is from 2022. Q4 = 460 - 330 would mix years.
    let rows = [
        Fx::annual(CFO, "2023-01-01", "2023-12-31", 460.0, "2024-02-15", "K"),
        Fx::quarter(
            CFO,
            "Q3",
            "2022-01-01",
            "2022-09-30",
            330.0,
            "2022-11-03",
            "Q3-22",
        ),
        Fx::annual(REV, "2023-01-01", "2023-12-31", 1000.0, "2024-02-15", "K"),
    ];
    let ps = run(&rows, &builtin(), "2024-12-31");
    assert!(ps
        .iter()
        .filter(|p| p.fiscal_period == FiscalPeriod::Q4)
        .all(|p| !p.items.contains_key(&LineItem::Cfo)));
    assert_val(find(&ps, 2023, FiscalPeriod::FY), LineItem::Cfo, 460.0);
}

// ─── P2 fiscal-year-end change ───────────────────────────────────────────────

fn calendar_2023(extra: Vec<Fx>) -> Vec<Fx> {
    let mut rows = vec![
        Fx::quarter(
            REV,
            "Q1",
            "2023-01-01",
            "2023-03-31",
            300.0,
            "2023-05-05",
            "Q1-23",
        ),
        Fx::quarter(
            REV,
            "Q2",
            "2023-04-01",
            "2023-06-30",
            300.0,
            "2023-08-05",
            "Q2-23",
        ),
        Fx::quarter(
            REV,
            "Q3",
            "2023-07-01",
            "2023-09-30",
            300.0,
            "2023-11-05",
            "Q3-23",
        ),
        Fx::annual(REV, "2023-01-01", "2023-12-31", 1250.0, "2024-02-15", "K23"),
    ];
    rows.extend(extra);
    rows
}

fn assert_calendar_2023(ps: &[StandardPeriod]) {
    let q1 = find(ps, 2023, FiscalPeriod::Q1);
    assert_val(q1, LineItem::Revenue, 300.0); // not 240 / 270
    assert_eq!(q1.start, Some(d("2023-01-01")));
    assert_eq!(q1.end, d("2023-03-31"));
    assert_val(find(ps, 2023, FiscalPeriod::Q4), LineItem::Revenue, 350.0); // 1250 - 900, not 410
    assert_val(find(ps, 2023, FiscalPeriod::FY), LineItem::Revenue, 1250.0);
}

#[test]
fn test_p2_when_september_to_december_change_with_3m_transition_on_a_10k_should_keep_calendar_quarters(
) {
    // Transition quarter Oct-Dec 2022 reported as a 3-month fact in the FY2023 10-K.
    let rows = calendar_2023(vec![
        Fx::annual(REV, "2021-10-01", "2022-09-30", 1000.0, "2022-11-15", "K22"),
        Fx::annual(REV, "2022-10-01", "2022-12-31", 240.0, "2024-02-15", "K23"),
    ]);
    let ps = run(&rows, &builtin(), "2024-06-30");
    assert_calendar_2023(&ps);
    assert_val(find(&ps, 2022, FiscalPeriod::FY), LineItem::Revenue, 1000.0);
    assert!(
        ps.iter().all(|p| p.end != d("2022-12-31")),
        "the conflicting transition quarter is not emitted: {:?}",
        keys(&ps)
    );
}

#[test]
fn test_p2_when_september_to_december_change_with_transition_on_a_10kt_should_keep_calendar_quarters(
) {
    let rows = calendar_2023(vec![
        Fx::annual(REV, "2021-10-01", "2022-09-30", 1000.0, "2022-11-15", "K22"),
        Fx::annual(REV, "2022-10-01", "2022-12-31", 240.0, "2023-03-01", "KT").form("10-KT"),
    ]);
    let ps = run(&rows, &builtin(), "2024-06-30");
    assert_calendar_2023(&ps);
    assert!(
        ps.iter().all(|p| p.end != d("2022-12-31")),
        "{:?}",
        keys(&ps)
    );
}

#[test]
fn test_p2_when_june_to_december_change_with_transition_quarter_on_a_10q_should_keep_calendar_quarters(
) {
    // Jul-Sep 2022 transition quarter filed on a 10-Q; the Jul-Dec 2022 transition year is a 10-KT.
    let rows = calendar_2023(vec![
        Fx::annual(REV, "2021-07-01", "2022-06-30", 1000.0, "2022-08-15", "K22"),
        Fx::quarter(
            REV,
            "Q1",
            "2022-07-01",
            "2022-09-30",
            270.0,
            "2022-11-05",
            "T1",
        ),
        Fx::annual(REV, "2022-07-01", "2022-12-31", 540.0, "2023-03-01", "KT").form("10-KT"),
    ]);
    let ps = run(&rows, &builtin(), "2024-06-30");
    assert_calendar_2023(&ps);
    assert_val(find(&ps, 2022, FiscalPeriod::FY), LineItem::Revenue, 1000.0);
    assert!(
        ps.iter().all(|p| p.end != d("2022-09-30")),
        "the conflicting transition quarter is not emitted: {:?}",
        keys(&ps)
    );
}

#[test]
fn test_p2_when_two_groups_for_one_key_are_within_35_days_should_still_merge() {
    // Revenue Q1 ends 03-31, cost of revenue Q1 ends 04-08: same (fiscal_year, quarter), 8 days apart.
    let rows = [
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            1000.0,
            "2024-02-15",
            "K",
        ),
        Fx::quarter(
            "test:revenue",
            "Q1",
            "2023-01-01",
            "2023-03-31",
            250.0,
            "2023-05-05",
            "Q1",
        ),
        Fx::quarter(
            "test:cost_of_revenue",
            "Q1",
            "2023-01-01",
            "2023-04-08",
            100.0,
            "2023-05-05",
            "Q1",
        ),
    ];
    let ps = run(&rows, &table(&[]), "2024-12-31");
    let q1 = find(&ps, 2023, FiscalPeriod::Q1);
    assert_val(q1, LineItem::Revenue, 250.0);
    assert_val(q1, LineItem::CostOfRevenue, 100.0);
}

#[test]
fn test_p2_when_extrapolated_group_is_the_only_one_for_its_key_should_be_kept() {
    // The drop rule applies only to CONFLICTS: with no competing group a quarter before the earliest FY stays.
    let rows = [
        Fx::annual(
            "test:revenue",
            "2024-09-29",
            "2025-09-27",
            400.0,
            "2025-10-31",
            "K-25",
        ),
        Fx::quarter(
            "test:revenue",
            "Q1",
            "2023-10-01",
            "2023-12-30",
            90.0,
            "2024-02-02",
            "Q1-24",
        ),
    ];
    let ps = run(&rows, &table(&[]), "2026-01-01");
    assert_val(find(&ps, 2024, FiscalPeriod::Q1), LineItem::Revenue, 90.0);
}

// ─── nit: exact precedence tie ───────────────────────────────────────────────

fn tie_rows(first_start: &str, second_start: &str, first_val: f64, second_val: f64) -> Vec<Fx> {
    vec![
        Fx::annual(
            "test:revenue",
            first_start,
            "2023-12-31",
            first_val,
            "2024-02-15",
            "K",
        ),
        Fx::annual(
            "test:revenue",
            second_start,
            "2023-12-31",
            second_val,
            "2024-02-15",
            "K",
        ),
        Fx::annual(
            "test:net_income",
            "2023-01-01",
            "2023-12-31",
            100.0,
            "2024-02-15",
            "K",
        ),
        Fx::annual(
            "test:cost_of_revenue",
            "2023-01-01",
            "2023-12-31",
            600.0,
            "2024-02-15",
            "K",
        ),
    ]
}

#[test]
fn test_tie_when_same_filing_reports_two_starts_should_take_the_canonical_start_in_either_file_order(
) {
    // Canonical start (most facts) is 2023-01-01 => 1000, not 990.
    let a = tie_rows("2023-01-01", "2023-01-02", 1000.0, 990.0);
    let mut b = a.clone();
    b.reverse();
    for rows in [a, b] {
        let ps = run(&rows, &table(&[]), "2024-12-31");
        assert_eq!(ps.len(), 1);
        assert_val(&ps[0], LineItem::Revenue, 1000.0);
        assert_eq!(ps[0].start, Some(d("2023-01-01")));
    }
}

#[test]
fn test_tie_when_canonical_start_is_prior_fy_end_plus_one_should_prefer_it_over_value_or_order() {
    // Prior FY ends 2023-01-01, so the canonical start is 2023-01-02 (990); 2023-01-01 (1000) loses the tie.
    let mut base = vec![Fx::annual(
        "test:revenue",
        "2022-01-02",
        "2023-01-01",
        900.0,
        "2023-02-15",
        "K22",
    )];
    base.extend(tie_rows("2023-01-01", "2023-01-02", 1000.0, 990.0));
    let mut rev = base.clone();
    rev.reverse();
    for rows in [base, rev] {
        let ps = run(&rows, &table(&[]), "2024-12-31");
        let fy23 = ps.iter().find(|p| p.end == d("2023-12-31")).unwrap();
        assert_val(fy23, LineItem::Revenue, 990.0);
        assert_eq!(fy23.start, Some(d("2023-01-02")));
    }
}

// ─── nit: sign mismatch between filings ──────────────────────────────────────

fn capex_rows(quarter: f64, fy: f64) -> Vec<Fx> {
    vec![
        Fx::quarter(
            "test:capex",
            "Q1",
            "2023-01-01",
            "2023-03-31",
            quarter,
            "2023-05-05",
            "Q1",
        ),
        Fx::quarter(
            "test:capex",
            "Q2",
            "2023-04-01",
            "2023-06-30",
            quarter,
            "2023-08-04",
            "Q2",
        ),
        Fx::quarter(
            "test:capex",
            "Q3",
            "2023-07-01",
            "2023-09-30",
            quarter,
            "2023-11-03",
            "Q3",
        ),
        Fx::annual(
            "test:capex",
            "2023-01-01",
            "2023-12-31",
            fy,
            "2024-02-15",
            "K",
        ),
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            1.0,
            "2024-02-15",
            "K",
        ),
    ]
}

fn q4_capex(rows: &[Fx]) -> f64 {
    let ps = run(rows, &table(&[]), "2024-12-31");
    let q4 = ps
        .iter()
        .find(|p| p.fiscal_period == FiscalPeriod::Q4)
        .expect("Q4");
    val(q4, LineItem::Capex).expect("Q4 capex")
}

#[test]
fn test_sign_when_10qs_report_negative_and_10k_positive_should_derive_q4_from_absolute_values() {
    assert!(
        (q4_capex(&capex_rows(-100.0, 400.0)) - 100.0).abs() < 1e-9,
        "not 700"
    );
    assert!((q4_capex(&capex_rows(100.0, -400.0)) - 100.0).abs() < 1e-9);
}

#[test]
fn test_sign_when_every_nonzero_quarter_has_the_opposite_sign_to_the_fy_and_plug_is_negative() {
    // |400| - 3*|-150| = -50: the plug is a genuine negative and stays negative.
    assert!((q4_capex(&capex_rows(-150.0, 400.0)) - (-50.0)).abs() < 1e-9);
}

#[test]
fn test_sign_when_quarters_do_not_all_oppose_the_total_should_keep_raw_subtraction() {
    // Round-2 case stays: -5, 0, 100 against FY 95 has a same-sign non-zero quarter => raw: 95 - 95 = 0.
    let rows = vec![
        Fx::quarter(
            "test:capex",
            "Q1",
            "2023-01-01",
            "2023-03-31",
            -5.0,
            "2023-05-05",
            "Q1",
        ),
        Fx::quarter(
            "test:capex",
            "Q2",
            "2023-04-01",
            "2023-06-30",
            0.0,
            "2023-08-04",
            "Q2",
        ),
        Fx::quarter(
            "test:capex",
            "Q3",
            "2023-07-01",
            "2023-09-30",
            100.0,
            "2023-11-03",
            "Q3",
        ),
        Fx::annual(
            "test:capex",
            "2023-01-01",
            "2023-12-31",
            95.0,
            "2024-02-15",
            "K",
        ),
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            1.0,
            "2024-02-15",
            "K",
        ),
    ];
    assert!(q4_capex(&rows).abs() < 1e-9);
}

#[test]
fn test_sign_when_builtin_capex_has_mixed_conventions_should_derive_q4_100() {
    let rows = vec![
        Fx::quarter(
            REV,
            "Q1",
            "2023-01-01",
            "2023-03-31",
            250.0,
            "2023-05-05",
            "Q1",
        ),
        Fx::quarter(
            CAPEX,
            "Q1",
            "2023-01-01",
            "2023-03-31",
            -100.0,
            "2023-05-05",
            "Q1",
        ),
        Fx::quarter(
            CAPEX,
            "Q2",
            "2023-04-01",
            "2023-06-30",
            -100.0,
            "2023-08-04",
            "Q2",
        ),
        Fx::quarter(
            CAPEX,
            "Q3",
            "2023-07-01",
            "2023-09-30",
            -100.0,
            "2023-11-03",
            "Q3",
        ),
        Fx::annual(CAPEX, "2023-01-01", "2023-12-31", 400.0, "2024-02-15", "K"),
    ];
    let ps = run(&rows, &builtin(), "2024-12-31");
    assert_val(find(&ps, 2023, FiscalPeriod::Q4), LineItem::Capex, 100.0);
}
