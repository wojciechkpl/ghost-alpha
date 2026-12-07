//! F1a round 3 (spec section 8, second review): behaviour observable through the existing public API.
//! The table API changes (`components` slots, `difference`) are in `fundamentals_components.rs`; the
//! point-in-time property is in `fundamentals_pit.rs`. Earlier headers still apply.
//!
//! Decisions pinned here:
//! - **N2** quarter position tolerance is 35 days: Kroger-like 16/12/12/12 and Costco-like 12/12/12/16
//!   week calendars, in 52- and 53-week years (53rd week in the last quarter), give Q1..Q4 and FY rows,
//!   correctly numbered, with year-to-date cash flow differenced into quarters.
//! - **N3** inside a start group the fact with the highest filing precedence (latest filed, amendment, accn)
//!   wins within the first alias that has any fact; the canonical start only breaks exact ties. A recast
//!   FY2023 (filed with a start one day earlier) therefore replaces the original once it is filed, for FY,
//!   quarters and for the totals inside a Q4 derivation.
//! - **N4** groups whose ENDS are within 7 days merge; quarter groups landing on the same
//!   (fiscal_year, quarter) merge too. Canonical end = the end with most facts, then the later. Durations
//!   and instants resolve across the merged ends. Exactly one row per (fiscal_year, fiscal_period).
//! - **N5** for DERIVED values of `positive_outflow` items: stored = raw * (-1 if the FY/YTD total input was
//!   reported negative, else +1). Reported values still use abs().
//! - **nits** derived Q4 and YTD quarters carry `provenance.components == [concept used]`; the emitted
//!   `start` is always a start that some fact uses (prior FY end + 1 day if some fact starts there, else
//!   the start with the most facts).

use chrono::{Datelike, Days, NaiveDate};
use ghost_alpha::data::edgar::parse_company_facts;
use ghost_alpha::fundamentals::{normalize, ConceptTable, FiscalPeriod, LineItem, StandardPeriod};
use std::collections::HashSet;
use support::*;

#[path = "fundamentals_support/mod.rs"]
mod support;

const AS_OF: &str = "2030-01-01";
const REV: &str = "us-gaap:Revenues";
const CFO: &str = "us-gaap:NetCashProvidedByUsedInOperatingActivities";

fn builtin() -> ConceptTable {
    ConceptTable::builtin()
}

fn first(ps: &[StandardPeriod], fp: FiscalPeriod) -> Option<&StandardPeriod> {
    ps.iter().find(|p| p.fiscal_period == fp)
}

fn rows_of(ps: &[StandardPeriod], fy: i32, fp: FiscalPeriod) -> Vec<&StandardPeriod> {
    ps.iter()
        .filter(|p| p.fiscal_year == fy && p.fiscal_period == fp)
        .collect()
}

fn one(ps: &[StandardPeriod], fy: i32, fp: FiscalPeriod) -> &StandardPeriod {
    let v = rows_of(ps, fy, fp);
    assert_eq!(v.len(), 1, "expected exactly one FY{fy} {fp:?} row");
    v[0]
}

fn assert_unique_rows(ps: &[StandardPeriod]) {
    let mut seen = HashSet::new();
    for p in ps {
        assert!(
            seen.insert((p.fiscal_year, p.fiscal_period)),
            "duplicate row for FY{} {:?}",
            p.fiscal_year,
            p.fiscal_period
        );
    }
}

fn ds(x: NaiveDate) -> String {
    x.to_string()
}

fn plus(x: NaiveDate, days: u64) -> NaiveDate {
    x.checked_add_days(Days::new(days)).unwrap()
}

fn fixture_json(name: &str) -> String {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/edgar")
            .join(name),
    )
    .unwrap()
}

// ─── N2 uneven quarter calendars ─────────────────────────────────────────────

