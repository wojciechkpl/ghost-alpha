//! F1a rounds 2-3: the `components` slots and the `difference` key of the concept table, and the provenance
//! field that names the concepts a value was built from. Compile-time API pins, hence a separate target.
//!
//! API pinned here (module `ghost_alpha::fundamentals`):
//!
//! ```text
//! // concepts.toml: any item may carry two optional keys
//! //   components = [["us-gaap:ShortTermBorrowings", "us-gaap:CommercialPaper"], ["us-gaap:LongTermDebtCurrent"]]
//! //   difference = ["us-gaap:LongTermDebt", "us-gaap:LongTermDebtCurrent"]       // [minuend, subtrahend]
//! impl ConceptTable {
//!     pub fn components(&self, item: LineItem) -> &[Vec<String>];   // slots; empty slice when absent (round 3, N1)
//!     pub fn difference(&self, item: LineItem) -> Option<(&str, &str)>;           // (minuend, subtrahend)
//! }
//! pub struct Provenance { ..existing.., pub components: Vec<String> }             // also Serialize
//! ```
//!
//! Semantics:
//! - `components` is a list of SLOTS. A slot is a first-wins alias chain: the first concept of the slot
//!   that has a fact (item unit, exact instant/span) supplies the slot's value. The item value is the SUM
//!   of the slots that resolve (at least one). It is used only when no alias of the item resolved.
//! - `difference` is used only when neither an alias nor a `components` sum resolved: value = minuend -
//!   subtrahend. Round 4 (P3): each operand resolves INDEPENDENTLY by `value_as_of` precedence (latest filing
//!   wins per operand), so `long_term_debt` and `short_term_debt` use the same `LongTermDebtCurrent` fact by
//!   construction. Provenance `filed` = max of the two operands' filed dates. (This replaces the round-3
//!   same-accession rule.) A table without `difference` never derives such a value.
//! - Table validation (errors name the offender; item names are the snake_case section names):
//!   every slot is non-empty; the `components` list itself is non-empty; every name is a well-formed
//!   `taxonomy:Concept`; a concept may not appear twice among all aliases and slot members of all items
//!   (alias vs slot, slot vs slot, within a slot); `difference` has exactly two well-formed, distinct
//!   concepts. `difference` concepts MAY coincide with concepts used elsewhere (the built-in table's
//!   `LongTermDebtCurrent` is both a slot of short_term_debt and the subtrahend of long_term_debt).
//! - Built-in table:
//!   short_term_debt: aliases `[us-gaap:DebtCurrent]`, components
//!   `[[ShortTermBorrowings, CommercialPaper, OtherShortTermBorrowings], [LongTermDebtCurrent]]`;
//!   long_term_debt: aliases lead with `LongTermDebtNoncurrent` (no bare `LongTermDebt`), difference
//!   `[us-gaap:LongTermDebt, us-gaap:LongTermDebtCurrent]`. No other built-in item has either key.
//! - Provenance of a slot sum: concept/form/accn `None`, `filed = max(filed)`, `components` = the concepts
//!   actually used (one per resolved slot, slot order), `derived_from` empty. Provenance of a difference:
//!   same shape, `components == [minuend, subtrahend]`. Reported values have `components == []`.

use ghost_alpha::fundamentals::{ConceptTable, LineItem};
use std::str::FromStr;
use support::*;

#[path = "fundamentals_support/mod.rs"]
mod support;

const AS_OF: &str = "2024-12-31";

fn inst(alias: &str, v: f64, filed: &str, accn: &str) -> Fx {
    Fx::instant(alias, "2023-12-31", v, "10-K", filed, accn)
}

fn base() -> Fx {
    Fx::annual(
        "us-gaap:Revenues",
        "2023-01-01",
        "2023-12-31",
        1000.0,
        "2024-02-15",
        "K-23",
    )
}

fn err_text(toml: &str) -> String {
    match ConceptTable::from_str(toml) {
        Ok(_) => panic!("expected the table to be rejected:\n{toml}"),
        Err(e) => e.to_string(),
    }
}

fn strs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

// ─── Built-in table ──────────────────────────────────────────────────────────

