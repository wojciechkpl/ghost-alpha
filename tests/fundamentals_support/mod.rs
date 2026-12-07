//! Shared helpers for the F1a concept-normalizer tests: the synthetic `companyfacts` builder
//! (`facts.rs`) plus a generated test concept table. Included with
//! `#[path = "fundamentals_support/mod.rs"] mod support;` (NOT under tests/common, which every web test
//! crate compiles).
#![allow(dead_code)]

use ghost_alpha::fundamentals::{ConceptTable, LineItem, StandardPeriod};
use std::str::FromStr;

mod facts;
pub use facts::*;

/// snake_case serde name of a line item (the TOML section name).
pub fn name(item: LineItem) -> String {
    serde_json::to_value(item)
        .unwrap()
        .as_str()
        .unwrap()
        .to_string()
}

/// Unit the spec assigns to an item.
pub fn unit_of(item: LineItem) -> &'static str {
    match item {
        LineItem::EpsDiluted => "USD/shares",
        LineItem::SharesDilutedWeighted | LineItem::SharesOutstanding => "shares",
        _ => "USD",
    }
}

pub fn is_outflow(item: LineItem) -> bool {
    matches!(
        item,
        LineItem::Capex | LineItem::DividendsPaid | LineItem::Buybacks | LineItem::InterestExpense
    )
}

/// Default alias of an item in the generated test table: `test:<snake_name>`.
pub fn a(item: LineItem) -> String {
    format!("test:{}", name(item))
}

/// A complete, valid concept table in TOML. Every item gets the single alias `test:<name>`
/// unless overridden. Outflow items are `positive_outflow`, the rest `as_reported`.
pub fn table_toml(overrides: &[(LineItem, &[&str])]) -> String {
    table_toml_with_components(overrides, &[])
}

/// A slot list: each slot is a first-wins alias chain (round 3, N1).
pub type Slots<'a> = &'a [&'a [&'a str]];

/// Like [`table_toml`], plus a `components = [[..], [..]]` slot list for the listed items.
pub fn table_toml_with_components(
    overrides: &[(LineItem, &[&str])],
    components: &[(LineItem, Slots)],
) -> String {
    table_toml_full(overrides, components, &[])
}

/// Full generator: aliases, `components` slots and `difference = [minuend, subtrahend]` (round 3, N1/nits).
pub fn table_toml_full(
    overrides: &[(LineItem, &[&str])],
    components: &[(LineItem, Slots)],
    difference: &[(LineItem, [&str; 2])],
) -> String {
    let q = |list: &[&str]| -> String {
        let v: Vec<String> = list.iter().map(|s| format!("\"{s}\"")).collect();
        format!("[{}]", v.join(", "))
    };
    let mut out = String::new();
    for item in LineItem::ALL {
        let aliases: Vec<String> = match overrides.iter().find(|(i, _)| *i == *item) {
            Some((_, list)) => list.iter().map(|s| s.to_string()).collect(),
            None => vec![a(*item)],
        };
        let alias_refs: Vec<&str> = aliases.iter().map(String::as_str).collect();
        let mut extra = String::new();
        if let Some((_, slots)) = components.iter().find(|(i, _)| *i == *item) {
            let v: Vec<String> = slots.iter().map(|s| q(s)).collect();
            extra.push_str(&format!("components = [{}]\n", v.join(", ")));
        }
        if let Some((_, d)) = difference.iter().find(|(i, _)| *i == *item) {
            extra.push_str(&format!("difference = {}\n", q(d)));
        }
        out.push_str(&format!(
            "[{}]\naliases = {}\n{}unit = \"{}\"\nsign = \"{}\"\n\n",
            name(*item),
            q(&alias_refs),
            extra,
            unit_of(*item),
            if is_outflow(*item) {
                "positive_outflow"
            } else {
                "as_reported"
            },
        ));
    }
    out
}

pub fn table(overrides: &[(LineItem, &[&str])]) -> ConceptTable {
    ConceptTable::from_str(&table_toml(overrides)).expect("generated test table is valid")
}

pub fn run(rows: &[Fx], table: &ConceptTable, as_of: &str) -> Vec<StandardPeriod> {
    ghost_alpha::fundamentals::normalize(&facts(rows), table, d(as_of))
}

/// Value of `item` in a period, `None` when absent.
pub fn val(p: &StandardPeriod, item: LineItem) -> Option<f64> {
    p.items.get(&item).map(|v| v.value)
}

pub fn assert_val(p: &StandardPeriod, item: LineItem, expected: f64) {
    let got = val(p, item)
        .unwrap_or_else(|| panic!("{item:?} missing in {:?} {}", p.fiscal_period, p.end));
    assert!(
        (got - expected).abs() < 1e-9,
        "{item:?} in {:?} {}: expected {expected}, got {got}",
        p.fiscal_period,
        p.end
    );
}
