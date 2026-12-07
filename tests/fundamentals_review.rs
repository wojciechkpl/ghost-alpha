//! F1a round 2 (review decisions, spec section 7): behaviour that is observable through the existing
//! public API (values, periods, flags). API-dependent pins (`components`) live in
//! `fundamentals_components.rs`. Read the headers of `fundamentals_table.rs` and
//! `fundamentals_normalize.rs` first.
//!
//! Decisions pinned here:
//! - **R1** same-concept rule for every subtraction: Q4 and year-to-date quarters use inputs that all
//!   resolve to ONE concept; if the FY (or YTD) total resolved to another concept it is re-resolved with
//!   the quarters' concept for that exact span; if that fails the item is missing. Never mixed.
//! - **R2** one `StandardPeriod` per (fiscal period, end). Spans of the same class and end whose starts
//!   are within 7 days are one period. Canonical start = prior FY end + 1 day if a prior FY is known, else
//!   the start with the most facts. Items resolve against every start in the group (canonical first);
//!   the alias chain stays the outer loop, so a higher-priority alias found at ANY start in the group wins.
//! - **R3** (table order) is in fundamentals_table.rs.
//! - **R4** debt: `long_term_debt` never reads `us-gaap:LongTermDebt` directly; with no noncurrent
//!   concept it is `LongTermDebt - LongTermDebtCurrent` (both at the exact instant). `short_term_debt` is
//!   `DebtCurrent`, else the sum of the table's components that are reported for that instant.
//! - **R5** `total_equity` prefers parent `StockholdersEquity`; the NCI-inclusive concept is the fallback.
//! - **R6** 10-Q cash flow is year-to-date: for a duration item with no 3-month fact, Q2 = 6M - Q1,
//!   Q3 = 9M - 6M, Q4 = FY - 9M (R1 applies). YTD spans start at the FY start and are NOT emitted as periods.
//! - **R7** `non_usd` (period and coverage) is true when some USD-unit item has an alias fact for the
//!   exact span in a non-USD unit while no USD value resolved for that item; independent of other items
//!   (shares counts always resolving does not hide it).
//! - **R8** acquisitions is `as_reported`; subtraction on raw values; outflow signs applied after derivation.
//! - **R9** derived values: `filed = max(filed of inputs)`, form/accn/concept `None`. Q4 is a "moving plug"
//!   (absorbs restatements), pinned on `companyfacts_exmp.json`.
//! - **nits** quarter number comes from the position inside the FY span (not from `fp`); quarters before
//!   the earliest known FY extrapolate backwards (FY - 12 months, repeatedly); a reported 3-month Q4 fact
//!   in a 10-K (61..=121 days) beats the plug and appears with its own provenance.

use ghost_alpha::data::edgar::parse_company_facts;
use ghost_alpha::fundamentals::{coverage, normalize, ConceptTable, FiscalPeriod, LineItem};
use ghost_alpha::fundamentals::{Sign, StandardPeriod};
use std::collections::HashSet;
use support::*;

#[path = "fundamentals_support/mod.rs"]
mod support;

const AS_OF: &str = "2024-12-31";
const REV: &str = "us-gaap:Revenues";
const RFC: &str = "us-gaap:RevenueFromContractWithCustomerExcludingAssessedTax";

fn builtin() -> ConceptTable {
    ConceptTable::builtin()
}

fn first(ps: &[StandardPeriod], fp: FiscalPeriod) -> Option<&StandardPeriod> {
    ps.iter().find(|p| p.fiscal_period == fp)
}

fn of(ps: &[StandardPeriod], fy: i32, fp: FiscalPeriod) -> &StandardPeriod {
    ps.iter()
        .find(|p| p.fiscal_year == fy && p.fiscal_period == fp)
        .unwrap_or_else(|| panic!("no {fp:?} {fy}"))
}

fn at<'a>(ps: &'a [StandardPeriod], fp: FiscalPeriod, end: &str) -> Vec<&'a StandardPeriod> {
    ps.iter()
        .filter(|p| p.fiscal_period == fp && p.end == d(end))
        .collect()
}

fn assert_unique_rows(ps: &[StandardPeriod]) {
    let mut seen = HashSet::new();
    for p in ps {
        assert!(
            seen.insert((p.fiscal_year, p.fiscal_period)),
            "duplicate row for FY{} {:?} (end {})",
            p.fiscal_year,
            p.fiscal_period,
            p.end
        );
    }
}

/// Calendar-2023 quarters (3-month, 10-Q) and FY (10-K) for one alias.
fn cal(alias: &str, q: [f64; 3], fy: f64) -> Vec<Fx> {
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

fn fixture(name: &str) -> ghost_alpha::data::edgar::CompanyFacts {
    let json = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/edgar")
            .join(name),
    )
    .unwrap();
    parse_company_facts(&json).unwrap()
}

// ─── R1 same-concept rule ────────────────────────────────────────────────────

#[test]
fn test_r1_when_10k_tags_total_and_subtotal_and_10qs_only_total_should_derive_q4_from_total() {
    let mut rows = cal(REV, [250.0, 250.0, 250.0], 1000.0);
    rows.push(Fx::annual(
        RFC,
        "2023-01-01",
        "2023-12-31",
        900.0,
        "2024-02-15",
        "K-23",
    ));
    let ps = run(&rows, &builtin(), AS_OF);
    let fy = first(&ps, FiscalPeriod::FY).unwrap();
    assert_eq!(
        fy.items[&LineItem::Revenue].provenance.concept.as_deref(),
        Some(REV)
    );
    assert_val(fy, LineItem::Revenue, 1000.0);
    assert_val(
        first(&ps, FiscalPeriod::Q4).unwrap(),
        LineItem::Revenue,
        250.0,
    );
}

