//! F1a concept normalizer: `LineItem` and the embedded `concepts.toml` `ConceptTable`.
//!
//! Spec: GhostAlpha_F1_Concept_Normalizer_Spec_2026-12-07.md section 2.1, 2.2.
//!
//! API pinned here (module `ghost_alpha::fundamentals`, new top-level module, NOT `data::fundamentals`).
//! Everything below must be `pub` and re-exported at `ghost_alpha::fundamentals::`:
//!
//! ```text
//! #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
//! #[serde(rename_all = "snake_case")]
//! pub enum LineItem {                      // 33 variants, in this order (also the Ord order)
//!     // income (duration)
//!     Revenue, CostOfRevenue, GrossProfit, ResearchDevelopment, Sga, OperatingIncome, InterestExpense,
//!     PretaxIncome, IncomeTax, NetIncome, EpsDiluted, SharesDilutedWeighted, DepreciationAmortization,
//!     StockBasedCompensation,
//!     // balance (instant)
//!     Cash, ShortTermInvestments, Receivables, Inventory, CurrentAssets, TotalAssets, Goodwill, Intangibles,
//!     CurrentLiabilities, ShortTermDebt, LongTermDebt, TotalLiabilities, TotalEquity, SharesOutstanding,
//!     // cash flow (duration)
//!     Cfo, Capex, DividendsPaid, Buybacks, Acquisitions,
//! }
//! impl LineItem {
//!     pub const ALL: &'static [LineItem];  // all 33, each exactly once
//!     pub fn kind(self) -> ItemKind;       // ItemKind::{Instant, Duration}
//!     pub fn statement(self) -> Statement; // Statement::{Income, Balance, CashFlow}
//! }
//! pub enum ItemKind { Instant, Duration }                   // Debug, Clone, Copy, PartialEq, Eq
//! pub enum Statement { Income, Balance, CashFlow }          // Debug, Clone, Copy, PartialEq, Eq
//! pub enum Sign { AsReported, PositiveOutflow }             // Debug, Clone, Copy, PartialEq, Eq
//!
//! pub struct ConceptTable { .. }                            // Debug, Clone
//! impl std::str::FromStr for ConceptTable { type Err = ConceptTableError; }  // parse + validate TOML
//! impl ConceptTable {
//!     pub fn builtin() -> ConceptTable;                     // embedded concepts.toml (include_str!), valid by construction
//!     pub fn aliases(&self, item: LineItem) -> &[String];   // "taxonomy:Concept", priority order
//!     pub fn unit(&self, item: LineItem) -> &str;           // "USD" | "shares" | "USD/shares"
//!     pub fn sign(&self, item: LineItem) -> Sign;           // `sign` omitted in TOML => AsReported
//! }
//! pub struct ConceptTableError;  // Debug + Display (+ std::error::Error); Display names the offender
//!                                // (the duplicated alias, the missing item name, the bad unit/sign).
//! ```
//!
//! TOML schema (spec 2.2): one `[<snake_case item name>]` section per item with `aliases = [..]`,
//! `unit = ".."`, optional `sign = "as_reported" | "positive_outflow"`.
//!
//! Ambiguities resolved:
//! - An unknown section name (not a LineItem) is an error (validation says "every LineItem appears
//!   exactly once"; an extra section is the natural counterpart).
//! - An empty `aliases` list and an alias without `taxonomy:Concept` shape are errors.
//! - An omitted `sign` means `as_reported` (the spec's own `shares_outstanding` example omits it).
//! - Items whose sign is `positive_outflow` in the built-in table: capex, dividends_paid, buybacks,
//!   interest_expense. (Round 2, R8: `acquisitions` is `as_reported`; it can be a genuine net inflow.)

use ghost_alpha::fundamentals::{ConceptTable, ItemKind, LineItem, Sign, Statement};
use std::collections::HashSet;
use std::str::FromStr;

#[path = "fundamentals_support/mod.rs"]
mod support;
use support::{name, table_toml};

fn err_text(toml: &str) -> String {
    match ConceptTable::from_str(toml) {
        Ok(_) => panic!("expected the table to be rejected:\n{toml}"),
        Err(e) => e.to_string(),
    }
}

// ─── LineItem ────────────────────────────────────────────────────────────────

#[test]
fn test_line_item_all_when_listed_should_have_33_unique_items() {
    assert_eq!(LineItem::ALL.len(), 33);
    let set: HashSet<LineItem> = LineItem::ALL.iter().copied().collect();
    assert_eq!(set.len(), 33);
}

#[test]
fn test_line_item_serde_when_serialized_should_use_stable_snake_case_names() {
    for (item, expect) in [
        (LineItem::Revenue, "revenue"),
        (LineItem::CostOfRevenue, "cost_of_revenue"),
        (LineItem::Sga, "sga"),
        (LineItem::EpsDiluted, "eps_diluted"),
        (LineItem::SharesDilutedWeighted, "shares_diluted_weighted"),
        (LineItem::TotalLiabilities, "total_liabilities"),
        (LineItem::Cfo, "cfo"),
        (LineItem::DividendsPaid, "dividends_paid"),
    ] {
        assert_eq!(name(item), expect);
        let back: LineItem = serde_json::from_str(&format!("\"{expect}\"")).unwrap();
        assert_eq!(back, item);
    }
    let names: HashSet<String> = LineItem::ALL.iter().map(|i| name(*i)).collect();
    assert_eq!(names.len(), 33, "serde names must be unique");
}