/// One retail fiscal year from week lengths: 3-month revenue for Q1..Q3 (100 per week), year-to-date
/// cash flow (10 per week, Q1 is its own 3 months) and the FY totals. Returns rows and the FY end.
fn retail_year(start: &str, weeks: [u64; 4], tag: &str) -> (Vec<Fx>, NaiveDate) {
    let fy_start = NaiveDate::parse_from_str(start, "%Y-%m-%d").unwrap();
    let mut cur = fy_start;
    let mut ends = Vec::new();
    for w in weeks {
        let e = plus(cur, w * 7 - 1);
        ends.push((cur, e));
        cur = plus(e, 1);
    }
    let fy_end = ends[3].1;
    let total: u64 = weeks.iter().sum();
    let mut rows = Vec::new();
    for (i, (qs, qe)) in ends.iter().take(3).enumerate() {
        let fp = format!("Q{}", i + 1);
        let filed = ds(plus(*qe, 35));
        let accn = format!("{tag}-{fp}");
        rows.push(Fx::quarter(
            REV,
            &fp,
            &ds(*qs),
            &ds(*qe),
            100.0 * weeks[i] as f64,
            &filed,
            &accn,
        ));
        let ytd: u64 = weeks[..=i].iter().sum();
        rows.push(Fx::quarter(
            CFO,
            &fp,
            &ds(fy_start),
            &ds(*qe),
            10.0 * ytd as f64,
            &filed,
            &accn,
        ));
    }
    let filed = ds(plus(fy_end, 50));
    let accn = format!("{tag}-K");
    rows.push(Fx::annual(
        REV,
        &ds(fy_start),
        &ds(fy_end),
        100.0 * total as f64,
        &filed,
        &accn,
    ));
    rows.push(Fx::annual(
        CFO,
        &ds(fy_start),
        &ds(fy_end),
        10.0 * total as f64,
        &filed,
        &accn,
    ));
    (rows, fy_end)
}

fn label(end: NaiveDate) -> i32 {
    if end.month() == 1 && end.day() <= 7 {
        end.year() - 1
    } else {
        end.year()
    }
}

/// Assert Q1..Q4 and FY rows of one retail year.
fn assert_retail_year(ps: &[StandardPeriod], fy_end: NaiveDate, weeks: [u64; 4]) {
    let l = label(fy_end);
    let total: u64 = weeks.iter().sum();
    for (i, fp) in [
        FiscalPeriod::Q1,
        FiscalPeriod::Q2,
        FiscalPeriod::Q3,
        FiscalPeriod::Q4,
    ]
    .into_iter()
    .enumerate()
    {
        let p = one(ps, l, fp);
        assert_val(p, LineItem::Revenue, 100.0 * weeks[i] as f64);
        assert_val(p, LineItem::Cfo, 10.0 * weeks[i] as f64);
    }
    let fy = one(ps, l, FiscalPeriod::FY);
    assert_eq!(fy.end, fy_end);
    assert_val(fy, LineItem::Revenue, 100.0 * total as f64);
    assert_val(fy, LineItem::Cfo, 10.0 * total as f64);
}

fn check_calendar(first_start: &str, w1: [u64; 4], w2: [u64; 4]) {
    let (mut rows, end1) = retail_year(first_start, w1, "A");
    let start2 = ds(plus(end1, 1));
    let (rows2, end2) = retail_year(&start2, w2, "B");
    rows.extend(rows2);
    let ps = run(&rows, &builtin(), AS_OF);
    assert_unique_rows(&ps);
    assert_eq!(ps.len(), 10, "Q1..Q4 + FY for two years");
    assert_retail_year(&ps, end1, w1);
    assert_retail_year(&ps, end2, w2);
    let ends: Vec<_> = ps.iter().map(|p| p.end).collect();
    let mut sorted = ends.clone();
    sorted.sort();
    assert_eq!(ends, sorted);
}

#[test]
fn test_n2_when_kroger_like_16_12_12_12_calendar_in_52_and_53_week_years_should_number_all_quarters(
) {
    check_calendar("2022-01-30", [16, 12, 12, 12], [16, 12, 12, 13]);
}

#[test]
fn test_n2_when_costco_like_12_12_12_16_calendar_in_52_and_53_week_years_should_number_all_quarters(
) {
    check_calendar("2021-08-30", [12, 12, 12, 16], [12, 12, 12, 17]);
}

#[test]
fn test_n2_when_53_week_year_comes_first_should_number_all_quarters() {
    check_calendar("2022-01-30", [16, 12, 12, 13], [16, 12, 12, 12]);
    check_calendar("2021-08-30", [12, 12, 12, 17], [12, 12, 12, 16]);
}