#[test]
fn test_components_when_builtin_table_read_should_list_short_term_debt_as_two_slots() {
    let t = ConceptTable::builtin();
    assert_eq!(
        strs(t.aliases(LineItem::ShortTermDebt)),
        vec!["us-gaap:DebtCurrent"]
    );
    let slots = t.components(LineItem::ShortTermDebt);
    assert_eq!(slots.len(), 2);
    assert_eq!(
        strs(&slots[0]),
        vec![
            "us-gaap:ShortTermBorrowings",
            "us-gaap:CommercialPaper",
            "us-gaap:OtherShortTermBorrowings"
        ]
    );
    assert_eq!(strs(&slots[1]), vec!["us-gaap:LongTermDebtCurrent"]);
    assert!(t.components(LineItem::Revenue).is_empty());
}

#[test]
fn test_components_when_builtin_table_read_should_drive_long_term_debt_by_difference() {
    let t = ConceptTable::builtin();
    assert!(!t
        .aliases(LineItem::LongTermDebt)
        .iter()
        .any(|a| a == "us-gaap:LongTermDebt"));
    assert_eq!(
        t.aliases(LineItem::LongTermDebt)[0],
        "us-gaap:LongTermDebtNoncurrent"
    );
    assert_eq!(
        t.difference(LineItem::LongTermDebt),
        Some(("us-gaap:LongTermDebt", "us-gaap:LongTermDebtCurrent"))
    );
    for item in LineItem::ALL {
        if *item != LineItem::LongTermDebt {
            assert!(t.difference(*item).is_none(), "{item:?}");
        }
        if *item != LineItem::ShortTermDebt {
            assert!(t.components(*item).is_empty(), "{item:?}");
        }
    }
}

// ─── Custom tables: slots ────────────────────────────────────────────────────

#[test]
fn test_components_when_custom_table_declares_slots_should_expose_them() {
    let toml = table_toml_with_components(
        &[],
        &[(
            LineItem::ShortTermDebt,
            &[&["x:PartA", "x:PartAlt"], &["x:PartB"]],
        )],
    );
    let t = ConceptTable::from_str(&toml).unwrap();
    let slots = t.components(LineItem::ShortTermDebt);
    assert_eq!(slots.len(), 2);
    assert_eq!(strs(&slots[0]), vec!["x:PartA", "x:PartAlt"]);
    assert_eq!(strs(&slots[1]), vec!["x:PartB"]);
    assert!(t.components(LineItem::Revenue).is_empty());
    assert!(t.difference(LineItem::ShortTermDebt).is_none());
}

#[test]
fn test_components_when_slot_is_empty_should_error_naming_the_item() {
    let toml = table_toml_with_components(&[], &[(LineItem::ShortTermDebt, &[&["x:PartA"], &[]])]);
    assert!(err_text(&toml).contains("short_term_debt"));
}

#[test]
fn test_components_when_slot_list_is_empty_should_error() {
    let toml = table_toml_with_components(&[], &[(LineItem::ShortTermDebt, &[])]);
    assert!(err_text(&toml).contains("short_term_debt"));
}

#[test]
fn test_components_when_slot_member_duplicates_an_alias_should_error_naming_it() {
    let toml = table_toml_with_components(
        &[(LineItem::Revenue, &["x:Shared"])],
        &[(LineItem::ShortTermDebt, &[&["x:Shared"]])],
    );
    assert!(err_text(&toml).contains("x:Shared"));
}

#[test]
fn test_components_when_slot_member_repeated_across_slots_or_items_should_error() {
    let across_slots =
        table_toml_with_components(&[], &[(LineItem::ShortTermDebt, &[&["x:Dup"], &["x:Dup"]])]);
    assert!(err_text(&across_slots).contains("x:Dup"));
    let across_items = table_toml_with_components(
        &[],
        &[
            (LineItem::ShortTermDebt, &[&["x:Dup"]]),
            (LineItem::LongTermDebt, &[&["x:Dup"]]),
        ],
    );
    assert!(err_text(&across_items).contains("x:Dup"));
}

