//! F1a concept normalizer: `normalize()` resolution, point-in-time, fiscal-year labels, units, signs,
//! missing values and `coverage()`. Derivations (gross profit, total liabilities, Q4) live in
//! `fundamentals_derive.rs`; the concept table in `fundamentals_table.rs` (read its header for the
//! full API listing).
//!
//! Spec: GhostAlpha_F1_Concept_Normalizer_Spec_2026-12-07.md sections 2.3, 2.4, 3.
//!
//! Additional API pinned here (module `ghost_alpha::fundamentals`):
//!
//! ```text
//! #[derive(Debug, Clone, PartialEq, Serialize)]
//! pub struct Provenance { pub concept: Option<String>,  // "taxonomy:Concept" exactly as in the table
//!                         pub form: Option<String>, pub filed: Option<NaiveDate>, pub accn: Option<String>,
//!                         pub derived_from: Vec<LineItem> }
//! #[derive(Debug, Clone, PartialEq, Serialize)]
//! pub struct Value { pub value: f64, pub provenance: Provenance }
//! #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]   // serializes "FY","Q1".."Q4"
//! pub enum FiscalPeriod { FY, Q1, Q2, Q3, Q4 }
//! #[derive(Debug, Clone, PartialEq, Serialize)]
//! pub struct StandardPeriod { pub fiscal_year: i32, pub fiscal_period: FiscalPeriod,
//!                             pub start: Option<NaiveDate>, pub end: NaiveDate,
//!                             pub items: BTreeMap<LineItem, Value>,
//!                             pub non_usd: bool }                 // <- ADDED by these tests, see below
//! pub fn normalize(facts: &CompanyFacts, table: &ConceptTable, as_of: NaiveDate) -> Vec<StandardPeriod>;
//! #[derive(Debug, Clone, PartialEq)]
//! pub struct Coverage { pub periods: usize, pub missing: BTreeMap<LineItem, usize>, pub non_usd: bool }
//! pub fn coverage(periods: &[StandardPeriod]) -> Coverage;
//! ```
//!
//! Ambiguities resolved (the implementer must honor these):
//! - **Missing = key absent from `items`** (never a `0.0` entry).
//! - **Periods** are discovered from duration facts of any alias concept in the table, form 10-K/10-K/A
//!   (335..=395 days) or 10-Q/10-Q/A (61..=121 days), filed <= as_of. Instants alone never create a
//!   period. YTD (6/9-month) 10-Q facts and sub-year 10-K slices are ignored. Quarter number comes
//!   from the fact's `fp` ("Q1".."Q3"; the fixtures always set it correctly).
//! - **`fiscal_year` of quarters (coordinator decision)**: it is the `fiscal_year` of the FY period whose
//!   span (start..=end) contains the quarter's end date. If no known FY contains it (e.g. the current
//!   year's quarters before its 10-K is filed), use the FY span implied by the latest known FY end plus
//!   12 months, so the fiscal year continues the sequence (FY2025 ending Sep 2025 known => a quarter ending
//!   Dec 2025 is fiscal_year 2026). If no FY and no year-to-date span is known, use the quarter's IMPLIED fiscal-year
//!   end, `end + 3 * (4 - n)` months, with the FY label rule (final round). Calendar-year filers are unaffected.
//! - **`StandardPeriod.non_usd` (added field)**: `coverage()` only receives periods, so the flag must live
//!   on the period. It is `true` when the period exists but facts for the table's concepts exist only in a
//!   non-item unit (e.g. EUR for revenue), i.e. a period was found from non-USD facts and no
//!   item resolved. Such a period has an empty `items` map. `Coverage.non_usd` = any period has it.
//!   Periods are therefore discovered from duration facts in ANY unit; only the item's own unit resolves values.
//! - **`Coverage.missing`** is sparse: only items missing from at least one period appear, with the
//!   number of periods missing them. `Coverage.periods` = `periods.len()`.
//! - Output is ascending by `end`, and at the same `end` Q4 comes before FY.
//! - Round 2 (spec section 7) decisions are pinned in `fundamentals_review.rs` / `fundamentals_components.rs`.
//! - Latest filing wins per exact period (so a restating later 10-K overrides the earlier one and the
//!   provenance names the later filing); same-day ties follow `CompanyFacts::value_as_of`.

use ghost_alpha::data::edgar::parse_company_facts;
use ghost_alpha::fundamentals::{coverage, normalize, ConceptTable, FiscalPeriod, LineItem};
use ghost_alpha::fundamentals::{Sign, StandardPeriod};
use std::str::FromStr;
use support::*;

#[path = "fundamentals_support/mod.rs"]
mod support;

const REV: &str = "test:revenue";

fn rev_item() -> LineItem {
    LineItem::Revenue
}

fn fy_of(ps: &[StandardPeriod], fy: i32) -> &StandardPeriod {
    ps.iter()
        .find(|p| p.fiscal_year == fy && p.fiscal_period == FiscalPeriod::FY)
        .unwrap_or_else(|| panic!("no FY{fy} in {:?}", keys(ps)))
}

fn keys(ps: &[StandardPeriod]) -> Vec<(String, FiscalPeriod)> {
    ps.iter()
        .map(|p| (p.end.to_string(), p.fiscal_period))
        .collect()
}

fn t_default() -> ConceptTable {
    table(&[])
}

// ─── Alias resolution ────────────────────────────────────────────────────────

