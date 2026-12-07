//! F1a round 3: point-in-time property test (spec section 8, "test" row).
//!
//! For every fixture `tests/fixtures/edgar/companyfacts_*.json` and each synthetic scenario below, and for
//! every distinct `filed` date T of the file and the day before and after it:
//!
//! ```text
//! normalize(full facts, table, T) == normalize(facts with filed <= T only, table, T)
//! ```
//!
//! i.e. nothing filed after T may influence the output at T (no look-ahead). The truncated `CompanyFacts` is
//! built by filtering the JSON, not by any library helper. These tests are expected to PASS today (the
//! reviewer found no leak); they guard the round-3 rewrite of grouping, merging and Q4 derivation.

use chrono::{Days, NaiveDate};
use ghost_alpha::data::edgar::parse_company_facts;
use ghost_alpha::fundamentals::{normalize, ConceptTable};
use serde_json::Value;
use std::collections::BTreeSet;
use support::*;

#[path = "fundamentals_support/mod.rs"]
mod support;

fn dates_of(doc: &Value) -> BTreeSet<NaiveDate> {
    let mut out = BTreeSet::new();
    for (_, concepts) in doc["facts"].as_object().unwrap() {
        for (_, concept) in concepts.as_object().unwrap() {
            for (_, rows) in concept["units"].as_object().unwrap() {
                for r in rows.as_array().unwrap() {
                    let f = d(r["filed"].as_str().unwrap());
                    out.insert(f);
                    out.insert(f.checked_sub_days(Days::new(1)).unwrap());
                    out.insert(f.checked_add_days(Days::new(1)).unwrap());
                }
            }
        }
    }
    out
}

fn truncated(doc: &Value, t: NaiveDate) -> String {
    let mut cut = doc.clone();
    for (_, concepts) in cut["facts"].as_object_mut().unwrap() {
        for (_, concept) in concepts.as_object_mut().unwrap() {
            for (_, rows) in concept["units"].as_object_mut().unwrap() {
                rows.as_array_mut()
                    .unwrap()
                    .retain(|r| d(r["filed"].as_str().unwrap()) <= t);
            }
        }
    }
    cut.to_string()
}

/// Returns the number of as-of dates checked; panics on the first mismatch.
fn assert_point_in_time(name: &str, json: &str, table: &ConceptTable) -> usize {
    let doc: Value = serde_json::from_str(json).unwrap();
    let full = parse_company_facts(json).unwrap();
    let dates = dates_of(&doc);
    for t in &dates {
        let cut = parse_company_facts(&truncated(&doc, *t)).unwrap();
        let a = normalize(&full, table, *t);
        let b = normalize(&cut, table, *t);
        assert_eq!(a, b, "{name}: output at {t} depends on facts filed later");
    }
    dates.len()
}

#[test]
fn test_pit_when_every_edgar_fixture_is_truncated_should_give_identical_output() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/edgar");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with("companyfacts_") && n.ends_with(".json"))
        .collect();
    names.sort();
    assert!(names.len() >= 5, "fixtures found: {names:?}");
    let table = ConceptTable::builtin();
    for n in &names {
        let json = std::fs::read_to_string(dir.join(n)).unwrap();
        let checked = assert_point_in_time(n, &json, &table);
        assert!(checked > 0, "{n}");
    }
}

fn scenario_recast() -> String {
    facts_json(&[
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
        Fx::annual(
            "test:revenue",
            "2022-12-31",
            "2023-12-31",
            800.0,
            "2025-02-10",
            "K24",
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
            "test:revenue",
            "Q2",
            "2023-04-01",
            "2023-06-30",
            250.0,
            "2023-08-04",
            "Q2",
        ),
        Fx::quarter(
            "test:revenue",
            "Q3",
            "2023-07-01",
            "2023-09-30",
            250.0,
            "2023-11-03",
            "Q3",
        ),
        Fx::quarter(
            "test:revenue",
            "Q2",
            "2023-04-03",
            "2023-06-30",
            240.0,
            "2024-08-03",
            "Q2-24",
        ),
        Fx::annual(
            "test:cost_of_revenue",
            "2023-01-01",
            "2023-12-30",
            600.0,
            "2024-02-10",
            "K23",
        ),
    ])
}