#[test]
fn test_r1_when_fy_resolves_to_another_concept_should_reresolve_fy_with_the_quarters_concept() {
    // Chain prefers the contract subtotal; quarters only carry the total. Q4 must be 1000 - 750.
    let t = table(&[(LineItem::Revenue, &["test:RevContract", "test:RevTotal"])]);
    let mut rows = cal("test:RevTotal", [250.0, 250.0, 250.0], 1000.0);
    rows.push(Fx::annual(
        "test:RevContract",
        "2023-01-01",
        "2023-12-31",
        900.0,
        "2024-02-15",
        "K-23",
    ));
    let ps = run(&rows, &t, AS_OF);
    let fy = first(&ps, FiscalPeriod::FY).unwrap();
    assert_val(fy, LineItem::Revenue, 900.0); // the FY row itself keeps the chain's winner
    assert_eq!(
        fy.items[&LineItem::Revenue].provenance.concept.as_deref(),
        Some("test:RevContract")
    );
    let q4 = first(&ps, FiscalPeriod::Q4).expect("Q4 exists");
    assert_val(q4, LineItem::Revenue, 250.0);
}

#[test]
fn test_r1_when_no_consistent_concept_exists_should_leave_q4_missing_not_150() {
    let t = table(&[(LineItem::Revenue, &["test:RevContract", "test:RevTotal"])]);
    let mut rows = cal("test:RevTotal", [250.0, 250.0, 250.0], 1000.0);
    rows.retain(|r| !(r.fp == "FY")); // quarters under RevTotal only
    rows.push(Fx::annual(
        "test:RevContract",
        "2023-01-01",
        "2023-12-31",
        900.0,
        "2024-02-15",
        "K-23",
    ));
    let ps = run(&rows, &t, AS_OF);
    assert_val(
        first(&ps, FiscalPeriod::FY).unwrap(),
        LineItem::Revenue,
        900.0,
    );
    assert!(
        ps.iter()
            .filter(|p| p.fiscal_period == FiscalPeriod::Q4)
            .all(|p| !p.items.contains_key(&LineItem::Revenue)),
        "Q4 revenue must be missing, never 150"
    );
}

#[test]
fn test_r1_when_quarters_use_different_concepts_should_leave_q4_missing() {
    let t = table(&[(LineItem::Revenue, &["test:RevContract", "test:RevTotal"])]);
    let mut rows = cal("test:RevTotal", [250.0, 250.0, 250.0], 1000.0);
    rows.retain(|r| r.fp != "Q3");
    rows.push(Fx::quarter(
        "test:RevContract",
        "Q3",
        "2023-07-01",
        "2023-09-30",
        240.0,
        "2023-11-03",
        "Q3-23",
    ));
    rows.push(Fx::annual(
        "test:RevContract",
        "2023-01-01",
        "2023-12-31",
        900.0,
        "2024-02-15",
        "K-23",
    ));
    let ps = run(&rows, &t, AS_OF);
    assert!(ps
        .iter()
        .filter(|p| p.fiscal_period == FiscalPeriod::Q4)
        .all(|p| !p.items.contains_key(&LineItem::Revenue)));
}

// ─── R2 one row per (fiscal period, end) ─────────────────────────────────────

#[test]
fn test_r2_when_one_concepts_fy_start_is_a_day_off_should_yield_one_fy_row_and_gross_profit() {
    let rows = [
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            1000.0,
            "2024-02-15",
            "K-23",
        ),
        Fx::annual(
            "test:cost_of_revenue",
            "2022-12-31",
            "2023-12-31",
            600.0,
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
    ];
    let ps = run(&rows, &table(&[]), AS_OF);
    assert_eq!(
        ps.len(),
        1,
        "{:?}",
        ps.iter().map(|p| (p.start, p.end)).collect::<Vec<_>>()
    );
    let p = &ps[0];
    assert_val(p, LineItem::Revenue, 1000.0);
    assert_val(p, LineItem::CostOfRevenue, 600.0);
    assert_val(p, LineItem::NetIncome, 100.0);
    assert_val(p, LineItem::GrossProfit, 400.0);
}

#[test]
fn test_r2_when_quarter_starts_differ_by_days_should_yield_one_quarter_row() {
    let mut rows = cal("test:revenue", [100.0, 110.0, 120.0], 500.0);
    rows.push(Fx::quarter(
        "test:cost_of_revenue",
        "Q2",
        "2023-04-03",
        "2023-06-30",
        60.0,
        "2023-08-04",
        "Q2-23",
    ));
    let ps = run(&rows, &table(&[]), AS_OF);
    let q2 = at(&ps, FiscalPeriod::Q2, "2023-06-30");
    assert_eq!(q2.len(), 1);
    assert_val(q2[0], LineItem::Revenue, 110.0);
    assert_val(q2[0], LineItem::CostOfRevenue, 60.0);
    assert_unique_rows(&ps);
}

