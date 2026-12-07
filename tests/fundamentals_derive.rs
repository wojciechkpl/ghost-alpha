//! F1a concept normalizer: derivations (gross profit, total liabilities, Q4) and period ordering.
//! See `fundamentals_table.rs` / `fundamentals_normalize.rs` headers for the API and the resolved ambiguities.
//!
//! Spec: GhostAlpha_F1_Concept_Normalizer_Spec_2026-12-07.md section 2.3 rules 4 and 5.
//!
//! Pinned here:
//! - A derived value has `provenance.concept/form/filed/accn == None` and `derived_from` listing its inputs:
//!   gross_profit -> {Revenue, CostOfRevenue}; total_liabilities -> {TotalAssets, TotalEquity};
//!   a Q4 duration item -> `[that same item]` (FY minus Q1..Q3 of the same item). Order inside
//!   `derived_from` is not pinned.
//! - Derivations fill gaps only: a reported value (any provenance) always wins.
//! - A derivation needs all inputs; if one is absent the result is absent (never 0).
//! - Q4 for a duration item exists iff FY and Q1, Q2, Q3 of THAT item all resolve, and Q1..Q3 lie within the
//!   FY's own span (same fiscal year). Subtraction uses RAW reported values; the sign rule is applied to the result (round 2, R8).
//! - Q4 is never derived for instants nor for `eps_diluted` / `shares_diluted_weighted`.
//! - Q4 instants are the FY-end instants: when a Q4 period is emitted its balance items equal the FY's
//!   (resolved normally, `derived_from` empty).
//! - Whether a Q4 `StandardPeriod` is emitted when no item can be derived is NOT pinned: tests only
//!   assert that a Q4 period never carries an item that could not be derived. The Q4 `start` is not pinned.
//! - For calendar-year filers the Q4 `fiscal_year` equals the FY label.

use ghost_alpha::fundamentals::{FiscalPeriod, LineItem, StandardPeriod};
use support::*;

#[path = "fundamentals_support/mod.rs"]
mod support;

const AS_OF: &str = "2024-12-31";

/// Calendar-2023 quarterly+annual rows for one alias: Q1..Q3 from 10-Qs, FY from the 10-K.
fn cal_2023(alias: &str, q: [f64; 3], fy: f64) -> Vec<Fx> {
    vec![
        Fx::quarter(
            alias,
            "Q1",
            "2023-01-01",
            "2023-03-31",
            q[0],
            "2023-05-05",
            "Q1-23",
        ),
        Fx::quarter(
            alias,
            "Q2",
            "2023-04-01",
            "2023-06-30",
            q[1],
            "2023-08-04",
            "Q2-23",
        ),
        Fx::quarter(
            alias,
            "Q3",
            "2023-07-01",
            "2023-09-30",
            q[2],
            "2023-11-03",
            "Q3-23",
        ),
        Fx::annual(alias, "2023-01-01", "2023-12-31", fy, "2024-02-15", "K-23"),
    ]
}

fn period(ps: &[StandardPeriod], fp: FiscalPeriod) -> Option<&StandardPeriod> {
    ps.iter().find(|p| p.fiscal_period == fp)
}

fn derived_inputs(p: &StandardPeriod, item: LineItem) -> Vec<LineItem> {
    let mut v = p.items[&item].provenance.derived_from.clone();
    v.sort();
    v
}

fn assert_is_derived(p: &StandardPeriod, item: LineItem) {
    let pr = &p.items[&item].provenance;
    assert!(
        pr.concept.is_none(),
        "{item:?}: derived values have no concept"
    );
    // Round 2, R9: a derived value carries `filed = max(filed of inputs)`; form and accn stay None.
    assert!(pr.form.is_none() && pr.accn.is_none(), "{item:?}: {pr:?}");
    assert!(
        pr.filed.is_some(),
        "{item:?}: derived values carry a filed date: {pr:?}"
    );
    assert!(!pr.derived_from.is_empty(), "{item:?} must list its inputs");
}

// ─── Gross profit ────────────────────────────────────────────────────────────

fn fy_rows(extra: &[(&str, f64)]) -> Vec<Fx> {
    extra
        .iter()
        .map(|(a, v)| Fx::annual(a, "2023-01-01", "2023-12-31", *v, "2024-02-15", "K-23"))
        .collect()
}