#[test]
fn test_normalize_when_two_aliases_have_the_period_should_take_the_first_alias() {
    let t = table(&[(rev_item(), &["test:RevA", "test:RevB"])]);
    let rows = [
        Fx::annual(
            "test:RevB",
            "2023-01-01",
            "2023-12-31",
            90.0,
            "2024-02-14",
            "B-1",
        ),
        Fx::annual(
            "test:RevA",
            "2023-01-01",
            "2023-12-31",
            100.0,
            "2024-02-14",
            "A-1",
        ),
    ];
    let ps = run(&rows, &t, "2024-12-31");
    assert_eq!(ps.len(), 1);
    let v = &ps[0].items[&rev_item()];
    assert_eq!(v.value, 100.0);
    assert_eq!(v.provenance.concept.as_deref(), Some("test:RevA"));
}

#[test]
fn test_normalize_when_first_alias_absent_should_fall_back_to_next_alias() {
    let t = table(&[(rev_item(), &["test:RevA", "test:RevB"])]);
    let rows = [Fx::annual(
        "test:RevB",
        "2023-01-01",
        "2023-12-31",
        90.0,
        "2024-02-14",
        "B-1",
    )];
    let ps = run(&rows, &t, "2024-12-31");
    let v = &ps[0].items[&rev_item()];
    assert_eq!(v.value, 90.0);
    assert_eq!(v.provenance.concept.as_deref(), Some("test:RevB"));
}

#[test]
fn test_normalize_when_first_alias_has_other_period_only_should_fall_back_for_this_period() {
    // RevA exists for FY2022 only; FY2023 must come from RevB (exact-period rule, not "first concept with any data").
    let t = table(&[(rev_item(), &["test:RevA", "test:RevB"])]);
    let rows = [
        Fx::annual(
            "test:RevA",
            "2022-01-01",
            "2022-12-31",
            80.0,
            "2023-02-14",
            "A-22",
        ),
        Fx::annual(
            "test:RevB",
            "2023-01-01",
            "2023-12-31",
            90.0,
            "2024-02-14",
            "B-23",
        ),
    ];
    let ps = run(&rows, &t, "2024-12-31");
    assert_eq!(val(fy_of(&ps, 2022), rev_item()), Some(80.0));
    assert_eq!(val(fy_of(&ps, 2023), rev_item()), Some(90.0));
    assert_eq!(
        fy_of(&ps, 2023).items[&rev_item()]
            .provenance
            .concept
            .as_deref(),
        Some("test:RevB")
    );
}

#[test]
fn test_normalize_when_concept_switched_across_years_should_resolve_each_year_to_its_concept() {
    let t = table(&[(rev_item(), &["test:RevNew", "test:RevOld"])]);
    let rows = [
        // FY2016: only the old concept.
        Fx::annual(
            "test:RevOld",
            "2016-01-01",
            "2016-12-31",
            600.0,
            "2017-02-01",
            "O-16",
        ),
        // FY2017: old concept filed in 2018, restated under the new concept in the FY2018 10-K.
        Fx::annual(
            "test:RevOld",
            "2017-01-01",
            "2017-12-31",
            700.0,
            "2018-02-01",
            "O-17",
        ),
        Fx::annual(
            "test:RevNew",
            "2017-01-01",
            "2017-12-31",
            710.0,
            "2019-02-01",
            "N-18",
        )
        .fy(2018),
        // FY2018: new concept only.
        Fx::annual(
            "test:RevNew",
            "2018-01-01",
            "2018-12-31",
            800.0,
            "2019-02-01",
            "N-18",
        ),
    ];
    let ps = run(&rows, &t, "2019-06-01");
    let c = |p: &StandardPeriod| p.items[&rev_item()].provenance.concept.clone().unwrap();
    assert_eq!(c(fy_of(&ps, 2016)), "test:RevOld");
    assert_eq!(val(fy_of(&ps, 2016), rev_item()), Some(600.0));
    assert_eq!(
        c(fy_of(&ps, 2017)),
        "test:RevNew",
        "new concept is first in the chain"
    );
    assert_eq!(val(fy_of(&ps, 2017), rev_item()), Some(710.0));
    assert_eq!(c(fy_of(&ps, 2018)), "test:RevNew");

    // Point in time: before the FY2018 10-K the restated FY2017 value does not exist yet.
    let early = run(&rows, &t, "2018-06-01");
    assert_eq!(c(fy_of(&early, 2017)), "test:RevOld");
    assert_eq!(val(fy_of(&early, 2017), rev_item()), Some(700.0));
}

#[test]
fn test_normalize_when_builtin_table_and_revenue_concept_switched_should_resolve_each_year() {
    let t = ConceptTable::builtin();
    let old = "us-gaap:SalesRevenueNet";
    let new = "us-gaap:RevenueFromContractWithCustomerExcludingAssessedTax";
    let rows = [
        Fx::annual(old, "2016-01-01", "2016-12-31", 600.0, "2017-02-01", "O-16"),
        Fx::annual(old, "2017-01-01", "2017-12-31", 700.0, "2018-02-01", "O-17"),
        Fx::annual(new, "2018-01-01", "2018-12-31", 800.0, "2019-02-01", "N-18"),
    ];
    let ps = run(&rows, &t, "2019-06-01");
    let c = |p: &StandardPeriod| p.items[&rev_item()].provenance.concept.clone().unwrap();
    assert_eq!(c(fy_of(&ps, 2016)), old);
    assert_eq!(c(fy_of(&ps, 2017)), old);
    assert_eq!(c(fy_of(&ps, 2018)), new);
}