#[test]
fn test_line_item_kind_when_queried_should_split_instant_and_duration() {
    use LineItem::*;
    for i in [
        Cash,
        ShortTermInvestments,
        Receivables,
        Inventory,
        CurrentAssets,
        TotalAssets,
        Goodwill,
        Intangibles,
        CurrentLiabilities,
        ShortTermDebt,
        LongTermDebt,
        TotalLiabilities,
        TotalEquity,
        SharesOutstanding,
    ] {
        assert_eq!(i.kind(), ItemKind::Instant, "{i:?}");
        assert_eq!(i.statement(), Statement::Balance, "{i:?}");
    }
    for i in [
        Revenue,
        CostOfRevenue,
        GrossProfit,
        ResearchDevelopment,
        Sga,
        OperatingIncome,
        InterestExpense,
        PretaxIncome,
        IncomeTax,
        NetIncome,
        EpsDiluted,
        SharesDilutedWeighted,
        DepreciationAmortization,
        StockBasedCompensation,
    ] {
        assert_eq!(i.kind(), ItemKind::Duration, "{i:?}");
        assert_eq!(i.statement(), Statement::Income, "{i:?}");
    }
    for i in [Cfo, Capex, DividendsPaid, Buybacks, Acquisitions] {
        assert_eq!(i.kind(), ItemKind::Duration, "{i:?}");
        assert_eq!(i.statement(), Statement::CashFlow, "{i:?}");
    }
}

// ─── Built-in table ──────────────────────────────────────────────────────────

#[test]
fn test_builtin_table_when_loaded_should_cover_every_line_item_with_aliases() {
    let t = ConceptTable::builtin();
    for item in LineItem::ALL {
        assert!(!t.aliases(*item).is_empty(), "{item:?} has no aliases");
    }
}

#[test]
fn test_builtin_table_when_loaded_should_have_unique_well_formed_aliases() {
    let t = ConceptTable::builtin();
    let mut seen = HashSet::new();
    for item in LineItem::ALL {
        for alias in t.aliases(*item) {
            let parts: Vec<&str> = alias.split(':').collect();
            assert_eq!(parts.len(), 2, "alias {alias} must be taxonomy:Concept");
            assert!(!parts[0].is_empty() && !parts[1].is_empty(), "{alias}");
            assert!(seen.insert(alias.clone()), "alias {alias} appears twice");
        }
    }
}

#[test]
fn test_builtin_table_when_loaded_should_assign_spec_units() {
    let t = ConceptTable::builtin();
    for item in LineItem::ALL {
        assert_eq!(t.unit(*item), support::unit_of(*item), "{item:?}");
    }
}

#[test]
fn test_builtin_table_when_loaded_should_mark_outflow_items_positive_outflow() {
    let t = ConceptTable::builtin();
    for item in LineItem::ALL {
        let expect = if support::is_outflow(*item) {
            Sign::PositiveOutflow
        } else {
            Sign::AsReported
        };
        assert_eq!(t.sign(*item), expect, "{item:?}");
    }
}

#[test]
fn test_builtin_table_when_revenue_chain_read_should_prefer_total_revenues_then_asc606_subtotal() {
    // Round 2, R3: companyfacts holds entity-total facts only, so `Revenues` is the total and goes first.
    let t = ConceptTable::builtin();
    let rev: Vec<&str> = t
        .aliases(LineItem::Revenue)
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(rev[0], "us-gaap:Revenues");
    assert_eq!(
        rev[1],
        "us-gaap:RevenueFromContractWithCustomerExcludingAssessedTax"
    );
    let pos = |c: &str| rev.iter().position(|a| *a == c);
    assert!(
        pos("us-gaap:SalesRevenueNet").unwrap() > 1,
        "SalesRevenueNet after the two lead concepts: {rev:?}"
    );
    assert!(pos("us-gaap:RevenueFromContractWithCustomerIncludingAssessedTax").is_some());
    assert!(pos("us-gaap:SalesRevenueGoodsNet").is_some());
}

#[test]
fn test_builtin_table_when_shares_outstanding_read_should_lead_with_dei_cover_page_concept() {
    let t = ConceptTable::builtin();
    let a: Vec<&str> = t
        .aliases(LineItem::SharesOutstanding)
        .iter()
        .map(String::as_str)
        .collect();
    assert_eq!(a[0], "dei:EntityCommonStockSharesOutstanding");
    assert!(a.contains(&"us-gaap:CommonStockSharesOutstanding"));
}