#[test]
fn test_derive_when_gross_profit_missing_should_be_revenue_minus_cost_with_inputs_recorded() {
    let rows = fy_rows(&[("test:revenue", 1000.0), ("test:cost_of_revenue", 600.0)]);
    let p = &run(&rows, &table(&[]), AS_OF)[0];
    assert_val(p, LineItem::GrossProfit, 400.0);
    assert_is_derived(p, LineItem::GrossProfit);
    let mut want = vec![LineItem::Revenue, LineItem::CostOfRevenue];
    want.sort();
    assert_eq!(derived_inputs(p, LineItem::GrossProfit), want);
    // Inputs keep their reported provenance.
    assert_eq!(
        p.items[&LineItem::Revenue].provenance.accn.as_deref(),
        Some("K-23")
    );
}

#[test]
fn test_derive_when_gross_profit_reported_should_beat_the_derived_value() {
    let rows = fy_rows(&[
        ("test:revenue", 1000.0),
        ("test:cost_of_revenue", 600.0),
        ("test:gross_profit", 410.0),
    ]);
    let p = &run(&rows, &table(&[]), AS_OF)[0];
    assert_val(p, LineItem::GrossProfit, 410.0);
    let pr = &p.items[&LineItem::GrossProfit].provenance;
    assert_eq!(pr.concept.as_deref(), Some("test:gross_profit"));
    assert!(pr.derived_from.is_empty());
}

#[test]
fn test_derive_when_an_input_of_gross_profit_missing_should_leave_it_none() {
    for rows in [
        fy_rows(&[("test:revenue", 1000.0)]),
        fy_rows(&[("test:cost_of_revenue", 600.0), ("test:net_income", 5.0)]),
    ] {
        let p = &run(&rows, &table(&[]), AS_OF)[0];
        assert!(val(p, LineItem::GrossProfit).is_none());
    }
}

#[test]
fn test_derive_when_gross_profit_is_negative_should_keep_the_negative_value() {
    let rows = fy_rows(&[("test:revenue", 100.0), ("test:cost_of_revenue", 130.0)]);
    let p = &run(&rows, &table(&[]), AS_OF)[0];
    assert_val(p, LineItem::GrossProfit, -30.0);
}

// ─── Total liabilities ───────────────────────────────────────────────────────

#[test]
fn test_derive_when_total_liabilities_missing_should_be_assets_minus_equity() {
    let mut rows = fy_rows(&[("test:revenue", 1.0)]);
    rows.push(Fx::instant(
        "test:total_assets",
        "2023-12-31",
        5000.0,
        "10-K",
        "2024-02-15",
        "K-23",
    ));
    rows.push(Fx::instant(
        "test:total_equity",
        "2023-12-31",
        1800.0,
        "10-K",
        "2024-02-15",
        "K-23",
    ));
    let p = &run(&rows, &table(&[]), AS_OF)[0];
    assert_val(p, LineItem::TotalLiabilities, 3200.0);
    assert_is_derived(p, LineItem::TotalLiabilities);
    let mut want = vec![LineItem::TotalAssets, LineItem::TotalEquity];
    want.sort();
    assert_eq!(derived_inputs(p, LineItem::TotalLiabilities), want);
}

#[test]
fn test_derive_when_total_liabilities_reported_should_beat_the_derived_value() {
    let mut rows = fy_rows(&[("test:revenue", 1.0)]);
    rows.push(Fx::instant(
        "test:total_assets",
        "2023-12-31",
        5000.0,
        "10-K",
        "2024-02-15",
        "K-23",
    ));
    rows.push(Fx::instant(
        "test:total_equity",
        "2023-12-31",
        1800.0,
        "10-K",
        "2024-02-15",
        "K-23",
    ));
    rows.push(Fx::instant(
        "test:total_liabilities",
        "2023-12-31",
        3150.0,
        "10-K",
        "2024-02-15",
        "K-23",
    ));
    let p = &run(&rows, &table(&[]), AS_OF)[0];
    assert_val(p, LineItem::TotalLiabilities, 3150.0);
    assert!(p.items[&LineItem::TotalLiabilities]
        .provenance
        .derived_from
        .is_empty());
}

#[test]
fn test_derive_when_equity_missing_should_not_derive_total_liabilities() {
    let mut rows = fy_rows(&[("test:revenue", 1.0)]);
    rows.push(Fx::instant(
        "test:total_assets",
        "2023-12-31",
        5000.0,
        "10-K",
        "2024-02-15",
        "K-23",
    ));
    let p = &run(&rows, &table(&[]), AS_OF)[0];
    assert!(val(p, LineItem::TotalLiabilities).is_none());
}