#[test]
fn test_normalize_when_builtin_table_should_resolve_canonical_concepts_with_signs() {
    let t = ConceptTable::builtin();
    let s = "2023-01-01";
    let e = "2023-12-31";
    let f = "2024-02-14";
    let rows = [
        Fx::annual("us-gaap:Revenues", s, e, 1000.0, f, "X-1"),
        Fx::annual("us-gaap:NetIncomeLoss", s, e, 120.0, f, "X-1"),
        Fx::annual(
            "us-gaap:PaymentsToAcquirePropertyPlantAndEquipment",
            s,
            e,
            80.0,
            f,
            "X-1",
        ),
        Fx::annual("us-gaap:PaymentsOfDividends", s, e, -30.0, f, "X-1"),
        Fx::annual(
            "us-gaap:PaymentsForRepurchaseOfCommonStock",
            s,
            e,
            40.0,
            f,
            "X-1",
        ),
        Fx::annual(
            "us-gaap:NetCashProvidedByUsedInOperatingActivities",
            s,
            e,
            300.0,
            f,
            "X-1",
        ),
        Fx::annual("us-gaap:EarningsPerShareDiluted", s, e, 1.25, f, "X-1").unit("USD/shares"),
        Fx::annual(
            "us-gaap:WeightedAverageNumberOfDilutedSharesOutstanding",
            s,
            e,
            96000000.0,
            f,
            "X-1",
        )
        .unit("shares"),
        Fx::instant("us-gaap:Assets", e, 5000.0, "10-K", f, "X-1"),
    ];
    let ps = run(&rows, &t, "2024-12-31");
    assert_eq!(ps.len(), 1);
    let p = &ps[0];
    assert_eq!((p.fiscal_year, p.fiscal_period), (2023, FiscalPeriod::FY));
    assert_val(p, LineItem::Revenue, 1000.0);
    assert_val(p, LineItem::NetIncome, 120.0);
    assert_val(p, LineItem::Capex, 80.0);
    assert_val(p, LineItem::DividendsPaid, 30.0);
    assert_val(p, LineItem::Buybacks, 40.0);
    assert_val(p, LineItem::Cfo, 300.0);
    assert_val(p, LineItem::EpsDiluted, 1.25);
    assert_val(p, LineItem::SharesDilutedWeighted, 96000000.0);
    assert_val(p, LineItem::TotalAssets, 5000.0);
}

#[test]
fn test_normalize_when_resolved_should_record_full_provenance() {
    let rows = [Fx::annual(
        REV,
        "2023-01-01",
        "2023-12-31",
        1000.0,
        "2024-02-14",
        "0000999999-24-000010",
    )];
    let ps = run(&rows, &t_default(), "2024-12-31");
    let pr = &ps[0].items[&rev_item()].provenance;
    assert_eq!(pr.concept.as_deref(), Some("test:revenue"));
    assert_eq!(pr.form.as_deref(), Some("10-K"));
    assert_eq!(pr.filed, Some(d("2024-02-14")));
    assert_eq!(pr.accn.as_deref(), Some("0000999999-24-000010"));
    assert!(pr.derived_from.is_empty());
    assert_eq!(ps[0].start, Some(d("2023-01-01")));
    assert_eq!(ps[0].end, d("2023-12-31"));
}

// ─── Point in time ───────────────────────────────────────────────────────────

fn amendment_rows() -> Vec<Fx> {
    vec![
        Fx::annual(
            REV,
            "2022-01-01",
            "2022-12-31",
            100.0,
            "2023-02-15",
            "ORIG-22",
        ),
        Fx::annual(
            REV,
            "2022-01-01",
            "2022-12-31",
            110.0,
            "2023-06-01",
            "AMND-22",
        )
        .form("10-K/A"),
        Fx::annual(
            REV,
            "2023-01-01",
            "2023-12-31",
            200.0,
            "2024-02-14",
            "ORIG-23",
        ),
    ]
}

#[test]
fn test_normalize_when_as_of_before_amendment_should_use_original_value() {
    let ps = run(&amendment_rows(), &t_default(), "2023-05-31");
    assert_eq!(ps.len(), 1);
    let v = &ps[0].items[&rev_item()];
    assert_eq!(v.value, 100.0);
    assert_eq!(v.provenance.form.as_deref(), Some("10-K"));
    assert_eq!(v.provenance.accn.as_deref(), Some("ORIG-22"));
}

#[test]
fn test_normalize_when_as_of_on_amendment_filing_date_should_use_amended_value() {
    let ps = run(&amendment_rows(), &t_default(), "2023-06-01");
    let v = &ps[0].items[&rev_item()];
    assert_eq!(v.value, 110.0);
    assert_eq!(v.provenance.form.as_deref(), Some("10-K/A"));
    assert_eq!(v.provenance.filed, Some(d("2023-06-01")));
    assert_eq!(v.provenance.accn.as_deref(), Some("AMND-22"));
}

#[test]
fn test_normalize_when_as_of_after_amendment_should_keep_amended_value() {
    let ps = run(&amendment_rows(), &t_default(), "2024-01-01");
    assert_eq!(val(&ps[0], rev_item()), Some(110.0));
}

#[test]
fn test_normalize_when_filing_after_as_of_should_be_invisible() {
    let one = run(&amendment_rows(), &t_default(), "2024-02-13");
    assert_eq!(one.len(), 1, "FY2023 10-K is filed 2024-02-14");
    assert_eq!(one[0].fiscal_year, 2022);
    let two = run(&amendment_rows(), &t_default(), "2024-02-14");
    assert_eq!(two.len(), 2, "a filing on as_of is visible");
    assert_eq!(two[1].fiscal_year, 2023);
}