#[test]
fn test_components_when_slot_member_repeated_within_a_slot_should_error() {
    let toml = table_toml_with_components(
        &[],
        &[(LineItem::ShortTermDebt, &[&["x:Twice", "x:Twice"]])],
    );
    assert!(err_text(&toml).contains("x:Twice"));
}

#[test]
fn test_components_when_slot_member_is_malformed_should_error() {
    let toml = table_toml_with_components(&[], &[(LineItem::ShortTermDebt, &[&["NoTaxonomy"]])]);
    assert!(err_text(&toml).contains("NoTaxonomy"));
}

#[test]
fn test_components_when_old_flat_list_given_should_error() {
    // Round 3: a flat list of strings is no longer a valid `components` value.
    let toml = table_toml(&[]).replacen(
        "[short_term_debt]\n",
        "[short_term_debt]\ncomponents = [\"x:Flat\"]\n",
        1,
    );
    assert!(ConceptTable::from_str(&toml).is_err());
}

// ─── Custom tables: difference ───────────────────────────────────────────────

#[test]
fn test_difference_when_custom_table_declares_it_should_expose_minuend_and_subtrahend() {
    let toml = table_toml_full(
        &[],
        &[],
        &[(LineItem::LongTermDebt, ["x:Total", "x:Current"])],
    );
    let t = ConceptTable::from_str(&toml).unwrap();
    assert_eq!(
        t.difference(LineItem::LongTermDebt),
        Some(("x:Total", "x:Current"))
    );
    assert!(t.difference(LineItem::Revenue).is_none());
}

#[test]
fn test_difference_when_names_malformed_or_identical_should_error() {
    let bad_name = table_toml_full(&[], &[], &[(LineItem::LongTermDebt, ["Bare", "x:Current"])]);
    assert!(err_text(&bad_name).contains("Bare"));
    let same = table_toml_full(&[], &[], &[(LineItem::LongTermDebt, ["x:Same", "x:Same"])]);
    assert!(err_text(&same).contains("x:Same"));
}

#[test]
fn test_difference_when_not_exactly_two_names_should_error() {
    for bad in ["[\"x:Only\"]", "[\"x:A\", \"x:B\", \"x:C\"]", "[]"] {
        let toml = table_toml(&[]).replacen(
            "[long_term_debt]\n",
            &format!("[long_term_debt]\ndifference = {bad}\n"),
            1,
        );
        let msg = err_text(&toml);
        assert!(msg.contains("long_term_debt"), "{bad}: {msg}");
    }
}

#[test]
fn test_difference_when_concept_is_reused_elsewhere_should_be_allowed() {
    // As in the built-in table: the subtrahend is also a slot member of another item.
    let toml = table_toml_full(
        &[],
        &[(LineItem::ShortTermDebt, &[&["x:Current"]])],
        &[(LineItem::LongTermDebt, ["x:Total", "x:Current"])],
    );
    assert!(ConceptTable::from_str(&toml).is_ok());
}

// ─── Provenance and behaviour ────────────────────────────────────────────────

#[test]
fn test_components_when_short_term_debt_summed_should_list_the_concepts_used() {
    // Apple-like: no ShortTermBorrowings total; commercial paper + current maturities.
    let rows = [
        base(),
        inst("us-gaap:LongTermDebtCurrent", 100.0, "2024-02-15", "K-23"),
        inst("us-gaap:CommercialPaper", 300.0, "2024-03-01", "K-23A"),
    ];
    let p = &run(&rows, &ConceptTable::builtin(), AS_OF)[0];
    let pr = &p.items[&LineItem::ShortTermDebt].provenance;
    assert_val(p, LineItem::ShortTermDebt, 400.0);
    assert_eq!(
        pr.components,
        vec!["us-gaap:CommercialPaper", "us-gaap:LongTermDebtCurrent"]
    );
    assert!(pr.concept.is_none() && pr.form.is_none() && pr.accn.is_none());
    assert_eq!(pr.filed, Some(d("2024-03-01")));
    assert!(pr.derived_from.is_empty());
}