#[test]
fn test_derive_when_equity_is_negative_should_add_it_to_liabilities() {
    let mut rows = fy_rows(&[("test:revenue", 1.0)]);
    rows.push(Fx::instant(
        "test:total_assets",
        "2023-12-31",
        500.0,
        "10-K",
        "2024-02-15",
        "K-23",
    ));
    rows.push(Fx::instant(
        "test:total_equity",
        "2023-12-31",
        -100.0,
        "10-K",
        "2024-02-15",
        "K-23",
    ));
    let p = &run(&rows, &table(&[]), AS_OF)[0];
    assert_val(p, LineItem::TotalLiabilities, 600.0);
}

// ─── Q4 ──────────────────────────────────────────────────────────────────────

#[test]
fn test_derive_when_three_quarters_and_fy_present_should_derive_q4_as_fy_minus_quarters() {
    let rows = cal_2023("test:revenue", [100.0, 110.0, 120.0], 500.0);
    let ps = run(&rows, &table(&[]), AS_OF);
    let q4 = period(&ps, FiscalPeriod::Q4).expect("Q4 period");
    assert_eq!((q4.fiscal_year, q4.end), (2023, d("2023-12-31")));
    assert_val(q4, LineItem::Revenue, 170.0);
    assert_is_derived(q4, LineItem::Revenue);
    assert_eq!(
        derived_inputs(q4, LineItem::Revenue),
        vec![LineItem::Revenue]
    );
    // The FY and quarters keep their reported values.
    assert_val(
        period(&ps, FiscalPeriod::FY).unwrap(),
        LineItem::Revenue,
        500.0,
    );
    assert_val(
        period(&ps, FiscalPeriod::Q1).unwrap(),
        LineItem::Revenue,
        100.0,
    );
}

#[test]
fn test_derive_when_q4_of_net_loss_should_keep_sign_arithmetic() {
    let rows = cal_2023("test:net_income", [-10.0, 5.0, -20.0], -40.0);
    let ps = run(&rows, &table(&[]), AS_OF);
    assert_val(
        period(&ps, FiscalPeriod::Q4).unwrap(),
        LineItem::NetIncome,
        -15.0,
    );
}

#[test]
fn test_derive_when_periods_returned_should_order_by_end_then_q4_before_fy() {
    let rows = cal_2023("test:revenue", [100.0, 110.0, 120.0], 500.0);
    let ps = run(&rows, &table(&[]), AS_OF);
    let got: Vec<(String, FiscalPeriod)> = ps
        .iter()
        .map(|p| (p.end.to_string(), p.fiscal_period))
        .collect();
    assert_eq!(
        got,
        vec![
            ("2023-03-31".to_string(), FiscalPeriod::Q1),
            ("2023-06-30".to_string(), FiscalPeriod::Q2),
            ("2023-09-30".to_string(), FiscalPeriod::Q3),
            ("2023-12-31".to_string(), FiscalPeriod::Q4),
            ("2023-12-31".to_string(), FiscalPeriod::FY),
        ]
    );
}

#[test]
fn test_derive_when_quarter_missing_for_one_item_should_derive_q4_only_for_complete_items() {
    // Revenue lacks Q2; net_income is complete. Q2 still exists as a period (net_income reported there).
    let mut rows = cal_2023("test:revenue", [100.0, 110.0, 120.0], 500.0);
    rows.retain(|r| !(r.fp == "Q2" && r.alias == "test:revenue"));
    rows.extend(cal_2023("test:net_income", [10.0, 11.0, 12.0], 50.0));
    let ps = run(&rows, &table(&[]), AS_OF);
    let q4 = period(&ps, FiscalPeriod::Q4).expect("Q4 exists because net_income is derivable");
    assert!(
        val(q4, LineItem::Revenue).is_none(),
        "no Q4 revenue without Q2 revenue"
    );
    assert_val(q4, LineItem::NetIncome, 17.0);
}

#[test]
fn test_derive_when_a_quarter_filing_is_absent_should_not_derive_q4() {
    let mut rows = cal_2023("test:revenue", [100.0, 110.0, 120.0], 500.0);
    rows.retain(|r| r.fp != "Q2");
    let ps = run(&rows, &table(&[]), AS_OF);
    assert!(period(&ps, FiscalPeriod::Q2).is_none());
    assert!(
        ps.iter()
            .filter(|p| p.fiscal_period == FiscalPeriod::Q4)
            .all(|p| !p.items.contains_key(&LineItem::Revenue)),
        "Q4 revenue must not be derived from two quarters"
    );
    assert_val(
        period(&ps, FiscalPeriod::FY).unwrap(),
        LineItem::Revenue,
        500.0,
    );
}