#[test]
fn test_r2_when_prior_fy_known_should_use_its_end_plus_one_day_as_canonical_start() {
    let rows = [
        Fx::annual(
            "test:revenue",
            "2022-01-01",
            "2022-12-31",
            900.0,
            "2023-02-15",
            "K-22",
        ),
        // FY2023: revenue and net income start Jan 2 (two facts), cost starts Jan 1 (one fact).
        Fx::annual(
            "test:revenue",
            "2023-01-02",
            "2023-12-31",
            1000.0,
            "2024-02-15",
            "K-23",
        ),
        Fx::annual(
            "test:net_income",
            "2023-01-02",
            "2023-12-31",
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
    ];
    let ps = run(&rows, &table(&[]), AS_OF);
    assert_eq!(ps.len(), 2);
    assert_eq!(
        ps[1].start,
        Some(d("2023-01-01")),
        "prior FY end + 1 day, not the most common start"
    );
    assert_val(&ps[1], LineItem::GrossProfit, 400.0);
}

#[test]
fn test_r2_when_no_prior_fy_should_use_the_start_with_most_facts() {
    let rows = [
        Fx::annual(
            "test:revenue",
            "2022-12-31",
            "2023-12-31",
            1000.0,
            "2024-02-15",
            "K-23",
        ),
        Fx::annual(
            "test:net_income",
            "2022-12-31",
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
    let ps = run(&rows, &table(&[]), AS_OF);
    assert_eq!(ps.len(), 1);
    assert_eq!(ps[0].start, Some(d("2022-12-31")));
    assert_val(&ps[0], LineItem::CostOfRevenue, 600.0);
}

#[test]
fn test_r2_when_realistic_fixture_should_have_single_fy2022_row_and_unique_rows() {
    let facts = fixture("companyfacts_realistic.json");
    let ps = normalize(&facts, &builtin(), d("2030-01-01"));
    assert_unique_rows(&ps);
    let fy22: Vec<_> = ps
        .iter()
        .filter(|p| p.fiscal_year == 2022 && p.fiscal_period == FiscalPeriod::FY)
        .collect();
    assert_eq!(fy22.len(), 1);
    assert_eq!(fy22[0].end, d("2022-12-31"));
    assert_val(fy22[0], LineItem::Revenue, 1200.0);
    assert_val(fy22[0], LineItem::TotalAssets, 4200.0);
    assert_eq!(
        fy22[0].items[&LineItem::Revenue]
            .provenance
            .concept
            .as_deref(),
        Some(REV)
    );
    // Round 3, N4: spans ending on different dates but landing on the same (fiscal_year, quarter) merge
    // into ONE row, so the 3-month revenue rows are single and carry the cost-of-revenue spans too.
    for (fp, end, v) in [
        (FiscalPeriod::Q1, "2023-03-31", 280.0),
        (FiscalPeriod::Q2, "2023-06-30", 300.0),
        (FiscalPeriod::Q3, "2023-09-30", 320.0),
    ] {
        let rows = at(&ps, fp, end);
        assert_eq!(rows.len(), 1, "{fp:?} {end}");
        assert_val(rows[0], LineItem::Revenue, v);
    }
    assert_val(of(&ps, 2023, FiscalPeriod::FY), LineItem::Revenue, 1300.0);
    assert_val(of(&ps, 2024, FiscalPeriod::FY), LineItem::Revenue, 1500.0);
    assert_val(of(&ps, 2021, FiscalPeriod::FY), LineItem::Revenue, 900.0);
}

#[test]
fn test_r2_realistic_fixture_reported_q4_beats_plug_and_ytd_cash_flow_gives_quarters() {
    let ps = normalize(
        &fixture("companyfacts_realistic.json"),
        &builtin(),
        d("2030-01-01"),
    );
    // 3-month Q4 facts reported in the 10-Ks. FY2023's Q4 is 410 (restated in the FY2024 10-K, filed
    // 2025-02-11), not the 400 originally reported nor a plug.
    let q4_23 = of(&ps, 2023, FiscalPeriod::Q4);
    assert_val(q4_23, LineItem::Revenue, 410.0);
    let pr = &q4_23.items[&LineItem::Revenue].provenance;
    assert_eq!(pr.concept.as_deref(), Some(REV));
    assert_eq!(pr.form.as_deref(), Some("10-K"));
    assert_eq!(pr.accn.as_deref(), Some("0000999999-25-000007"));
    assert!(pr.derived_from.is_empty());
    assert_val(of(&ps, 2022, FiscalPeriod::Q4), LineItem::Revenue, 330.0);
    assert_val(of(&ps, 2024, FiscalPeriod::Q4), LineItem::Revenue, 450.0);
    // Year-to-date cash flow (R6): Q1 120, 6M 250, 9M 400, FY 560.
    assert_val(of(&ps, 2023, FiscalPeriod::Q2), LineItem::Cfo, 130.0);
    assert_val(of(&ps, 2023, FiscalPeriod::Q3), LineItem::Cfo, 150.0);
    assert_val(q4_23, LineItem::Cfo, 160.0);
}

// ─── R4 debt (values; provenance components are in fundamentals_components.rs) ─

fn debt_rows(extra: Vec<Fx>) -> Vec<Fx> {
    let mut rows = vec![Fx::annual(
        REV,
        "2023-01-01",
        "2023-12-31",
        1000.0,
        "2024-02-15",
        "K-23",
    )];
    rows.extend(extra);
    rows
}

fn inst(alias: &str, v: f64) -> Fx {
    Fx::instant(alias, "2023-12-31", v, "10-K", "2024-02-15", "K-23")
}

#[test]
fn test_r4_when_commercial_paper_and_current_maturities_should_sum_short_term_and_split_long_term()
{
    // Total debt 1300 = 1000 LongTermDebt (incl. 100 current) + 300 commercial paper.
    let rows = debt_rows(vec![
        inst("us-gaap:LongTermDebtCurrent", 100.0),
        inst("us-gaap:LongTermDebt", 1000.0),
        inst("us-gaap:CommercialPaper", 300.0),
    ]);
    let p = &run(&rows, &builtin(), AS_OF)[0];
    assert_val(p, LineItem::ShortTermDebt, 400.0);
    assert_val(p, LineItem::LongTermDebt, 900.0);
}

#[test]
fn test_r4_when_true_short_term_400_and_long_term_900_should_not_double_count_current_part() {
    let rows = debt_rows(vec![
        inst("us-gaap:CommercialPaper", 150.0),
        inst("us-gaap:LongTermDebtCurrent", 250.0),
        inst("us-gaap:LongTermDebt", 1150.0),
    ]);
    let p = &run(&rows, &builtin(), AS_OF)[0];
    assert_val(p, LineItem::ShortTermDebt, 400.0);
    assert_val(p, LineItem::LongTermDebt, 900.0);
}

#[test]
fn test_r4_when_noncurrent_concept_reported_should_use_it_and_never_long_term_debt_total() {
    let rows = debt_rows(vec![
        inst("us-gaap:LongTermDebtNoncurrent", 800.0),
        inst("us-gaap:LongTermDebt", 1000.0),
        inst("us-gaap:LongTermDebtCurrent", 100.0),
    ]);
    let p = &run(&rows, &builtin(), AS_OF)[0];
    assert_val(p, LineItem::LongTermDebt, 800.0);
    assert_eq!(
        p.items[&LineItem::LongTermDebt]
            .provenance
            .concept
            .as_deref(),
        Some("us-gaap:LongTermDebtNoncurrent")
    );
}

#[test]
fn test_r4_when_only_long_term_debt_total_reported_should_leave_long_term_debt_missing() {
    let rows = debt_rows(vec![inst("us-gaap:LongTermDebt", 1000.0)]);
    let p = &run(&rows, &builtin(), AS_OF)[0];
    assert!(
        val(p, LineItem::LongTermDebt).is_none(),
        "LongTermDebt includes current maturities"
    );
}

#[test]
fn test_r4_when_debt_current_reported_should_use_it_instead_of_summing_components() {
    let rows = debt_rows(vec![
        inst("us-gaap:DebtCurrent", 250.0),
        inst("us-gaap:CommercialPaper", 300.0),
        inst("us-gaap:LongTermDebtCurrent", 100.0),
    ]);
    let p = &run(&rows, &builtin(), AS_OF)[0];
    assert_val(p, LineItem::ShortTermDebt, 250.0);
    assert_eq!(
        p.items[&LineItem::ShortTermDebt]
            .provenance
            .concept
            .as_deref(),
        Some("us-gaap:DebtCurrent")
    );
}

#[test]
fn test_r4_when_slot_members_overlap_should_take_the_first_per_slot_not_sum_them() {
    // Round 3, N1 (rewrites the old STB 50 + Other 7 = 57 case): ShortTermBorrowings is the total of Other,
    // so the slot [STB, CP, Other] is first-wins: 50, not 57. Only Other reported: 7. Only CP: 300.
    let both = debt_rows(vec![
        inst("us-gaap:ShortTermBorrowings", 50.0),
        inst("us-gaap:OtherShortTermBorrowings", 7.0),
    ]);
    assert_val(
        &run(&both, &builtin(), AS_OF)[0],
        LineItem::ShortTermDebt,
        50.0,
    );
    let other = debt_rows(vec![inst("us-gaap:OtherShortTermBorrowings", 7.0)]);
    assert_val(
        &run(&other, &builtin(), AS_OF)[0],
        LineItem::ShortTermDebt,
        7.0,
    );
    let one = debt_rows(vec![inst("us-gaap:CommercialPaper", 300.0)]);
    assert_val(
        &run(&one, &builtin(), AS_OF)[0],
        LineItem::ShortTermDebt,
        300.0,
    );
}

#[test]
fn test_r4_when_no_debt_concepts_reported_should_leave_both_missing() {
    let p = &run(&debt_rows(vec![]), &builtin(), AS_OF)[0];
    assert!(val(p, LineItem::ShortTermDebt).is_none() && val(p, LineItem::LongTermDebt).is_none());
}

// ─── R5 equity ───────────────────────────────────────────────────────────────

#[test]
fn test_r5_when_parent_and_nci_inclusive_equity_reported_should_use_parent_equity() {
    let rows = vec![
        Fx::annual(
            "us-gaap:NetIncomeLoss",
            "2023-01-01",
            "2023-12-31",
            100.0,
            "2024-02-15",
            "K-23",
        ),
        inst("us-gaap:StockholdersEquity", 1000.0),
        inst(
            "us-gaap:StockholdersEquityIncludingPortionAttributableToNoncontrollingInterest",
            1600.0,
        ),
        inst("us-gaap:Assets", 5000.0),
    ];
    let p = &run(&rows, &builtin(), AS_OF)[0];
    assert_val(p, LineItem::TotalEquity, 1000.0);
    assert_eq!(
        p.items[&LineItem::TotalEquity]
            .provenance
            .concept
            .as_deref(),
        Some("us-gaap:StockholdersEquity")
    );
    assert_val(p, LineItem::TotalLiabilities, 4000.0);
}

#[test]
fn test_r5_when_only_nci_inclusive_equity_reported_should_fall_back_to_it() {
    let rows = vec![
        Fx::annual(
            "us-gaap:NetIncomeLoss",
            "2023-01-01",
            "2023-12-31",
            100.0,
            "2024-02-15",
            "K-23",
        ),
        inst(
            "us-gaap:StockholdersEquityIncludingPortionAttributableToNoncontrollingInterest",
            1600.0,
        ),
    ];
    let p = &run(&rows, &builtin(), AS_OF)[0];
    assert_val(p, LineItem::TotalEquity, 1600.0);
}

#[test]
fn test_r5_when_builtin_equity_chain_read_should_lead_with_parent_equity() {
    let t = builtin();
    let a: Vec<&str> = t
        .aliases(LineItem::TotalEquity)
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(a[0], "us-gaap:StockholdersEquity");
    assert_eq!(
        a[1],
        "us-gaap:StockholdersEquityIncludingPortionAttributableToNoncontrollingInterest"
    );
}

// ─── R6 year-to-date cash flow ───────────────────────────────────────────────

fn ytd_rows() -> Vec<Fx> {
    let cfo = "us-gaap:NetCashProvidedByUsedInOperatingActivities";
    let capex = "us-gaap:PaymentsToAcquirePropertyPlantAndEquipment";
    let mut rows = cal(REV, [250.0, 250.0, 250.0], 1000.0);
    for (alias, v) in [
        (cfo, [100.0, 210.0, 330.0, 460.0]),
        (capex, [20.0, 45.0, 70.0, 100.0]),
    ] {
        rows.push(Fx::quarter(
            alias,
            "Q1",
            "2023-01-01",
            "2023-03-31",
            v[0],
            "2023-05-05",
            "Q1-23",
        ));
        rows.push(Fx::quarter(
            alias,
            "Q2",
            "2023-01-01",
            "2023-06-30",
            v[1],
            "2023-08-04",
            "Q2-23",
        ));
        rows.push(Fx::quarter(
            alias,
            "Q3",
            "2023-01-01",
            "2023-09-30",
            v[2],
            "2023-11-03",
            "Q3-23",
        ));
        rows.push(Fx::annual(
            alias,
            "2023-01-01",
            "2023-12-31",
            v[3],
            "2024-02-15",
            "K-23",
        ));
    }
    rows
}

#[test]
fn test_r6_when_cash_flow_is_year_to_date_only_should_difference_into_quarters() {
    let ps = run(&ytd_rows(), &builtin(), AS_OF);
    for (fp, cfo, capex) in [
        (FiscalPeriod::Q1, 100.0, 20.0),
        (FiscalPeriod::Q2, 110.0, 25.0),
        (FiscalPeriod::Q3, 120.0, 25.0),
        (FiscalPeriod::Q4, 130.0, 30.0),
        (FiscalPeriod::FY, 460.0, 100.0),
    ] {
        let p = first(&ps, fp).unwrap();
        assert_val(p, LineItem::Cfo, cfo);
        assert_val(p, LineItem::Capex, capex);
    }
}

#[test]
fn test_r6_when_year_to_date_spans_exist_should_not_emit_them_as_periods() {
    let ps = run(&ytd_rows(), &builtin(), AS_OF);
    let fps: Vec<FiscalPeriod> = ps.iter().map(|p| p.fiscal_period).collect();
    assert_eq!(
        fps,
        vec![
            FiscalPeriod::Q1,
            FiscalPeriod::Q2,
            FiscalPeriod::Q3,
            FiscalPeriod::Q4,
            FiscalPeriod::FY
        ]
    );
    assert_unique_rows(&ps);
    assert_eq!(
        first(&ps, FiscalPeriod::Q2).unwrap().start,
        Some(d("2023-04-01"))
    );
}

#[test]
fn test_r6_when_quarter_derived_from_ytd_should_be_marked_derived_with_latest_input_filed() {
    let ps = run(&ytd_rows(), &builtin(), AS_OF);
    let q2 = &first(&ps, FiscalPeriod::Q2).unwrap().items[&LineItem::Cfo].provenance;
    assert!(q2.concept.is_none() && q2.form.is_none() && q2.accn.is_none());
    assert_eq!(q2.filed, Some(d("2023-08-04")), "max(filed of 6M and Q1)");
    let q4 = &first(&ps, FiscalPeriod::Q4).unwrap().items[&LineItem::Cfo].provenance;
    assert_eq!(q4.filed, Some(d("2024-02-15")));
    // Q1 is reported (3 months): not derived.
    let q1 = &first(&ps, FiscalPeriod::Q1).unwrap().items[&LineItem::Cfo].provenance;
    assert_eq!(
        q1.concept.as_deref(),
        Some("us-gaap:NetCashProvidedByUsedInOperatingActivities")
    );
}

#[test]
fn test_r6_when_a_3_month_fact_exists_for_the_quarter_should_prefer_it_over_ytd_difference() {
    let mut rows = ytd_rows();
    rows.push(Fx::quarter(
        "us-gaap:NetCashProvidedByUsedInOperatingActivities",
        "Q2",
        "2023-04-01",
        "2023-06-30",
        111.0,
        "2023-08-04",
        "Q2-23",
    ));
    let ps = run(&rows, &builtin(), AS_OF);
    assert_val(first(&ps, FiscalPeriod::Q2).unwrap(), LineItem::Cfo, 111.0);
}

fn cfo_table() -> ConceptTable {
    table(&[(LineItem::Cfo, &["test:CfoA", "test:CfoB"])])
}

#[test]
fn test_r6_when_ytd_total_resolves_to_other_concept_should_reresolve_with_the_q1_concept() {
    let mut rows = cal("test:revenue", [250.0, 250.0, 250.0], 1000.0);
    rows.push(Fx::quarter(
        "test:CfoB",
        "Q1",
        "2023-01-01",
        "2023-03-31",
        100.0,
        "2023-05-05",
        "Q1-23",
    ));
    rows.push(Fx::quarter(
        "test:CfoA",
        "Q2",
        "2023-01-01",
        "2023-06-30",
        999.0,
        "2023-08-04",
        "Q2-23",
    ));
    rows.push(Fx::quarter(
        "test:CfoB",
        "Q2",
        "2023-01-01",
        "2023-06-30",
        210.0,
        "2023-08-04",
        "Q2-23",
    ));
    let ps = run(&rows, &cfo_table(), AS_OF);
    assert_val(first(&ps, FiscalPeriod::Q1).unwrap(), LineItem::Cfo, 100.0);
    assert_val(first(&ps, FiscalPeriod::Q2).unwrap(), LineItem::Cfo, 110.0);
}

#[test]
fn test_r6_when_ytd_total_only_under_other_concept_should_leave_quarter_missing() {
    let mut rows = cal("test:revenue", [250.0, 250.0, 250.0], 1000.0);
    rows.push(Fx::quarter(
        "test:CfoA",
        "Q1",
        "2023-01-01",
        "2023-03-31",
        100.0,
        "2023-05-05",
        "Q1-23",
    ));
    rows.push(Fx::quarter(
        "test:CfoB",
        "Q2",
        "2023-01-01",
        "2023-06-30",
        210.0,
        "2023-08-04",
        "Q2-23",
    ));
    let ps = run(&rows, &cfo_table(), AS_OF);
    assert_val(first(&ps, FiscalPeriod::Q1).unwrap(), LineItem::Cfo, 100.0);
    assert!(val(first(&ps, FiscalPeriod::Q2).unwrap(), LineItem::Cfo).is_none());
}

// ─── R7 non_usd ──────────────────────────────────────────────────────────────

#[test]
fn test_r7_when_eur_revenue_and_a_shares_count_should_flag_non_usd_despite_resolved_shares() {
    let rows = [
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            1000.0,
            "2024-02-15",
            "K-23",
        )
        .unit("EUR"),
        Fx::annual(
            "test:shares_diluted_weighted",
            "2023-01-01",
            "2023-12-31",
            5e7,
            "2024-02-15",
            "K-23",
        )
        .unit("shares"),
    ];
    let ps = run(&rows, &table(&[]), AS_OF);
    assert_eq!(ps.len(), 1);
    assert_val(&ps[0], LineItem::SharesDilutedWeighted, 5e7);
    assert!(val(&ps[0], LineItem::Revenue).is_none());
    assert!(ps[0].non_usd);
    assert!(coverage(&ps).non_usd);
}

#[test]
fn test_r7_when_usd_revenue_and_eur_only_net_income_should_flag_non_usd() {
    let rows = [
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
            80.0,
            "2024-02-15",
            "K-23",
        )
        .unit("EUR"),
    ];
    let ps = run(&rows, &table(&[]), AS_OF);
    assert_val(&ps[0], LineItem::Revenue, 1000.0);
    assert!(ps[0].non_usd);
}

#[test]
fn test_r7_when_usd_filer_with_share_counts_should_not_flag_non_usd() {
    let rows = [
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            1000.0,
            "2024-02-15",
            "K-23",
        ),
        Fx::annual(
            "test:shares_diluted_weighted",
            "2023-01-01",
            "2023-12-31",
            5e7,
            "2024-02-15",
            "K-23",
        )
        .unit("shares"),
    ];
    let ps = run(&rows, &table(&[]), AS_OF);
    assert!(!ps[0].non_usd);
    assert!(!coverage(&ps).non_usd);
}