#[test]
fn test_normalize_when_as_of_before_any_filing_should_return_no_periods() {
    assert!(run(&amendment_rows(), &t_default(), "2023-02-14").is_empty());
}

#[test]
fn test_normalize_when_facts_empty_should_return_no_periods() {
    let ps = run(&[], &t_default(), "2030-01-01");
    assert!(ps.is_empty());
    let c = coverage(&ps);
    assert_eq!(c.periods, 0);
    assert!(c.missing.is_empty());
    assert!(!c.non_usd);
}

// ─── Fiscal-year label ───────────────────────────────────────────────────────

#[test]
fn test_normalize_when_comparatives_have_later_fy_should_label_from_own_period_end() {
    // FY2023 10-K (fy=2023) also reports FY2022 and FY2021 comparatives with fy=2023.
    // The FY2022 10-K (fy=2022) had reported FY2022 190 and FY2021 100; the later filing restates FY2022 to 200.
    let rows = [
        Fx::annual(REV, "2023-01-01", "2023-12-31", 300.0, "2024-02-14", "K-23").fy(2023),
        Fx::annual(REV, "2022-01-01", "2022-12-31", 200.0, "2024-02-14", "K-23").fy(2023),
        Fx::annual(REV, "2021-01-01", "2021-12-31", 100.0, "2024-02-14", "K-23").fy(2023),
        Fx::annual(REV, "2022-01-01", "2022-12-31", 190.0, "2023-02-15", "K-22").fy(2022),
        Fx::annual(REV, "2021-01-01", "2021-12-31", 100.0, "2023-02-15", "K-22").fy(2022),
    ];
    let ps = run(&rows, &t_default(), "2024-12-31");
    assert_eq!(ps.len(), 3, "{:?}", keys(&ps));
    let labels: Vec<i32> = ps.iter().map(|p| p.fiscal_year).collect();
    assert_eq!(labels, vec![2021, 2022, 2023]);
    assert!(ps.iter().all(|p| p.fiscal_period == FiscalPeriod::FY));
    // Latest filing wins for FY2022 and its provenance names the later filing.
    let v = &fy_of(&ps, 2022).items[&rev_item()];
    assert_eq!(v.value, 200.0);
    assert_eq!(v.provenance.accn.as_deref(), Some("K-23"));
    assert_eq!(v.provenance.filed, Some(d("2024-02-14")));
}

#[test]
fn test_normalize_when_quarter_comparative_has_later_fy_should_label_from_end_date() {
    let rows = [
        Fx::quarter(
            REV,
            "Q1",
            "2023-01-01",
            "2023-03-31",
            55.0,
            "2023-05-05",
            "Q-23",
        )
        .fy(2023),
        Fx::quarter(
            REV,
            "Q1",
            "2022-01-01",
            "2022-03-31",
            50.0,
            "2023-05-05",
            "Q-23",
        )
        .fy(2023),
    ];
    let ps = run(&rows, &t_default(), "2023-12-31");
    let got: Vec<(i32, FiscalPeriod)> = ps
        .iter()
        .map(|p| (p.fiscal_year, p.fiscal_period))
        .collect();
    assert_eq!(
        got,
        vec![(2022, FiscalPeriod::Q1), (2023, FiscalPeriod::Q1)]
    );
}

#[test]
fn test_normalize_when_52_53_week_year_ends_in_first_week_of_january_should_label_prior_year() {
    // (start, end, expected label). Jan 1..=7 belong to the previous year; Jan 8 does not.
    let cases = [
        ("2021-01-03", "2022-01-02", 2021),
        ("2022-01-03", "2023-01-01", 2022),
        ("2023-01-02", "2024-01-07", 2023),
        ("2024-01-08", "2025-01-08", 2025),
    ];
    for (i, (s, e, label)) in cases.iter().enumerate() {
        let rows = [Fx::annual(REV, s, e, 10.0, "2026-01-15", "W-1").fy(2030 + i as i32)];
        let ps = run(&rows, &t_default(), "2026-12-31");
        assert_eq!(ps.len(), 1, "{s}..{e}");
        assert_eq!(ps[0].fiscal_year, *label, "period ending {e}");
        assert_eq!(ps[0].end, d(e));
    }
}

#[test]
fn test_normalize_when_september_year_end_should_label_by_end_year_and_keep_dates() {
    // Apple-like: last Saturday of September; the 10-K for FY2023 reports three years (all with fy=2023).
    let rows = [
        Fx::annual(REV, "2022-09-25", "2023-09-30", 383.0, "2023-11-03", "A-23").fy(2023),
        Fx::annual(REV, "2021-09-26", "2022-09-24", 394.0, "2023-11-03", "A-23").fy(2023),
        Fx::annual(REV, "2020-09-27", "2021-09-25", 365.0, "2023-11-03", "A-23").fy(2023),
    ];
    let ps = run(&rows, &t_default(), "2024-01-01");
    let got: Vec<(i32, String)> = ps
        .iter()
        .map(|p| (p.fiscal_year, p.end.to_string()))
        .collect();
    assert_eq!(
        got,
        vec![
            (2021, "2021-09-25".to_string()),
            (2022, "2022-09-24".to_string()),
            (2023, "2023-09-30".to_string())
        ]
    );
    assert_eq!(ps[2].start, Some(d("2022-09-25")));
    assert_val(&ps[0], rev_item(), 365.0);
}