#[test]
fn test_derive_when_quarters_belong_to_different_fiscal_years_should_not_derive_q4() {
    // FY2023 plus Q1, Q2 of 2023 but the "Q3" is September 2022: not the same fiscal year.
    let rows = vec![
        Fx::quarter(
            "test:revenue",
            "Q1",
            "2023-01-01",
            "2023-03-31",
            100.0,
            "2023-05-05",
            "Q1-23",
        ),
        Fx::quarter(
            "test:revenue",
            "Q2",
            "2023-04-01",
            "2023-06-30",
            110.0,
            "2023-08-04",
            "Q2-23",
        ),
        Fx::quarter(
            "test:revenue",
            "Q3",
            "2022-07-01",
            "2022-09-30",
            90.0,
            "2022-11-03",
            "Q3-22",
        ),
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            500.0,
            "2024-02-15",
            "K-23",
        ),
    ];
    let ps = run(&rows, &table(&[]), AS_OF);
    assert!(ps
        .iter()
        .filter(|p| p.fiscal_period == FiscalPeriod::Q4)
        .all(|p| !p.items.contains_key(&LineItem::Revenue)));
}

#[test]
fn test_derive_when_fy_not_yet_filed_should_return_quarters_without_q4() {
    let rows = cal_2023("test:revenue", [100.0, 110.0, 120.0], 500.0);
    // 10-K is filed 2024-02-15; as_of is the day before.
    let ps = run(&rows, &table(&[]), "2024-02-14");
    let fps: Vec<FiscalPeriod> = ps.iter().map(|p| p.fiscal_period).collect();
    assert_eq!(
        fps,
        vec![FiscalPeriod::Q1, FiscalPeriod::Q2, FiscalPeriod::Q3]
    );
}

#[test]
fn test_derive_when_q4_of_outflow_items_should_subtract_raw_values_then_apply_sign() {
    // Round 2, R8: subtraction uses raw reported values, the sign rule comes after. Everything reported
    // negative (cash out): raw Q4 = -400 - (-300) = -100, stored as 100.
    let mut rows = vec![
        Fx::quarter(
            "test:capex",
            "Q1",
            "2023-01-01",
            "2023-03-31",
            -100.0,
            "2023-05-05",
            "Q1-23",
        ),
        Fx::quarter(
            "test:capex",
            "Q2",
            "2023-04-01",
            "2023-06-30",
            -100.0,
            "2023-08-04",
            "Q2-23",
        ),
        Fx::quarter(
            "test:capex",
            "Q3",
            "2023-07-01",
            "2023-09-30",
            -100.0,
            "2023-11-03",
            "Q3-23",
        ),
        Fx::annual(
            "test:capex",
            "2023-01-01",
            "2023-12-31",
            -400.0,
            "2024-02-15",
            "K-23",
        ),
    ];
    rows.extend(cal_2023("test:revenue", [1.0, 1.0, 1.0], 4.0));
    let ps = run(&rows, &table(&[]), AS_OF);
    let q4 = period(&ps, FiscalPeriod::Q4).unwrap();
    assert_val(q4, LineItem::Capex, 100.0);
    assert_val(
        period(&ps, FiscalPeriod::Q1).unwrap(),
        LineItem::Capex,
        100.0,
    );
}

#[test]
fn test_derive_when_eps_and_share_counts_have_all_inputs_should_not_derive_q4() {
    let mut rows = cal_2023("test:revenue", [1.0, 1.0, 1.0], 4.0);
    for (alias, unit) in [
        ("test:eps_diluted", "USD/shares"),
        ("test:shares_diluted_weighted", "shares"),
    ] {
        for r in cal_2023(alias, [1.0, 1.0, 1.0], 4.0) {
            rows.push(r.unit(unit));
        }
    }
    let ps = run(&rows, &table(&[]), AS_OF);
    let q4 = period(&ps, FiscalPeriod::Q4).expect("Q4 exists via revenue");
    assert!(
        val(q4, LineItem::EpsDiluted).is_none(),
        "eps is never derived for Q4"
    );
    assert!(val(q4, LineItem::SharesDilutedWeighted).is_none());
    assert_val(
        period(&ps, FiscalPeriod::FY).unwrap(),
        LineItem::EpsDiluted,
        4.0,
    );
}