#[test]
fn test_r7_when_usd_and_eur_facts_for_the_same_item_should_not_flag_non_usd() {
    // The item resolved in USD, so no USD item is left without a USD value for that span.
    let rows = [
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            1000.0,
            "2024-02-15",
            "K-23",
        ),
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            900.0,
            "2024-02-15",
            "K-23",
        )
        .unit("EUR"),
    ];
    assert!(!run(&rows, &table(&[]), AS_OF)[0].non_usd);
}

// ─── R8 raw subtraction, signs after ─────────────────────────────────────────

#[test]
fn test_r8_when_quarters_have_mixed_signs_should_subtract_raw_values_for_q4() {
    // Raw: 95 - (-5 + 0 + 100) = 0. The old abs-before-subtract gave -10.
    let mut rows = vec![
        Fx::quarter(
            "test:capex",
            "Q1",
            "2023-01-01",
            "2023-03-31",
            -5.0,
            "2023-05-05",
            "Q1-23",
        ),
        Fx::quarter(
            "test:capex",
            "Q2",
            "2023-04-01",
            "2023-06-30",
            0.0,
            "2023-08-04",
            "Q2-23",
        ),
        Fx::quarter(
            "test:capex",
            "Q3",
            "2023-07-01",
            "2023-09-30",
            100.0,
            "2023-11-03",
            "Q3-23",
        ),
        Fx::annual(
            "test:capex",
            "2023-01-01",
            "2023-12-31",
            95.0,
            "2024-02-15",
            "K-23",
        ),
    ];
    rows.extend(cal("test:revenue", [1.0, 1.0, 1.0], 4.0));
    let ps = run(&rows, &table(&[]), AS_OF);
    assert_val(first(&ps, FiscalPeriod::Q4).unwrap(), LineItem::Capex, 0.0);
    assert_val(first(&ps, FiscalPeriod::Q1).unwrap(), LineItem::Capex, 5.0);
}