#[test]
fn test_normalize_when_input_rows_unordered_should_return_ascending_by_end() {
    let rows = [
        Fx::annual(REV, "2023-01-01", "2023-12-31", 3.0, "2024-02-14", "K-23"),
        Fx::annual(REV, "2021-01-01", "2021-12-31", 1.0, "2022-02-14", "K-21"),
        Fx::annual(REV, "2022-01-01", "2022-12-31", 2.0, "2023-02-14", "K-22"),
    ];
    let ps = run(&rows, &t_default(), "2024-12-31");
    let ends: Vec<_> = ps.iter().map(|p| p.end).collect();
    assert_eq!(
        ends,
        vec![d("2021-12-31"), d("2022-12-31"), d("2023-12-31")]
    );
}

// ─── Period discovery and instants ───────────────────────────────────────────

#[test]
fn test_normalize_when_span_outside_allowed_range_should_ignore_the_fact() {
    let rows = [
        // 10-K 6-month slice (not a fiscal year) and a 10-Q year-to-date (9 months) must not form periods.
        Fx::annual(REV, "2023-01-01", "2023-06-30", 5.0, "2024-02-14", "K-23"),
        Fx::quarter(
            REV,
            "Q3",
            "2023-01-01",
            "2023-09-30",
            9.0,
            "2023-11-03",
            "Q-3",
        ),
        // Valid fiscal year and quarter.
        Fx::annual(REV, "2023-01-01", "2023-12-31", 12.0, "2024-02-14", "K-23"),
        Fx::quarter(
            REV,
            "Q3",
            "2023-07-01",
            "2023-09-30",
            3.0,
            "2023-11-03",
            "Q-3",
        ),
    ];
    let ps = run(&rows, &t_default(), "2024-12-31");
    let got: Vec<(String, FiscalPeriod)> = keys(&ps);
    assert_eq!(
        got,
        vec![
            ("2023-09-30".to_string(), FiscalPeriod::Q3),
            ("2023-12-31".to_string(), FiscalPeriod::Q4),
            ("2023-12-31".to_string(), FiscalPeriod::FY)
        ]
    );
    // The year-to-date fact makes no row of its own, but under R6 it is a valid input: Q4 = FY - 9M.
    let q4 = &ps[1];
    assert_val(q4, LineItem::Revenue, 3.0);
    let pr = &q4.items[&LineItem::Revenue].provenance;
    assert_eq!(pr.derived_from, vec![LineItem::Revenue]);
    assert_eq!(pr.filed, Some(d("2024-02-14")));
    assert!(pr.concept.is_none() && pr.form.is_none() && pr.accn.is_none());
}

#[test]
fn test_normalize_when_q1_q2_absent_and_9m_ytd_plus_fy_present_should_derive_q4_as_fy_minus_9m() {
    let rows = [
        Fx::quarter(
            REV,
            "Q3",
            "2023-01-01",
            "2023-09-30",
            90.0,
            "2023-11-03",
            "Q-3",
        ),
        Fx::annual(REV, "2023-01-01", "2023-12-31", 120.0, "2024-02-14", "K-23"),
    ];
    let ps = run(&rows, &t_default(), "2024-12-31");
    let got = keys(&ps);
    assert_eq!(
        got,
        vec![
            ("2023-12-31".to_string(), FiscalPeriod::Q4),
            ("2023-12-31".to_string(), FiscalPeriod::FY)
        ]
    );
    assert_val(&ps[0], LineItem::Revenue, 30.0);
    assert_eq!(
        ps[0].items[&LineItem::Revenue].provenance.derived_from,
        vec![LineItem::Revenue]
    );
}

#[test]
fn test_normalize_when_instant_items_reported_should_resolve_at_each_period_end() {
    let rows = [
        Fx::annual(REV, "2023-01-01", "2023-12-31", 12.0, "2024-02-14", "K-23"),
        Fx::quarter(
            REV,
            "Q1",
            "2023-01-01",
            "2023-03-31",
            3.0,
            "2023-05-05",
            "Q-1",
        ),
        Fx::instant(
            "test:total_assets",
            "2023-12-31",
            500.0,
            "10-K",
            "2024-02-14",
            "K-23",
        ),
        Fx::instant(
            "test:total_assets",
            "2023-03-31",
            450.0,
            "10-Q",
            "2023-05-05",
            "Q-1",
        ),
        // Prior year-end instant restated in the 10-Q: not a period end of any duration fact.
        Fx::instant(
            "test:total_assets",
            "2022-12-31",
            400.0,
            "10-Q",
            "2023-05-05",
            "Q-1",
        ),
    ];
    let ps = run(&rows, &t_default(), "2024-12-31");
    assert_eq!(
        ps.len(),
        2,
        "instants alone never create periods: {:?}",
        keys(&ps)
    );
    assert_val(&ps[0], LineItem::TotalAssets, 450.0);
    assert_eq!(
        ps[0].items[&LineItem::TotalAssets]
            .provenance
            .form
            .as_deref(),
        Some("10-Q")
    );
    assert_val(&ps[1], LineItem::TotalAssets, 500.0);
}

#[test]
fn test_normalize_when_cover_page_shares_date_differs_from_period_end_should_leave_none() {
    let t = table(&[(
        LineItem::SharesOutstanding,
        &["test:CoverShares", "test:BalanceShares"],
    )]);
    let rows = [
        Fx::annual(REV, "2023-01-01", "2023-12-31", 12.0, "2024-02-14", "K-23"),
        Fx::instant(
            "test:CoverShares",
            "2024-02-10",
            1e8,
            "10-K",
            "2024-02-14",
            "K-23",
        )
        .unit("shares"),
    ];
    let ps = run(&rows, &t, "2024-12-31");
    assert_eq!(ps.len(), 1, "a cover-page instant must not create a period");
    assert!(val(&ps[0], LineItem::SharesOutstanding).is_none());

    let mut more = rows.to_vec();
    more.push(
        Fx::instant(
            "test:BalanceShares",
            "2023-12-31",
            9.9e7,
            "10-K",
            "2024-02-14",
            "K-23",
        )
        .unit("shares"),
    );
    let ps = run(&more, &t, "2024-12-31");
    assert_val(&ps[0], LineItem::SharesOutstanding, 9.9e7);
}