#[test]
fn test_n2_when_only_the_first_quarters_of_a_kroger_like_year_are_filed_should_still_number_them() {
    // No FY yet: Q1 (16 weeks) and Q2 (12 weeks) of FY B continue the sequence after FY A.
    let (mut rows, end1) = retail_year("2022-01-30", [16, 12, 12, 12], "A");
    let start2 = ds(plus(end1, 1));
    let (rows2, end2) = retail_year(&start2, [16, 12, 12, 12], "B");
    rows.extend(rows2.into_iter().filter(|r| r.fp != "FY"));
    let ps = run(&rows, &builtin(), AS_OF);
    let l = label(end2);
    assert_val(
        one(&ps, l, FiscalPeriod::Q1),
        LineItem::Revenue,
        100.0 * 16.0,
    );
    assert_val(one(&ps, l, FiscalPeriod::Q2), LineItem::Revenue, 1200.0);
    assert_val(one(&ps, l, FiscalPeriod::Q3), LineItem::Revenue, 1200.0);
}

// ─── N3 latest filing wins inside a start group ──────────────────────────────

fn recast_rows() -> Vec<Fx> {
    vec![
        Fx::annual(
            "test:revenue",
            "2022-01-01",
            "2022-12-31",
            900.0,
            "2023-02-10",
            "K22",
        ),
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            1000.0,
            "2024-02-10",
            "K23",
        ),
        // FY2024 10-K recasts FY2023 (discontinued operations) under a start one day earlier.
        Fx::annual(
            "test:revenue",
            "2022-12-31",
            "2023-12-31",
            800.0,
            "2025-02-10",
            "K24",
        ),
        Fx::annual(
            "test:revenue",
            "2024-01-01",
            "2024-12-31",
            850.0,
            "2025-02-10",
            "K24",
        ),
    ]
}

#[test]
fn test_n3_when_fy_is_recast_under_a_start_one_day_earlier_should_use_the_recast_once_filed() {
    let t = table(&[]);
    let after = run(&recast_rows(), &t, "2025-06-30");
    let fy = one(&after, 2023, FiscalPeriod::FY);
    assert_val(fy, LineItem::Revenue, 800.0);
    let pr = &fy.items[&LineItem::Revenue].provenance;
    assert_eq!(pr.accn.as_deref(), Some("K24"));
    assert_eq!(pr.filed, Some(d("2025-02-10")));
    assert_eq!(
        fy.start,
        Some(d("2023-01-01")),
        "canonical start = prior FY end + 1; it only breaks ties"
    );
    assert_unique_rows(&after);

    let before = run(&recast_rows(), &t, "2025-02-09");
    assert_val(
        one(&before, 2023, FiscalPeriod::FY),
        LineItem::Revenue,
        1000.0,
    );
    let on = run(&recast_rows(), &t, "2025-02-10");
    assert_val(one(&on, 2023, FiscalPeriod::FY), LineItem::Revenue, 800.0);
}

#[test]
fn test_n3_when_a_quarter_is_recast_under_a_shifted_start_should_use_the_recast_once_filed() {
    let mut rows = recast_rows();
    rows.push(Fx::quarter(
        "test:revenue",
        "Q2",
        "2023-04-01",
        "2023-06-30",
        250.0,
        "2023-08-04",
        "Q2-23",
    ));
    rows.push(Fx::quarter(
        "test:revenue",
        "Q2",
        "2023-04-03",
        "2023-06-30",
        240.0,
        "2024-08-03",
        "Q2-24",
    ));
    let t = table(&[]);
    let after = run(&rows, &t, "2025-06-30");
    assert_val(
        one(&after, 2023, FiscalPeriod::Q2),
        LineItem::Revenue,
        240.0,
    );
    let before = run(&rows, &t, "2024-08-02");
    assert_val(
        one(&before, 2023, FiscalPeriod::Q2),
        LineItem::Revenue,
        250.0,
    );
}

#[test]
fn test_n3_when_fy_total_in_a_q4_derivation_is_recast_should_use_the_recast_total() {
    let mut rows = recast_rows();
    for (fp, s, e, f, a) in [
        ("Q1", "2023-01-01", "2023-03-31", "2023-05-05", "Q1-23"),
        ("Q2", "2023-04-01", "2023-06-30", "2023-08-04", "Q2-23"),
        ("Q3", "2023-07-01", "2023-09-30", "2023-11-03", "Q3-23"),
    ] {
        rows.push(Fx::quarter("test:revenue", fp, s, e, 250.0, f, a));
    }
    let t = table(&[]);
    let after = run(&rows, &t, "2025-06-30");
    let q4 = one(&after, 2023, FiscalPeriod::Q4);
    assert_val(q4, LineItem::Revenue, 50.0); // 800 - 750
    assert_eq!(
        q4.items[&LineItem::Revenue].provenance.filed,
        Some(d("2025-02-10"))
    );
    let before = run(&rows, &t, "2025-02-09");
    assert_val(
        one(&before, 2023, FiscalPeriod::Q4),
        LineItem::Revenue,
        250.0,
    );
}