#[test]
fn test_r8_when_raw_q4_of_outflow_item_is_negative_and_total_positive_should_stay_negative() {
    // Round 3, N5 (rewrites the old "stored positive" case): for derived outflow values the stored value is
    // raw * (-1 if the FY/YTD total was reported negative else +1). Totals here are positive, so a negative
    // plug stays negative and the quarters still sum to the FY (100*3 + -50 = 250).
    let mut rows = cal("test:capex", [100.0, 100.0, 100.0], 250.0);
    rows.extend(cal("test:dividends_paid", [10.0, 10.0, 10.0], 20.0));
    rows.extend(cal("test:buybacks", [10.0, 10.0, 10.0], 25.0));
    rows.extend(cal("test:revenue", [1.0, 1.0, 1.0], 4.0));
    let q4 = &run(&rows, &table(&[]), AS_OF);
    let q4 = first(q4, FiscalPeriod::Q4).unwrap();
    assert_val(q4, LineItem::Capex, -50.0);
    assert_val(q4, LineItem::DividendsPaid, -10.0);
    assert_val(q4, LineItem::Buybacks, -5.0);
}

#[test]
fn test_r8_when_acquisitions_is_a_genuine_net_inflow_should_stay_negative() {
    let t = table(&[]);
    assert_eq!(t.sign(LineItem::Acquisitions), Sign::AsReported);
    let rows = [Fx::annual(
        "test:acquisitions",
        "2023-01-01",
        "2023-12-31",
        -20.0,
        "2024-02-15",
        "K-23",
    )];
    assert_val(&run(&rows, &t, AS_OF)[0], LineItem::Acquisitions, -20.0);
    assert_eq!(
        ConceptTable::builtin().sign(LineItem::Acquisitions),
        Sign::AsReported
    );
}