// ─── Missing, units ──────────────────────────────────────────────────────────

#[test]
fn test_normalize_when_item_absent_should_be_missing_never_zero() {
    let rows = [Fx::annual(
        REV,
        "2023-01-01",
        "2023-12-31",
        12.0,
        "2024-02-14",
        "K-23",
    )];
    let ps = run(&rows, &t_default(), "2024-12-31");
    assert_eq!(
        ps[0].items.len(),
        1,
        "only revenue resolved: {:?}",
        ps[0].items.keys()
    );
    for item in LineItem::ALL {
        if *item != rev_item() {
            assert!(
                !ps[0].items.contains_key(item),
                "{item:?} must be absent, not 0"
            );
        }
    }
}

#[test]
fn test_normalize_when_value_is_genuine_zero_should_keep_zero() {
    let rows = [
        Fx::annual(
            "test:income_tax",
            "2023-01-01",
            "2023-12-31",
            0.0,
            "2024-02-14",
            "K-23",
        ),
        Fx::annual(REV, "2023-01-01", "2023-12-31", 12.0, "2024-02-14", "K-23"),
    ];
    let ps = run(&rows, &t_default(), "2024-12-31");
    assert_eq!(val(&ps[0], LineItem::IncomeTax), Some(0.0));
}

#[test]
fn test_normalize_when_eps_and_share_counts_reported_should_respect_their_units() {
    let rows = [
        Fx::annual(REV, "2023-01-01", "2023-12-31", 12.0, "2024-02-14", "K-23"),
        Fx::annual(
            "test:eps_diluted",
            "2023-01-01",
            "2023-12-31",
            2.34,
            "2024-02-14",
            "K-23",
        )
        .unit("USD/shares"),
        Fx::annual(
            "test:shares_diluted_weighted",
            "2023-01-01",
            "2023-12-31",
            1.5e8,
            "2024-02-14",
            "K-23",
        )
        .unit("shares"),
        Fx::instant(
            "test:shares_outstanding",
            "2023-12-31",
            1.4e8,
            "10-K",
            "2024-02-14",
            "K-23",
        )
        .unit("shares"),
    ];
    let p = &run(&rows, &t_default(), "2024-12-31")[0];
    assert_val(p, LineItem::EpsDiluted, 2.34);
    assert_val(p, LineItem::SharesDilutedWeighted, 1.5e8);
    assert_val(p, LineItem::SharesOutstanding, 1.4e8);
}

#[test]
fn test_normalize_when_fact_in_wrong_unit_should_not_resolve_the_item() {
    let rows = [
        Fx::annual(REV, "2023-01-01", "2023-12-31", 12.0, "2024-02-14", "K-23"),
        // EPS reported in plain USD and share count in USD: neither matches the item's unit.
        Fx::annual(
            "test:eps_diluted",
            "2023-01-01",
            "2023-12-31",
            2.34,
            "2024-02-14",
            "K-23",
        )
        .unit("USD"),
        Fx::annual(
            "test:shares_diluted_weighted",
            "2023-01-01",
            "2023-12-31",
            1.5e8,
            "2024-02-14",
            "K-23",
        )
        .unit("USD"),
    ];
    let p = &run(&rows, &t_default(), "2024-12-31")[0];
    assert!(val(p, LineItem::EpsDiluted).is_none());
    assert!(val(p, LineItem::SharesDilutedWeighted).is_none());
    assert_val(p, rev_item(), 12.0);
}

#[test]
fn test_normalize_when_filer_reports_only_in_other_currency_should_yield_none_and_non_usd_flag() {
    let rows = [
        Fx::annual(REV, "2022-01-01", "2022-12-31", 500.0, "2023-02-14", "E-22").unit("EUR"),
        Fx::annual(REV, "2023-01-01", "2023-12-31", 550.0, "2024-02-14", "E-23").unit("EUR"),
    ];
    let ps = run(&rows, &t_default(), "2024-12-31");
    assert_eq!(ps.len(), 2);
    for p in &ps {
        assert!(
            p.items.is_empty(),
            "EUR values must not be read as USD: {:?}",
            p.items
        );
        assert!(p.non_usd);
    }
    let c = coverage(&ps);
    assert!(c.non_usd);
    assert_eq!(c.periods, 2);
    assert_eq!(c.missing[&rev_item()], 2);
}

#[test]
fn test_normalize_when_usd_filer_should_not_flag_non_usd() {
    let rows = [Fx::annual(
        REV,
        "2023-01-01",
        "2023-12-31",
        12.0,
        "2024-02-14",
        "K-23",
    )];
    let ps = run(&rows, &t_default(), "2024-12-31");
    assert!(!ps[0].non_usd);
    assert!(!coverage(&ps).non_usd);
}

#[test]
fn test_normalize_when_only_20f_40f_and_10kt_forms_exist_should_return_no_periods() {
    let json = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/edgar/companyfacts_foreign_shaped.json"),
    )
    .unwrap();
    let facts = parse_company_facts(&json).unwrap();
    let ps = normalize(&facts, &ConceptTable::builtin(), d("2030-01-01"));
    assert!(ps.is_empty(), "{:?}", keys(&ps));
}