#[test]
fn test_builtin_table_when_canonical_concepts_looked_up_should_include_them() {
    // Canonical us-gaap names the F1b golden tests will rely on.
    let t = ConceptTable::builtin();
    for (item, concept) in [
        (LineItem::NetIncome, "us-gaap:NetIncomeLoss"),
        (LineItem::TotalAssets, "us-gaap:Assets"),
        (
            LineItem::Cfo,
            "us-gaap:NetCashProvidedByUsedInOperatingActivities",
        ),
        (
            LineItem::Capex,
            "us-gaap:PaymentsToAcquirePropertyPlantAndEquipment",
        ),
        (LineItem::DividendsPaid, "us-gaap:PaymentsOfDividends"),
        (
            LineItem::Buybacks,
            "us-gaap:PaymentsForRepurchaseOfCommonStock",
        ),
        (LineItem::EpsDiluted, "us-gaap:EarningsPerShareDiluted"),
        (
            LineItem::SharesDilutedWeighted,
            "us-gaap:WeightedAverageNumberOfDilutedSharesOutstanding",
        ),
        (LineItem::CostOfRevenue, "us-gaap:CostOfRevenue"),
        (LineItem::GrossProfit, "us-gaap:GrossProfit"),
    ] {
        assert!(
            t.aliases(item).iter().any(|a| a == concept),
            "{item:?} should list {concept}: {:?}",
            t.aliases(item)
        );
    }
}

// ─── Custom tables ───────────────────────────────────────────────────────────

#[test]
fn test_custom_table_when_complete_should_load_and_expose_aliases_unit_sign() {
    let toml = table_toml(&[(LineItem::Revenue, &["x:First", "x:Second"])]);
    let t = ConceptTable::from_str(&toml).unwrap();
    assert_eq!(t.aliases(LineItem::Revenue), ["x:First", "x:Second"]);
    assert_eq!(t.unit(LineItem::Revenue), "USD");
    assert_eq!(t.unit(LineItem::EpsDiluted), "USD/shares");
    assert_eq!(t.unit(LineItem::SharesOutstanding), "shares");
    assert_eq!(t.sign(LineItem::Capex), Sign::PositiveOutflow);
    assert_eq!(t.sign(LineItem::NetIncome), Sign::AsReported);
}

#[test]
fn test_custom_table_when_sign_omitted_should_default_to_as_reported() {
    let toml = table_toml(&[]).replace("sign = \"as_reported\"\n", "");
    let t = ConceptTable::from_str(&toml).unwrap();
    assert_eq!(t.sign(LineItem::Revenue), Sign::AsReported);
    assert_eq!(t.sign(LineItem::Capex), Sign::PositiveOutflow);
}

#[test]
fn test_custom_table_when_alias_duplicated_across_items_should_error_naming_alias() {
    let toml = table_toml(&[
        (LineItem::Revenue, &["us-gaap:Shared"]),
        (LineItem::CostOfRevenue, &["us-gaap:Shared"]),
    ]);
    let msg = err_text(&toml);
    assert!(msg.contains("us-gaap:Shared"), "message: {msg}");
}

#[test]
fn test_custom_table_when_item_missing_should_error_naming_item() {
    let full = table_toml(&[]);
    let cut = full.find("[gross_profit]").unwrap();
    let end = full[cut..].find("\n\n").unwrap() + cut + 2;
    let toml = format!("{}{}", &full[..cut], &full[end..]);
    assert!(!toml.contains("[gross_profit]"));
    let msg = err_text(&toml);
    assert!(msg.contains("gross_profit"), "message: {msg}");
}

#[test]
fn test_custom_table_when_unknown_item_section_should_error() {
    let toml = format!(
        "{}[ebitda]\naliases = [\"x:Ebitda\"]\nunit = \"USD\"\n",
        table_toml(&[])
    );
    let msg = err_text(&toml);
    assert!(msg.contains("ebitda"), "message: {msg}");
}

#[test]
fn test_custom_table_when_unit_not_allowed_should_error() {
    let toml = table_toml(&[]).replacen("unit = \"USD\"", "unit = \"EUR\"", 1);
    let msg = err_text(&toml);
    assert!(msg.contains("EUR"), "message: {msg}");
}

#[test]
fn test_custom_table_when_alias_lacks_taxonomy_should_error() {
    let toml = table_toml(&[(LineItem::Revenue, &["JustAConceptName"])]);
    let msg = err_text(&toml);
    assert!(msg.contains("JustAConceptName"), "message: {msg}");
}

#[test]
fn test_custom_table_when_aliases_empty_should_error() {
    let toml = table_toml(&[(LineItem::Revenue, &[])]);
    let msg = err_text(&toml);
    assert!(msg.contains("revenue"), "message: {msg}");
}

#[test]
fn test_custom_table_when_sign_unknown_should_error() {
    let toml = table_toml(&[]).replacen("sign = \"as_reported\"", "sign = \"flip\"", 1);
    let msg = err_text(&toml);
    assert!(msg.contains("flip"), "message: {msg}");
}

#[test]
fn test_custom_table_when_not_toml_should_error() {
    assert!(ConceptTable::from_str("this is [not toml").is_err());
    assert!(
        ConceptTable::from_str("").is_err(),
        "empty table lacks every item"
    );
}