// ─── N4 merging ends ─────────────────────────────────────────────────────────

#[test]
fn test_n4_when_revenue_and_cost_ends_differ_by_a_day_should_yield_one_fy_row_with_gross_profit() {
    let rows = [
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-30",
            1000.0,
            "2024-02-15",
            "K-23",
        ),
        Fx::annual(
            "test:cost_of_revenue",
            "2023-01-01",
            "2023-12-31",
            600.0,
            "2024-02-15",
            "K-23",
        ),
    ];
    let ps = run(&rows, &table(&[]), "2024-12-31");
    assert_eq!(
        ps.len(),
        1,
        "{:?}",
        ps.iter().map(|p| p.end).collect::<Vec<_>>()
    );
    assert_val(&ps[0], LineItem::Revenue, 1000.0);
    assert_val(&ps[0], LineItem::CostOfRevenue, 600.0);
    assert_val(&ps[0], LineItem::GrossProfit, 400.0);
    assert_eq!(
        ps[0].end,
        d("2023-12-31"),
        "one fact each: the later end wins the tie"
    );
}

#[test]
fn test_n4_when_most_facts_sit_on_the_earlier_end_should_use_it_and_resolve_instants_across_ends() {
    let rows = [
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-30",
            1000.0,
            "2024-02-15",
            "K-23",
        ),
        Fx::annual(
            "test:net_income",
            "2023-01-01",
            "2023-12-30",
            100.0,
            "2024-02-15",
            "K-23",
        ),
        Fx::annual(
            "test:cost_of_revenue",
            "2023-01-01",
            "2023-12-31",
            600.0,
            "2024-02-15",
            "K-23",
        ),
        // Balance sheet dated the 31st, equity the 30th: both resolve into the merged row.
        Fx::instant(
            "test:total_assets",
            "2023-12-31",
            500.0,
            "10-K",
            "2024-02-15",
            "K-23",
        ),
        Fx::instant(
            "test:total_equity",
            "2023-12-30",
            200.0,
            "10-K",
            "2024-02-15",
            "K-23",
        ),
    ];
    let ps = run(&rows, &table(&[]), "2024-12-31");
    assert_eq!(ps.len(), 1);
    assert_eq!(ps[0].end, d("2023-12-30"));
    assert_val(&ps[0], LineItem::GrossProfit, 400.0);
    assert_val(&ps[0], LineItem::TotalAssets, 500.0);
    assert_val(&ps[0], LineItem::TotalEquity, 200.0);
    assert_val(&ps[0], LineItem::TotalLiabilities, 300.0);
}

#[test]
fn test_n4_when_ytd_span_ends_a_day_after_the_quarter_should_not_create_a_second_q2_row() {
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
            "2023-01-01",
            "2023-03-31",
            100.0,
            "2023-05-05",
            "Q1",
        ),
        // 6-month year-to-date ends one day after the 3-month quarter.
        Fx::quarter(
            CFO,
            "Q2",
            "2023-01-01",
            "2023-07-01",
            210.0,
            "2023-08-04",
            "Q2",
        ),
        Fx::annual(REV, "2023-01-01", "2023-12-31", 1000.0, "2024-02-15", "K"),
    ];
    let ps = run(&rows, &builtin(), "2024-06-30");
    assert_unique_rows(&ps);
    let q2 = one(&ps, 2023, FiscalPeriod::Q2);
    assert_val(q2, LineItem::Revenue, 250.0);
    assert_val(q2, LineItem::Cfo, 110.0);
}

#[test]
fn test_n4_when_realistic_fixture_should_have_one_row_per_fiscal_year_and_period() {
    let facts = parse_company_facts(&fixture_json("companyfacts_realistic.json")).unwrap();
    let ps = normalize(&facts, &builtin(), d(AS_OF));
    assert_unique_rows(&ps);
    // Q1 2023 ends 03-31 (revenue) and 04-08 (cost of revenue, 52/53-week style dates): one merged row.
    let q1 = one(&ps, 2023, FiscalPeriod::Q1);
    assert_eq!(q1.end, d("2023-03-31"), "most facts sit on the 31st");
    assert_val(q1, LineItem::Revenue, 280.0);
    assert_val(q1, LineItem::CostOfRevenue, 100.0);
    let q2 = one(&ps, 2023, FiscalPeriod::Q2);
    assert_eq!(q2.end, d("2023-06-30"));
    assert_val(q2, LineItem::Revenue, 300.0);
    assert_val(q2, LineItem::CostOfRevenue, 110.0);
    assert_eq!(rows_of(&ps, 2023, FiscalPeriod::FY).len(), 1);
}