fn scenario_debt_and_ytd() -> String {
    let cfo = "test:cfo";
    facts_json(&[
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
            "test:revenue",
            "Q2",
            "2023-04-01",
            "2023-06-30",
            250.0,
            "2023-08-04",
            "Q2",
        ),
        Fx::quarter(
            cfo,
            "Q1",
            "2023-01-01",
            "2023-03-31",
            100.0,
            "2023-05-05",
            "Q1",
        ),
        Fx::quarter(
            cfo,
            "Q2",
            "2023-01-01",
            "2023-06-30",
            210.0,
            "2023-08-04",
            "Q2",
        ),
        Fx::quarter(
            cfo,
            "Q1",
            "2023-01-01",
            "2023-03-31",
            130.0,
            "2024-05-05",
            "Q1-24",
        ),
        Fx::annual(cfo, "2023-01-01", "2023-12-31", 460.0, "2024-02-15", "K"),
        Fx::instant(
            "test:LtdTotal",
            "2023-12-31",
            1000.0,
            "10-K",
            "2024-02-15",
            "K",
        ),
        Fx::instant(
            "test:LtdCurrent",
            "2023-12-31",
            100.0,
            "10-K",
            "2024-02-15",
            "K",
        ),
        Fx::instant(
            "test:LtdCurrent",
            "2023-12-31",
            250.0,
            "10-Q",
            "2024-05-05",
            "Q1-24",
        ),
        Fx::instant("test:PartA", "2023-12-31", 30.0, "10-K", "2024-02-15", "K"),
    ])
}

fn scenario_table() -> ConceptTable {
    use ghost_alpha::fundamentals::LineItem;
    // Only the cfo alias is customised here: this property test must not depend on the round-3 table API.
    table(&[(LineItem::Cfo, &["test:cfo"])])
}

#[test]
fn test_pit_when_synthetic_recast_scenario_is_truncated_should_give_identical_output() {
    let n = assert_point_in_time("recast", &scenario_recast(), &table(&[]));
    assert!(n >= 10);
}

#[test]
fn test_pit_when_synthetic_debt_and_ytd_scenario_is_truncated_should_give_identical_output() {
    let n = assert_point_in_time("debt_ytd", &scenario_debt_and_ytd(), &scenario_table());
    assert!(n >= 8);
}

#[test]
fn test_pit_when_uneven_retail_calendar_is_truncated_should_give_identical_output() {
    let rev = "us-gaap:Revenues";
    let cfo = "us-gaap:NetCashProvidedByUsedInOperatingActivities";
    let rows = vec![
        Fx::quarter(
            rev,
            "Q1",
            "2023-01-29",
            "2023-05-20",
            1600.0,
            "2023-06-24",
            "Q1",
        ),
        Fx::quarter(
            rev,
            "Q2",
            "2023-05-21",
            "2023-08-12",
            1200.0,
            "2023-09-16",
            "Q2",
        ),
        Fx::quarter(
            rev,
            "Q3",
            "2023-08-13",
            "2023-11-04",
            1200.0,
            "2023-12-09",
            "Q3",
        ),
        Fx::quarter(
            cfo,
            "Q2",
            "2023-01-29",
            "2023-08-12",
            280.0,
            "2023-09-16",
            "Q2",
        ),
        Fx::quarter(
            cfo,
            "Q3",
            "2023-01-29",
            "2023-11-04",
            400.0,
            "2023-12-09",
            "Q3",
        ),
        Fx::annual(rev, "2023-01-29", "2024-01-27", 5200.0, "2024-03-17", "K"),
        Fx::annual(cfo, "2023-01-29", "2024-01-27", 520.0, "2024-03-17", "K"),
    ];
    let n = assert_point_in_time("retail", &facts_json(&rows), &ConceptTable::builtin());
    assert!(n >= 8);
}