#[test]
fn test_derive_when_instants_reported_should_not_subtract_and_q4_balance_equals_fy_end() {
    let mut rows = cal_2023("test:revenue", [1.0, 1.0, 1.0], 4.0);
    for (end, v, form, filed, accn) in [
        ("2023-03-31", 410.0, "10-Q", "2023-05-05", "Q1-23"),
        ("2023-06-30", 420.0, "10-Q", "2023-08-04", "Q2-23"),
        ("2023-09-30", 430.0, "10-Q", "2023-11-03", "Q3-23"),
        ("2023-12-31", 500.0, "10-K", "2024-02-15", "K-23"),
    ] {
        rows.push(Fx::instant("test:cash", end, v, form, filed, accn));
    }
    let ps = run(&rows, &table(&[]), AS_OF);
    let q4 = period(&ps, FiscalPeriod::Q4).unwrap();
    let fy = period(&ps, FiscalPeriod::FY).unwrap();
    assert_val(q4, LineItem::Cash, 500.0);
    assert_eq!(
        q4.items[&LineItem::Cash],
        fy.items[&LineItem::Cash],
        "Q4 instant is the FY-end instant"
    );
    assert!(q4.items[&LineItem::Cash].provenance.derived_from.is_empty());
    assert_val(
        period(&ps, FiscalPeriod::Q2).unwrap(),
        LineItem::Cash,
        420.0,
    );
}

#[test]
fn test_derive_when_september_year_end_should_derive_q4_from_quarters_inside_the_fy() {
    // Apple-like: FY ends 2023-09-30 (start 2022-09-25); quarters end Dec, Mar, Jun.
    let a = "test:revenue";
    let rows = vec![
        Fx::quarter(
            a,
            "Q1",
            "2022-09-25",
            "2022-12-31",
            117.0,
            "2023-02-03",
            "Q1-23",
        )
        .fy(2023),
        Fx::quarter(
            a,
            "Q2",
            "2023-01-01",
            "2023-04-01",
            94.0,
            "2023-05-05",
            "Q2-23",
        )
        .fy(2023),
        Fx::quarter(
            a,
            "Q3",
            "2023-04-02",
            "2023-07-01",
            82.0,
            "2023-08-04",
            "Q3-23",
        )
        .fy(2023),
        Fx::annual(a, "2022-09-25", "2023-09-30", 383.0, "2023-11-03", "K-23").fy(2023),
    ];
    let ps = run(&rows, &table(&[]), "2024-01-01");
    let q4 = ps
        .iter()
        .find(|p| p.fiscal_period == FiscalPeriod::Q4)
        .expect("Q4 for the September year");
    assert_eq!(q4.end, d("2023-09-30"));
    assert_val(q4, LineItem::Revenue, 90.0);
    let fy = period(&ps, FiscalPeriod::FY).unwrap();
    assert_eq!((fy.fiscal_year, fy.end), (2023, d("2023-09-30")));
    // Q4 sorts right before the FY at the same end.
    let idx = |p: &StandardPeriod| ps.iter().position(|x| std::ptr::eq(x, p)).unwrap();
    assert_eq!(idx(q4) + 1, idx(fy));
    // Quarters sort by end date across the calendar boundary.
    let ends: Vec<_> = ps.iter().map(|p| p.end).collect();
    let mut sorted = ends.clone();
    sorted.sort();
    assert_eq!(ends, sorted);
}

#[test]
fn test_derive_when_derived_gross_profit_in_q4_should_use_q4_inputs() {
    // Gross profit is not reported anywhere; every period derives it from its own revenue/cost.
    let mut rows = cal_2023("test:revenue", [100.0, 110.0, 120.0], 500.0);
    rows.extend(cal_2023("test:cost_of_revenue", [60.0, 66.0, 72.0], 300.0));
    let ps = run(&rows, &table(&[]), AS_OF);
    let q4 = period(&ps, FiscalPeriod::Q4).unwrap();
    assert_val(q4, LineItem::Revenue, 170.0);
    assert_val(q4, LineItem::CostOfRevenue, 102.0);
    assert_val(q4, LineItem::GrossProfit, 68.0);
    assert_val(
        period(&ps, FiscalPeriod::Q1).unwrap(),
        LineItem::GrossProfit,
        40.0,
    );
    assert_val(
        period(&ps, FiscalPeriod::FY).unwrap(),
        LineItem::GrossProfit,
        200.0,
    );
}