// ─── N5 sign of derived outflow values ───────────────────────────────────────

fn q4_of(alias: &str, q: [f64; 3], fy: f64) -> StandardPeriod {
    let mut rows = vec![
        Fx::quarter(
            alias,
            "Q1",
            "2023-01-01",
            "2023-03-31",
            q[0],
            "2023-05-05",
            "Q1",
        ),
        Fx::quarter(
            alias,
            "Q2",
            "2023-04-01",
            "2023-06-30",
            q[1],
            "2023-08-04",
            "Q2",
        ),
        Fx::quarter(
            alias,
            "Q3",
            "2023-07-01",
            "2023-09-30",
            q[2],
            "2023-11-03",
            "Q3",
        ),
        Fx::annual(alias, "2023-01-01", "2023-12-31", fy, "2024-02-15", "K"),
    ];
    rows.push(Fx::annual(
        "test:revenue",
        "2023-01-01",
        "2023-12-31",
        1.0,
        "2024-02-15",
        "K",
    ));
    let ps = run(&rows, &table(&[]), "2024-12-31");
    first(&ps, FiscalPeriod::Q4).unwrap().clone()
}

#[test]
fn test_n5_when_capex_quarters_100_each_and_fy_250_should_store_q4_as_minus_50() {
    let q4 = q4_of("test:capex", [100.0, 100.0, 100.0], 250.0);
    assert_val(&q4, LineItem::Capex, -50.0);
}

#[test]
fn test_n5_when_totals_reported_negative_should_flip_the_raw_plug() {
    // Quarters -100 each, FY -250: raw plug = -250 - (-300) = +50, total negative => stored -50.
    // (Stored quarters are 100 each, FY 250, so a genuine plug of -50 keeps the quarters summing to the FY.)
    let q4 = q4_of("test:capex", [-100.0, -100.0, -100.0], -250.0);
    assert_val(&q4, LineItem::Capex, -50.0);
    // Consistent case: FY -400 => raw -100 => stored +100.
    let ok = q4_of("test:capex", [-100.0, -100.0, -100.0], -400.0);
    assert_val(&ok, LineItem::Capex, 100.0);
}

#[test]
fn test_n5_when_quarters_and_q4_are_stored_should_sum_to_the_fy_for_outflow_items() {
    let ps_rows = {
        let mut rows = Vec::new();
        for (fp, s, e, f) in [
            ("Q1", "2023-01-01", "2023-03-31", "2023-05-05"),
            ("Q2", "2023-04-01", "2023-06-30", "2023-08-04"),
            ("Q3", "2023-07-01", "2023-09-30", "2023-11-03"),
        ] {
            rows.push(Fx::quarter("test:buybacks", fp, s, e, 100.0, f, fp));
        }
        rows.push(Fx::annual(
            "test:buybacks",
            "2023-01-01",
            "2023-12-31",
            250.0,
            "2024-02-15",
            "K",
        ));
        rows
    };
    let ps = run(&ps_rows, &table(&[]), "2024-12-31");
    let sum: f64 = ps
        .iter()
        .filter(|p| p.fiscal_period != FiscalPeriod::FY)
        .map(|p| p.items[&LineItem::Buybacks].value)
        .sum();
    assert!((sum - 250.0).abs() < 1e-9, "quarters sum to the FY: {sum}");
}

fn ytd_q2(q1: f64, six_months: f64) -> StandardPeriod {
    let rows = [
        Fx::quarter(
            "test:revenue",
            "Q1",
            "2023-01-01",
            "2023-03-31",
            1.0,
            "2023-05-05",
            "Q1",
        ),
        Fx::quarter(
            "test:revenue",
            "Q2",
            "2023-04-01",
            "2023-06-30",
            1.0,
            "2023-08-04",
            "Q2",
        ),
        Fx::quarter(
            "test:capex",
            "Q1",
            "2023-01-01",
            "2023-03-31",
            q1,
            "2023-05-05",
            "Q1",
        ),
        Fx::quarter(
            "test:capex",
            "Q2",
            "2023-01-01",
            "2023-06-30",
            six_months,
            "2023-08-04",
            "Q2",
        ),
    ];
    let ps = run(&rows, &table(&[]), "2024-12-31");
    one(&ps, 2023, FiscalPeriod::Q2).clone()
}