// ─── Round 4 scenarios (P1, P2, ties, sign mismatch) ─────────────────────────

const REV: &str = "us-gaap:Revenues";
const CFO: &str = "us-gaap:NetCashProvidedByUsedInOperatingActivities";

fn scenario_june_filer() -> Vec<Fx> {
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

fn scenario_september_filer() -> Vec<Fx> {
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

fn calendar_2023() -> Vec<Fx> {
    vec![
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
    ]
}

fn scenario_fye_change_sept() -> Vec<Fx> {
    let mut rows = calendar_2023();
    rows.push(Fx::annual(
        REV,
        "2021-10-01",
        "2022-09-30",
        1000.0,
        "2022-11-15",
        "K22",
    ));
    rows.push(Fx::annual(
        REV,
        "2022-10-01",
        "2022-12-31",
        240.0,
        "2024-02-15",
        "K23",
    ));
    rows.push(Fx::annual(REV, "2022-10-01", "2022-12-31", 240.0, "2023-03-01", "KT").form("10-KT"));
    rows
}

fn scenario_fye_change_june() -> Vec<Fx> {
    let mut rows = calendar_2023();
    rows.push(Fx::annual(
        REV,
        "2021-07-01",
        "2022-06-30",
        1000.0,
        "2022-08-15",
        "K22",
    ));
    rows.push(Fx::quarter(
        REV,
        "Q1",
        "2022-07-01",
        "2022-09-30",
        270.0,
        "2022-11-05",
        "T1",
    ));
    rows.push(Fx::annual(REV, "2022-07-01", "2022-12-31", 540.0, "2023-03-01", "KT").form("10-KT"));
    rows
}

fn scenario_tie_and_sign() -> Vec<Fx> {
    vec![
        Fx::annual(
            "test:revenue",
            "2023-01-01",
            "2023-12-31",
            1000.0,
            "2024-02-15",
            "K",
        ),
        Fx::annual(
            "test:revenue",
            "2023-01-02",
            "2023-12-31",
            990.0,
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
        Fx::quarter(
            "test:capex",
            "Q1",
            "2023-01-01",
            "2023-03-31",
            -100.0,
            "2023-05-05",
            "Q1",
        ),
        Fx::quarter(
            "test:capex",
            "Q2",
            "2023-04-01",
            "2023-06-30",
            -100.0,
            "2023-08-04",
            "Q2",
        ),
        Fx::quarter(
            "test:capex",
            "Q3",
            "2023-07-01",
            "2023-09-30",
            -100.0,
            "2023-11-03",
            "Q3",
        ),
        Fx::annual(
            "test:capex",
            "2023-01-01",
            "2023-12-31",
            400.0,
            "2024-02-15",
            "K",
        ),
    ]
}

#[test]
fn test_pit_when_round4_builtin_scenarios_are_truncated_should_give_identical_output() {
    let t = ConceptTable::builtin();
    for (name, rows) in [
        ("june_filer", scenario_june_filer()),
        ("september_filer", scenario_september_filer()),
        ("fye_change_sept", scenario_fye_change_sept()),
        ("fye_change_june", scenario_fye_change_june()),
    ] {
        let n = assert_point_in_time(name, &facts_json(&rows), &t);
        assert!(n >= 6, "{name}");
    }
}

#[test]
fn test_pit_when_round4_custom_table_scenarios_are_truncated_should_give_identical_output() {
    let n = assert_point_in_time(
        "tie_and_sign",
        &facts_json(&scenario_tie_and_sign()),
        &table(&[]),
    );
    assert!(n >= 6);
}