#[test]
fn test_r8_when_acquisitions_q4_is_negative_should_keep_the_sign() {
    let mut rows = cal("test:acquisitions", [10.0, 10.0, 10.0], 20.0);
    rows.extend(cal("test:revenue", [1.0, 1.0, 1.0], 4.0));
    let ps = run(&rows, &table(&[]), AS_OF);
    assert_val(
        first(&ps, FiscalPeriod::Q4).unwrap(),
        LineItem::Acquisitions,
        -10.0,
    );
}

// ─── R9 filed date of derived values and the moving plug ─────────────────────

#[test]
fn test_r9_when_gross_profit_and_liabilities_derived_should_carry_latest_input_filed() {
    let rows = [
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            1000.0,
            "2024-02-15",
            "K-23",
        ),
        Fx::annual(
            "test:cost_of_revenue",
            "2023-01-01",
            "2023-12-31",
            600.0,
            "2024-04-01",
            "K-23A",
        )
        .form("10-K/A"),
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
            "2023-12-31",
            200.0,
            "10-K",
            "2024-03-01",
            "K-23B",
        ),
    ];
    let p = &run(&rows, &table(&[]), AS_OF)[0];
    let gp = &p.items[&LineItem::GrossProfit].provenance;
    assert_eq!(gp.filed, Some(d("2024-04-01")));
    assert!(gp.form.is_none() && gp.accn.is_none() && gp.concept.is_none());
    let tl = &p.items[&LineItem::TotalLiabilities].provenance;
    assert_eq!(tl.filed, Some(d("2024-03-01")));
    assert!(tl.form.is_none() && tl.accn.is_none() && tl.concept.is_none());
}