#[test]
fn test_components_when_total_and_its_parts_are_all_tagged_should_not_double_count() {
    // CP 300 + Other 50 = ShortTermBorrowings 350; plus current LTD 100 => 450, not 800.
    let rows = [
        base(),
        inst("us-gaap:CommercialPaper", 300.0, "2024-02-15", "K-23"),
        inst(
            "us-gaap:OtherShortTermBorrowings",
            50.0,
            "2024-02-15",
            "K-23",
        ),
        inst("us-gaap:ShortTermBorrowings", 350.0, "2024-02-15", "K-23"),
        inst("us-gaap:LongTermDebtCurrent", 100.0, "2024-02-15", "K-23"),
    ];
    let p = &run(&rows, &ConceptTable::builtin(), AS_OF)[0];
    assert_val(p, LineItem::ShortTermDebt, 450.0);
    assert_eq!(
        p.items[&LineItem::ShortTermDebt].provenance.components,
        vec!["us-gaap:ShortTermBorrowings", "us-gaap:LongTermDebtCurrent"]
    );
}

#[test]
fn test_components_when_slot_has_several_concepts_should_take_the_first_that_resolves() {
    let one = [
        base(),
        inst("us-gaap:ShortTermBorrowings", 50.0, "2024-02-15", "K-23"),
        inst(
            "us-gaap:OtherShortTermBorrowings",
            7.0,
            "2024-02-15",
            "K-23",
        ),
    ];
    assert_val(
        &run(&one, &ConceptTable::builtin(), AS_OF)[0],
        LineItem::ShortTermDebt,
        50.0,
    );
    let only_other = [
        base(),
        inst(
            "us-gaap:OtherShortTermBorrowings",
            7.0,
            "2024-02-15",
            "K-23",
        ),
    ];
    assert_val(
        &run(&only_other, &ConceptTable::builtin(), AS_OF)[0],
        LineItem::ShortTermDebt,
        7.0,
    );
}

#[test]
fn test_components_when_long_term_debt_derived_should_name_minuend_and_subtrahend() {
    let rows = [
        base(),
        inst("us-gaap:LongTermDebt", 1000.0, "2024-02-15", "K-23"),
        inst("us-gaap:LongTermDebtCurrent", 100.0, "2024-02-15", "K-23"),
    ];
    let p = &run(&rows, &ConceptTable::builtin(), AS_OF)[0];
    let pr = &p.items[&LineItem::LongTermDebt].provenance;
    assert_val(p, LineItem::LongTermDebt, 900.0);
    assert_eq!(
        pr.components,
        vec!["us-gaap:LongTermDebt", "us-gaap:LongTermDebtCurrent"]
    );
    assert!(pr.concept.is_none() && pr.form.is_none() && pr.accn.is_none());
    assert_eq!(pr.filed, Some(d("2024-02-15")));
}

#[test]
fn test_difference_when_a_later_10q_reclassifies_the_current_portion_should_keep_total_debt_consistent(
) {
    // Round 4, P3 (replaces the same-accession test). 10-K: LTD 1000, current portion 100. A later 10-Q
    // reclassifies the FY-end current portion to 250 and does not repeat the LTD note.
    let rows = vec![
        base(),
        inst("us-gaap:LongTermDebt", 1000.0, "2024-02-15", "K-23"),
        inst("us-gaap:LongTermDebtCurrent", 100.0, "2024-02-15", "K-23"),
        Fx::instant(
            "us-gaap:LongTermDebtCurrent",
            "2023-12-31",
            250.0,
            "10-Q",
            "2024-05-05",
            "Q1-24",
        ),
    ];
    let t = ConceptTable::builtin();
    let after = &run(&rows, &t, AS_OF)[0];
    assert_val(after, LineItem::LongTermDebt, 750.0);
    assert_val(after, LineItem::ShortTermDebt, 250.0);
    let total =
        after.items[&LineItem::LongTermDebt].value + after.items[&LineItem::ShortTermDebt].value;
    assert!(
        (total - 1000.0).abs() < 1e-9,
        "total debt stays 1000, got {total}"
    );
    // filed = max of the operands' filed dates.
    assert_eq!(
        after.items[&LineItem::LongTermDebt].provenance.filed,
        Some(d("2024-05-05"))
    );
    assert_eq!(
        after.items[&LineItem::LongTermDebt].provenance.components,
        vec!["us-gaap:LongTermDebt", "us-gaap:LongTermDebtCurrent"]
    );

    // Before the 10-Q is filed: 900 + 100 = 1000.
    let before = &run(&rows, &t, "2024-05-04")[0];
    assert_val(before, LineItem::LongTermDebt, 900.0);
    assert_val(before, LineItem::ShortTermDebt, 100.0);
    assert_eq!(
        before.items[&LineItem::LongTermDebt].provenance.filed,
        Some(d("2024-02-15"))
    );
}