#[test]
fn test_n5_when_ytd_derived_outflow_plug_is_negative_should_follow_the_same_rule() {
    assert_val(&ytd_q2(100.0, 250.0), LineItem::Capex, 150.0);
    assert_val(&ytd_q2(100.0, 80.0), LineItem::Capex, -20.0);
    // Reported negative: Q1 -100, 6M -80 => raw +20, total negative => stored -20.
    assert_val(&ytd_q2(-100.0, -80.0), LineItem::Capex, -20.0);
    // Reported negative and consistent: Q1 -100, 6M -250 => raw -150 => stored +150.
    assert_val(&ytd_q2(-100.0, -250.0), LineItem::Capex, 150.0);
}

#[test]
fn test_n5_when_reported_outflow_value_is_negative_should_still_use_abs() {
    let rows = [Fx::annual(
        "test:capex",
        "2023-01-01",
        "2023-12-31",
        -400.0,
        "2024-02-15",
        "K",
    )];
    assert_val(
        &run(&rows, &table(&[]), "2024-12-31")[0],
        LineItem::Capex,
        400.0,
    );
}

// ─── nits ────────────────────────────────────────────────────────────────────

#[test]
fn test_nit_when_q4_is_derived_should_name_the_concept_used_in_components() {
    let q4 = q4_of("test:revenue", [100.0, 110.0, 120.0], 500.0);
    let pr = &q4.items[&LineItem::Revenue].provenance;
    assert_eq!(pr.components, vec!["test:revenue"]);
    assert_eq!(pr.derived_from, vec![LineItem::Revenue]);
    assert!(pr.concept.is_none());
}

#[test]
fn test_nit_when_ytd_quarter_is_derived_should_name_the_concept_used_in_components() {
    let q2 = ytd_q2(100.0, 250.0);
    let pr = &q2.items[&LineItem::Capex].provenance;
    assert_eq!(pr.components, vec!["test:capex"]);
    assert!(pr.concept.is_none() && pr.form.is_none() && pr.accn.is_none());
    // A reported 3-month value has no components.
    let reported = &run(
        &[Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            1.0,
            "2024-02-15",
            "K",
        )],
        &table(&[]),
        "2024-12-31",
    )[0];
    assert!(reported.items[&LineItem::Revenue]
        .provenance
        .components
        .is_empty());
}

#[test]
fn test_nit_when_realistic_fixture_should_emit_a_start_that_some_fact_uses() {
    let json = fixture_json("companyfacts_realistic.json");
    let used: HashSet<String> = json
        .lines()
        .filter(|l| l.trim_start().starts_with("\"start\""))
        .map(|l| l.split('"').nth(3).unwrap().to_string())
        .collect();
    assert!(used.contains("2022-01-01") && used.contains("2021-12-25"));
    let ps = normalize(&parse_company_facts(&json).unwrap(), &builtin(), d(AS_OF));
    for p in ps.iter().filter(|p| p.fiscal_period == FiscalPeriod::FY) {
        let s = p.start.expect("FY rows have a start").to_string();
        assert!(
            used.contains(&s),
            "FY{} start {s} is used by no fact",
            p.fiscal_year
        );
    }
    // FY2022: the prior FY ends 2021-12-25 (so +1 = 2021-12-26, used by no fact); the start with most facts wins.
    assert_eq!(
        one(&ps, 2022, FiscalPeriod::FY).start,
        Some(d("2022-01-01"))
    );
}

#[test]
fn test_nit_when_prior_fy_end_plus_one_has_no_fact_should_use_the_start_with_most_facts() {
    let rows = [
        Fx::annual(
            "test:revenue",
            "2022-01-01",
            "2022-12-30",
            900.0,
            "2023-02-15",
            "K-22",
        ),
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            1000.0,
            "2024-02-15",
            "K-23",
        ),
        Fx::annual(
            "test:net_income",
            "2023-01-01",
            "2023-12-31",
            100.0,
            "2024-02-15",
            "K-23",
        ),
        Fx::annual(
            "test:cost_of_revenue",
            "2023-01-02",
            "2023-12-31",
            600.0,
            "2024-02-15",
            "K-23",
        ),
    ];
    let ps = run(&rows, &table(&[]), "2024-12-31");
    let fy23 = one(&ps, 2023, FiscalPeriod::FY);
    assert_eq!(fy23.start, Some(d("2023-01-01")));
    assert_val(fy23, LineItem::GrossProfit, 400.0);
}