#[test]
fn test_r9_when_q4_derived_should_carry_latest_filed_of_fy_and_quarters() {
    let mut rows = cal("test:revenue", [100.0, 110.0, 120.0], 500.0);
    // Q3 restated later than the FY.
    rows.push(Fx::quarter(
        "test:revenue",
        "Q3",
        "2023-07-01",
        "2023-09-30",
        121.0,
        "2024-05-01",
        "Q3-24",
    ));
    let ps = run(&rows, &table(&[]), "2024-12-31");
    let q4 = first(&ps, FiscalPeriod::Q4).unwrap();
    assert_val(q4, LineItem::Revenue, 169.0);
    assert_eq!(
        q4.items[&LineItem::Revenue].provenance.filed,
        Some(d("2024-05-01"))
    );
}

#[test]
fn test_r9_when_exmp_q4_derived_at_three_as_of_dates_should_move_with_restatements() {
    let facts = fixture("companyfacts_exmp.json");
    let t = builtin();
    // FY2023 revenue 1300 (10-K filed 2024-02-20) -> 1310 (10-K/A filed 2024-04-10).
    // Q1 2023 revenue 280 (10-Q filed 2023-05-05) -> 285 (restated in the Q1 2024 10-Q filed 2024-05-03).
    // Q2 300, Q3 320. Q4 = FY - (Q1 + Q2 + Q3).
    for (as_of, q4, filed) in [
        ("2024-03-01", 400.0, "2024-02-20"),
        ("2024-04-10", 410.0, "2024-04-10"),
        ("2024-05-03", 405.0, "2024-05-03"),
    ] {
        let ps = normalize(&facts, &t, d(as_of));
        let p = of(&ps, 2023, FiscalPeriod::Q4);
        assert_val(p, LineItem::Revenue, q4);
        let pr = &p.items[&LineItem::Revenue].provenance;
        assert_eq!(pr.filed, Some(d(filed)), "as_of {as_of}");
        assert!(pr.form.is_none() && pr.accn.is_none() && pr.concept.is_none());
        assert_eq!(pr.derived_from, vec![LineItem::Revenue]);
    }
}

// ─── Nits ────────────────────────────────────────────────────────────────────