#[test]
fn test_normalize_when_aapl_shaped_fixture_should_label_september_years_by_end_year() {
    let json = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/edgar/companyfacts_aapl_shaped.json"),
    )
    .unwrap();
    let facts = parse_company_facts(&json).unwrap();
    let ps = normalize(&facts, &ConceptTable::builtin(), d("2030-01-01"));
    assert!(!ps.is_empty());
    for w in ps.windows(2) {
        assert!(w[0].end <= w[1].end, "ascending by end");
    }
    for p in ps.iter().filter(|p| p.fiscal_period == FiscalPeriod::FY) {
        assert_eq!(
            p.fiscal_year,
            chrono::Datelike::year(&p.end),
            "September year ends label by end year"
        );
    }
    // The fixture's 10-Q facts (Oct-Dec quarter) become a Q1 period ending 2017-12-31.
    let q1 = ps
        .iter()
        .find(|p| p.fiscal_period == FiscalPeriod::Q1 && p.end == d("2017-12-31"))
        .expect("Q1 ending 2017-12-31");
    assert_val(q1, rev_item(), 25.0);
    // 2014 revenue comes from the old SalesRevenueNet/Revenues concepts and is present.
    assert_eq!(val(fy_of(&ps, 2014), rev_item()), Some(114.0));
}

// ─── Signs ───────────────────────────────────────────────────────────────────

#[test]
fn test_normalize_when_outflow_items_reported_with_either_sign_should_store_positive_except_acquisitions(
) {
    for sign in [1.0, -1.0] {
        let rows = [
            Fx::annual(
                "test:capex",
                "2023-01-01",
                "2023-12-31",
                500.0 * sign,
                "2024-02-14",
                "K-23",
            ),
            Fx::annual(
                "test:dividends_paid",
                "2023-01-01",
                "2023-12-31",
                200.0 * sign,
                "2024-02-14",
                "K-23",
            ),
            Fx::annual(
                "test:buybacks",
                "2023-01-01",
                "2023-12-31",
                300.0 * sign,
                "2024-02-14",
                "K-23",
            ),
            Fx::annual(
                "test:acquisitions",
                "2023-01-01",
                "2023-12-31",
                50.0 * sign,
                "2024-02-14",
                "K-23",
            ),
            Fx::annual(
                "test:interest_expense",
                "2023-01-01",
                "2023-12-31",
                25.0 * sign,
                "2024-02-14",
                "K-23",
            ),
        ];
        let p = &run(&rows, &t_default(), "2024-12-31")[0];
        assert_val(p, LineItem::Capex, 500.0);
        assert_val(p, LineItem::DividendsPaid, 200.0);
        assert_val(p, LineItem::Buybacks, 300.0);
        // R8: acquisitions is as_reported (a net inflow is legitimate), so it keeps its sign.
        assert_val(p, LineItem::Acquisitions, 50.0 * sign);
        assert_val(p, LineItem::InterestExpense, 25.0);
    }
}

#[test]
fn test_normalize_when_net_loss_reported_should_stay_negative() {
    let rows = [
        Fx::annual(
            "test:net_income",
            "2023-01-01",
            "2023-12-31",
            -50.5,
            "2024-02-14",
            "K-23",
        ),
        Fx::annual(
            "test:operating_income",
            "2023-01-01",
            "2023-12-31",
            -20.0,
            "2024-02-14",
            "K-23",
        ),
        Fx::annual(
            "test:income_tax",
            "2023-01-01",
            "2023-12-31",
            -4.0,
            "2024-02-14",
            "K-23",
        ),
        Fx::annual(
            "test:cfo",
            "2023-01-01",
            "2023-12-31",
            -7.5,
            "2024-02-14",
            "K-23",
        ),
        Fx::annual(
            "test:eps_diluted",
            "2023-01-01",
            "2023-12-31",
            -0.51,
            "2024-02-14",
            "K-23",
        )
        .unit("USD/shares"),
    ];
    let p = &run(&rows, &t_default(), "2024-12-31")[0];
    assert_val(p, LineItem::NetIncome, -50.5);
    assert_val(p, LineItem::OperatingIncome, -20.0);
    assert_val(p, LineItem::IncomeTax, -4.0);
    assert_val(p, LineItem::Cfo, -7.5);
    assert_val(p, LineItem::EpsDiluted, -0.51);
}

#[test]
fn test_normalize_when_custom_table_marks_item_as_reported_should_not_flip_negative_outflow() {
    // The sign rule comes from the table, not from the item identity: capex declared as_reported keeps its sign.
    let toml = table_toml(&[]).replacen(
        "unit = \"USD\"\nsign = \"positive_outflow\"",
        "unit = \"USD\"\nsign = \"as_reported\"",
        1,
    );
    let t = ConceptTable::from_str(&toml).unwrap();
    assert_eq!(
        t.sign(LineItem::InterestExpense),
        Sign::AsReported,
        "first outflow section in item order"
    );
    let rows = [Fx::annual(
        "test:interest_expense",
        "2023-01-01",
        "2023-12-31",
        -25.0,
        "2024-02-14",
        "K-23",
    )];
    let p = &run(&rows, &t, "2024-12-31")[0];
    assert_val(p, LineItem::InterestExpense, -25.0);
}

// ─── Coverage ────────────────────────────────────────────────────────────────