#[test]
fn test_difference_when_a_later_filing_reports_both_operands_should_use_the_later_values() {
    let mut rows = vec![
        base(),
        inst("us-gaap:LongTermDebt", 1000.0, "2024-02-15", "K-23"),
        inst("us-gaap:LongTermDebtCurrent", 100.0, "2024-02-15", "K-23"),
    ];
    for (alias, v) in [
        ("us-gaap:LongTermDebt", 1200.0),
        ("us-gaap:LongTermDebtCurrent", 250.0),
    ] {
        rows.push(Fx::instant(
            alias,
            "2023-12-31",
            v,
            "10-Q",
            "2024-05-05",
            "Q1-24",
        ));
    }
    let t = ConceptTable::builtin();
    let after = &run(&rows, &t, AS_OF)[0];
    assert_val(after, LineItem::LongTermDebt, 950.0);
    assert_eq!(
        after.items[&LineItem::LongTermDebt].provenance.filed,
        Some(d("2024-05-05"))
    );
    // Point in time: before the 10-Q the 10-K pair is the answer.
    let before = &run(&rows, &t, "2024-05-04")[0];
    assert_val(before, LineItem::LongTermDebt, 900.0);
}

#[test]
fn test_difference_when_custom_table_has_no_difference_key_should_not_derive() {
    let rows = [
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            1.0,
            "2024-02-15",
            "K-23",
        ),
        inst("test:LtdTotal", 1000.0, "2024-02-15", "K-23"),
        inst("test:LtdCurrent", 100.0, "2024-02-15", "K-23"),
    ];
    let without = table(&[]);
    assert!(val(&run(&rows, &without, AS_OF)[0], LineItem::LongTermDebt).is_none());
    let with = ConceptTable::from_str(&table_toml_full(
        &[],
        &[],
        &[(LineItem::LongTermDebt, ["test:LtdTotal", "test:LtdCurrent"])],
    ))
    .unwrap();
    assert_val(&run(&rows, &with, AS_OF)[0], LineItem::LongTermDebt, 900.0);
}

#[test]
fn test_components_when_value_is_reported_should_have_no_components_in_provenance() {
    let rows = [
        base(),
        inst("us-gaap:DebtCurrent", 250.0, "2024-02-15", "K-23"),
    ];
    let p = &run(&rows, &ConceptTable::builtin(), AS_OF)[0];
    let pr = &p.items[&LineItem::ShortTermDebt].provenance;
    assert_eq!(pr.concept.as_deref(), Some("us-gaap:DebtCurrent"));
    assert!(pr.components.is_empty());
    assert!(p.items[&LineItem::Revenue].provenance.components.is_empty());
}

#[test]
fn test_components_when_custom_table_has_slots_should_sum_only_when_no_alias_resolves() {
    let toml = table_toml_with_components(
        &[(LineItem::ShortTermDebt, &["test:ShortTotal"])],
        &[(LineItem::ShortTermDebt, &[&["test:PartA"], &["test:PartB"]])],
    );
    let t = ConceptTable::from_str(&toml).unwrap();
    let parts = [
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            1.0,
            "2024-02-15",
            "K-23",
        ),
        inst("test:PartA", 30.0, "2024-02-15", "K-23"),
        inst("test:PartB", 12.0, "2024-02-15", "K-23"),
    ];
    assert_val(&run(&parts, &t, AS_OF)[0], LineItem::ShortTermDebt, 42.0);
    let mut with_total = parts.to_vec();
    with_total.push(inst("test:ShortTotal", 40.0, "2024-02-15", "K-23"));
    assert_val(
        &run(&with_total, &t, AS_OF)[0],
        LineItem::ShortTermDebt,
        40.0,
    );
}