#[test]
fn test_nit_when_q1_10q_carries_the_prior_q4_as_comparative_should_not_create_a_mislabelled_q1() {
    let rows = [
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            1000.0,
            "2024-02-15",
            "K-23",
        ),
        Fx::quarter(
            "test:revenue",
            "Q1",
            "2024-01-01",
            "2024-03-31",
            260.0,
            "2024-05-05",
            "Q1-24",
        )
        .fy(2024),
        // Sequential comparative: fp says Q1 but it sits at the Q4 position of FY2023.
        Fx::quarter(
            "test:revenue",
            "Q1",
            "2023-10-01",
            "2023-12-31",
            250.0,
            "2024-05-05",
            "Q1-24",
        )
        .fy(2024),
    ];
    let ps = run(&rows, &table(&[]), AS_OF);
    let q1s: Vec<_> = ps
        .iter()
        .filter(|p| p.fiscal_period == FiscalPeriod::Q1)
        .collect();
    assert_eq!(
        q1s.len(),
        1,
        "{:?}",
        ps.iter()
            .map(|p| (p.fiscal_period, p.end))
            .collect::<Vec<_>>()
    );
    assert_eq!(q1s[0].end, d("2024-03-31"));
    assert_val(q1s[0], LineItem::Revenue, 260.0);
    assert_unique_rows(&ps);
}

#[test]
fn test_nit_when_fp_disagrees_with_position_should_number_the_quarter_by_position() {
    let rows = [
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            1000.0,
            "2024-02-15",
            "K-23",
        ),
        // Mislabelled fp = Q2, but it ends three months into FY2023.
        Fx::quarter(
            "test:revenue",
            "Q2",
            "2023-01-01",
            "2023-03-31",
            240.0,
            "2023-05-05",
            "Q1-23",
        ),
    ];
    let ps = run(&rows, &table(&[]), AS_OF);
    let q: Vec<_> = ps
        .iter()
        .filter(|p| p.fiscal_period != FiscalPeriod::FY)
        .collect();
    assert_eq!(q.len(), 1);
    assert_eq!(q[0].fiscal_period, FiscalPeriod::Q1);
}

#[test]
fn test_nit_when_quarters_precede_earliest_fy_should_extrapolate_backwards_for_label_and_number() {
    // September filer; the earliest FY known is FY2025 (2024-09-29..2025-09-27). The implied FY2024 is
    // 2023-09-29..2024-09-27, so a quarter ending 2023-12-30 is Q1 of 2024 (end-date rule would say 2023).
    let rows = [
        Fx::annual(
            "test:revenue",
            "2024-09-29",
            "2025-09-27",
            400.0,
            "2025-10-31",
            "K-25",
        )
        .fy(2025),
        Fx::quarter(
            "test:revenue",
            "Q1",
            "2023-10-01",
            "2023-12-30",
            90.0,
            "2024-02-02",
            "Q1-24",
        )
        .fy(2024),
        Fx::quarter(
            "test:revenue",
            "Q3",
            "2024-03-31",
            "2024-06-29",
            95.0,
            "2024-08-02",
            "Q3-24",
        )
        .fy(2024),
    ];
    let ps = run(&rows, &table(&[]), "2026-01-01");
    let got: Vec<(i32, FiscalPeriod, String)> = ps
        .iter()
        .map(|p| (p.fiscal_year, p.fiscal_period, p.end.to_string()))
        .collect();
    assert_eq!(
        got,
        vec![
            (2024, FiscalPeriod::Q1, "2023-12-30".to_string()),
            (2024, FiscalPeriod::Q3, "2024-06-29".to_string()),
            (2025, FiscalPeriod::FY, "2025-09-27".to_string()),
        ]
    );
}

#[test]
fn test_nit_when_10k_reports_a_3_month_q4_fact_should_use_it_instead_of_the_plug() {
    let mut rows = cal("test:revenue", [100.0, 110.0, 120.0], 500.0);
    rows.push(Fx::annual(
        "test:revenue",
        "2023-10-01",
        "2023-12-31",
        175.0,
        "2024-02-15",
        "K-23",
    ));
    let ps = run(&rows, &table(&[]), AS_OF);
    let q4s: Vec<_> = ps
        .iter()
        .filter(|p| p.fiscal_period == FiscalPeriod::Q4)
        .collect();
    assert_eq!(q4s.len(), 1);
    assert_val(q4s[0], LineItem::Revenue, 175.0); // plug would be 170
    let pr = &q4s[0].items[&LineItem::Revenue].provenance;
    assert_eq!(pr.concept.as_deref(), Some("test:revenue"));
    assert_eq!(pr.form.as_deref(), Some("10-K"));
    assert_eq!(pr.accn.as_deref(), Some("K-23"));
    assert!(pr.derived_from.is_empty());
    assert_eq!((q4s[0].fiscal_year, q4s[0].end), (2023, d("2023-12-31")));
    assert_unique_rows(&ps);
}

#[test]
fn test_nit_when_q4_reported_and_fy_present_should_not_create_a_second_q4_row() {
    let mut rows = cal("test:revenue", [100.0, 110.0, 120.0], 500.0);
    rows.push(Fx::annual(
        "test:revenue",
        "2023-10-01",
        "2023-12-31",
        175.0,
        "2024-02-15",
        "K-23",
    ));
    rows.extend(cal("test:net_income", [1.0, 2.0, 3.0], 10.0));
    let ps = run(&rows, &table(&[]), AS_OF);
    let q4 = at(&ps, FiscalPeriod::Q4, "2023-12-31");
    assert_eq!(q4.len(), 1);
    assert_val(q4[0], LineItem::NetIncome, 4.0); // net income has no 3-month Q4 fact: plug
    assert_val(q4[0], LineItem::Revenue, 175.0);
}