#[test]
fn test_coverage_when_items_missing_in_some_periods_should_count_per_item() {
    let rows = [
        Fx::annual(REV, "2022-01-01", "2022-12-31", 10.0, "2023-02-14", "K-22"),
        Fx::annual(REV, "2023-01-01", "2023-12-31", 12.0, "2024-02-14", "K-23"),
        Fx::annual(
            "test:net_income",
            "2023-01-01",
            "2023-12-31",
            2.0,
            "2024-02-14",
            "K-23",
        ),
    ];
    let ps = run(&rows, &t_default(), "2024-12-31");
    let c = coverage(&ps);
    assert_eq!(c.periods, 2);
    assert!(!c.non_usd);
    assert!(
        !c.missing.contains_key(&rev_item()),
        "revenue is present in both periods"
    );
    assert_eq!(c.missing[&LineItem::NetIncome], 1);
    assert_eq!(c.missing[&LineItem::Cash], 2);
    assert_eq!(
        c.missing.len(),
        LineItem::ALL.len() - 1,
        "every item but revenue is missing somewhere"
    );
}

// ─── Quarter fiscal-year label for non-calendar filers ───────────────────────

/// Apple-like September filer: FY2025 ends 2025-09-27, FY2026 ends 2026-09-26.
fn sept_quarters() -> Vec<Fx> {
    vec![
        Fx::quarter(
            REV,
            "Q1",
            "2024-09-29",
            "2024-12-28",
            10.0,
            "2025-02-01",
            "Q1-25",
        )
        .fy(2025),
        Fx::annual(REV, "2024-09-29", "2025-09-27", 40.0, "2025-10-31", "K-25").fy(2025),
        Fx::quarter(
            REV,
            "Q1",
            "2025-09-28",
            "2025-12-27",
            11.0,
            "2026-01-30",
            "Q1-26",
        )
        .fy(2026),
        Fx::quarter(
            REV,
            "Q2",
            "2025-12-28",
            "2026-03-28",
            12.0,
            "2026-05-01",
            "Q2-26",
        )
        .fy(2026),
        Fx::quarter(
            REV,
            "Q3",
            "2026-03-29",
            "2026-06-27",
            13.0,
            "2026-07-31",
            "Q3-26",
        )
        .fy(2026),
    ]
}

fn labels(ps: &[StandardPeriod]) -> Vec<(i32, FiscalPeriod, String)> {
    ps.iter()
        .map(|p| (p.fiscal_year, p.fiscal_period, p.end.to_string()))
        .collect()
}

#[test]
fn test_normalize_when_september_fy_filed_should_label_its_quarters_with_the_containing_fy() {
    let mut rows = sept_quarters();
    rows.push(Fx::annual(REV, "2025-09-28", "2026-09-26", 50.0, "2026-10-30", "K-26").fy(2026));
    let ps = run(&rows, &t_default(), "2026-12-31");
    let got: Vec<_> = labels(&ps)
        .into_iter()
        .filter(|(_, fp, _)| *fp != FiscalPeriod::Q4 && *fp != FiscalPeriod::FY)
        .collect();
    assert_eq!(
        got,
        vec![
            (2025, FiscalPeriod::Q1, "2024-12-28".to_string()),
            (2026, FiscalPeriod::Q1, "2025-12-27".to_string()),
            (2026, FiscalPeriod::Q2, "2026-03-28".to_string()),
            (2026, FiscalPeriod::Q3, "2026-06-27".to_string()),
        ]
    );
}

#[test]
fn test_normalize_when_september_fy_not_yet_filed_should_continue_the_fiscal_year_sequence() {
    // Only FY2025 is known (FY2026 10-K is filed 2026-10-30; as_of is before it).
    let ps = run(&sept_quarters(), &t_default(), "2026-08-15");
    assert_eq!(
        labels(&ps),
        vec![
            (2025, FiscalPeriod::Q1, "2024-12-28".to_string()),
            (2025, FiscalPeriod::FY, "2025-09-27".to_string()),
            (2026, FiscalPeriod::Q1, "2025-12-27".to_string()),
            (2026, FiscalPeriod::Q2, "2026-03-28".to_string()),
            (2026, FiscalPeriod::Q3, "2026-06-27".to_string()),
        ]
    );
}

#[test]
fn test_normalize_when_september_q1_filed_but_only_prior_fy_known_should_label_next_fiscal_year() {
    let ps = run(&sept_quarters(), &t_default(), "2026-02-15");
    let q1 = ps
        .iter()
        .find(|p| p.fiscal_period == FiscalPeriod::Q1 && p.end == d("2025-12-27"))
        .expect("Q1 ending late December 2025");
    assert_eq!(q1.fiscal_year, 2026);
}

#[test]
fn test_normalize_when_no_fy_or_ytd_known_should_label_quarters_by_implied_fiscal_year_end() {
    let rows: Vec<Fx> = sept_quarters()
        .into_iter()
        .filter(|r| r.fp != "FY")
        .collect();
    let ps = run(&rows, &t_default(), "2026-08-15");
    let got: Vec<i32> = ps.iter().map(|p| p.fiscal_year).collect();
    // Final round: a quarter with no anchoring FY or YTD is labelled by its IMPLIED fiscal-year end,
    // end + 3 * (4 - n) months, then the FY label rule: Q1 2024-12-28 -> 2025-09-28 (2025),
    // Q1 2025-12-27 -> 2026-09-27 (2026), Q2 2026-03-28 -> 2026-09-28 (2026), Q3 2026-06-27 -> 2026-09-27 (2026).
    assert_eq!(got, vec![2025, 2026, 2026, 2026]);
}
