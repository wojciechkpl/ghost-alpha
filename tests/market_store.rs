#![cfg(feature = "terminal")]
//! T1 store, versioning and validation tests (spec 2.2, 2.3, 2.5, 3). Needs `--features terminal`.
//!
//! Interface assumptions (spec leaves them open; the implementer must honour them):
//!
//! - Every public type derives `Debug, Clone, PartialEq`; `Adjustment` is also `Copy`.
//! - `SecurityKind` has variants `Stock, Etf, Index, Fund`.
//! - `MarketError` has (at least) `UnknownSecurity(String)` and `Validation(String)`; the tests match with
//!   `matches!(.., MarketError::X(_))`. Every other failure is just "some `Err`".
//! - `StoreStats { securities: usize, bars: usize, versions: usize, first_date: Option<NaiveDate>,
//!   last_date: Option<NaiveDate>, file_bytes: u64 }`. `bars` counts distinct (security, date) keys,
//!   `versions` counts stored bar rows (all versions), the date range covers bar dates.
//! - `QueryResult { columns: Vec<String>, rows: Vec<Vec<String>>, truncated: bool }`, every cell rendered
//!   as text (integers as plain digits).
//! - The DuckDB file is `market.duckdb`; tables are `securities`, `daily_bars`, `corporate_actions`,
//!   `schema_version` with the columns of spec 2.2. A fresh store has `schema_version` max = 1.
//! - `securities()` / `actions()` / `bars()` return rows ascending (by id / ex_date / date); `cross_section`
//!   order is NOT assumed (tests sort).
//! - `bars(from, to, ..)` is inclusive on both ends. A bar's first version has known_from = its date, so a
//!   bar ingested on 03-20 with date 03-01 is visible `as_of` 03-01 (documented backfill limitation).
//! - `cross_section(date, ..)` returns only securities that have a bar exactly on `date` (no forward fill).
//! - A validation failure writes nothing (the whole call is atomic).
//! - Review round 1 (V5, V8, V10): a second `open`/`open_read_only` of a path that is already open in this
//!   process (compared canonically) is `MarketError::AlreadyOpen(_)`; dropping the store releases it.
//!   Split ratios must lie in [1e-6, 1e6] (inclusive) or ingest gives `Validation`. `SchemaTooNew { found,
//!   .. }` leaves the database file byte-for-byte unchanged in both open modes (the tests plant version 99
//!   with the `duckdb` crate directly).
//! - Round-1 decisions: a dividend amount must be > 0 and a split ratio > 0 and finite (else `Validation`);
//!   value 0 does not mean removal. Removal is `remove_action(id, ex_date, ActionTag, ingest_date)`, which
//!   writes a tombstone version (the method returns `Result<_, MarketError>`; the tests only unwrap it).
//!   A revision or removal whose known_from equals the latest version's known_from replaces that version
//!   in place (same-day last write wins, no duplicate key); known_from never goes earlier than the
//!   latest version's. A replacing bar/action write is reported as `revised` (not inserted/unchanged).
//!   `remove_action` on an unknown security is `UnknownSecurity`.

use chrono::NaiveDate;
use ghost_alpha::market::{
    ActionKind, ActionTag, Adjustment, CorporateAction, MarketError, MarketStore, RawBar, Security,
    SecurityKind,
};
use std::collections::HashSet;
use support::*;
use tempfile::TempDir;

#[path = "market_support/mod.rs"]
mod support;

const WIDE_FROM: &str = "2000-01-01";
const WIDE_TO: &str = "2100-01-01";

fn bars_of(
    store: &MarketStore,
    id: &str,
    as_of: &str,
    mode: Adjustment,
) -> Vec<ghost_alpha::market::AdjustedBar> {
    store
        .bars(id, d(WIDE_FROM), d(WIDE_TO), d(as_of), mode)
        .unwrap()
}

fn closes(store: &MarketStore, id: &str, as_of: &str, mode: Adjustment) -> Vec<(NaiveDate, f64)> {
    bars_of(store, id, as_of, mode)
        .iter()
        .map(|b| (b.date, b.close))
        .collect()
}

// ---------------------------------------------------------------------------------------------------
// Open / persistence / schema
// ---------------------------------------------------------------------------------------------------

#[test]
fn test_open_when_path_is_new_should_create_the_database_file() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("market.duckdb");
    assert!(!path.exists());
    let store = MarketStore::open(&path).unwrap();
    drop(store);
    assert!(path.exists());
}

#[test]
fn test_open_when_reopened_should_keep_securities_bars_and_actions() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("market.duckdb");
    {
        let store = MarketStore::open(&path).unwrap();
        store.upsert_security(&stock("AAA")).unwrap();
        ingest(
            &store,
            "AAA",
            &[bar("2024-03-01", 100.0, 10), bar("2024-03-04", 101.0, 11)],
            "2024-03-04",
        );
        ingest_act(&store, "AAA", &[split("2024-03-04", 2.0)], "2024-03-04");
    }
    let store = MarketStore::open(&path).unwrap();
    assert_eq!(store.securities().unwrap().len(), 1);
    assert_eq!(
        closes(&store, "AAA", "2024-03-31", Adjustment::Raw),
        vec![(d("2024-03-01"), 100.0), (d("2024-03-04"), 101.0)]
    );
    let acts = store.actions("AAA", d("2024-03-31")).unwrap();
    assert_eq!(acts, vec![split("2024-03-04", 2.0)]);
}

#[test]
fn test_open_when_reopened_should_not_repeat_migrations() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("market.duckdb");
    let probe = |s: &MarketStore| {
        let max = s
            .query_readonly("SELECT max(version) FROM schema_version", 10)
            .unwrap();
        let cnt = s
            .query_readonly("SELECT count(*) FROM schema_version", 10)
            .unwrap();
        (
            max.rows[0][0].clone().unwrap(),
            cnt.rows[0][0].clone().unwrap(),
        )
    };
    let first = probe(&MarketStore::open(&path).unwrap());
    assert_eq!(first.0, "1", "fresh store is at schema version 1");
    let second = probe(&MarketStore::open(&path).unwrap());
    assert_eq!(first, second, "reopening must not add schema_version rows");
}

#[test]
fn test_open_read_only_when_store_exists_should_read_but_refuse_writes() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("market.duckdb");
    {
        let store = MarketStore::open(&path).unwrap();
        store.upsert_security(&stock("AAA")).unwrap();
        ingest(&store, "AAA", &[bar("2024-03-01", 100.0, 10)], "2024-03-01");
    }
    let ro = MarketStore::open_read_only(&path).unwrap();
    assert_eq!(ro.securities().unwrap().len(), 1);
    assert_eq!(closes(&ro, "AAA", "2024-03-31", Adjustment::Raw).len(), 1);
    assert!(ro.upsert_security(&stock("BBB")).is_err());
    assert!(ro
        .ingest_bars("AAA", &[bar("2024-03-04", 1.0, 1)], "t", d("2024-03-04"))
        .is_err());
    assert!(ro
        .ingest_actions("AAA", &[split("2024-03-04", 2.0)], "t", d("2024-03-04"))
        .is_err());
    assert_eq!(ro.stats().unwrap().versions, 1);
}

#[test]
fn test_open_read_only_when_file_is_missing_should_error_and_not_create_it() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("nope.duckdb");
    assert!(MarketStore::open_read_only(&path).is_err());
    assert!(!path.exists());
}

// ---------------------------------------------------------------------------------------------------
// Securities
// ---------------------------------------------------------------------------------------------------

#[test]
fn test_securities_when_store_is_empty_should_return_nothing() {
    let (_dir, store) = store_with(&[]);
    assert!(store.securities().unwrap().is_empty());
}

#[test]
fn test_upsert_security_when_called_twice_should_update_in_place() {
    let (_dir, store) = store_with(&[]);
    let mut s = Security {
        security_id: "BRK.B".to_string(),
        name: "Berkshire".to_string(),
        kind: SecurityKind::Stock,
        exchange: None,
        currency: "USD".to_string(),
        delisted: false,
        source: "test".to_string(),
    };
    store.upsert_security(&s).unwrap();
    store.upsert_security(&stock("AAA")).unwrap();
    s.name = "Berkshire Hathaway B".to_string();
    s.kind = SecurityKind::Fund;
    s.exchange = Some("NYSE".to_string());
    s.delisted = true;
    store.upsert_security(&s).unwrap();
    let mut all = store.securities().unwrap();
    all.sort_by(|a, b| a.security_id.cmp(&b.security_id));
    assert_eq!(all.len(), 2);
    assert_eq!(all[1], s, "None/Some exchange, kind and flags round-trip");
    assert_eq!(all[0], stock("AAA"));
}

#[test]
fn test_upsert_security_when_every_kind_is_used_should_round_trip() {
    let (_dir, store) = store_with(&[]);
    for (id, kind) in [
        ("S", SecurityKind::Stock),
        ("E", SecurityKind::Etf),
        ("I", SecurityKind::Index),
        ("F", SecurityKind::Fund),
    ] {
        let mut s = stock(id);
        s.kind = kind;
        store.upsert_security(&s).unwrap();
    }
    let got = store.securities().unwrap();
    assert_eq!(got.len(), 4);
    let kinds: HashSet<String> = got.iter().map(|s| format!("{:?}", s.kind)).collect();
    assert_eq!(kinds.len(), 4, "four distinct kinds survive storage");
}

// ---------------------------------------------------------------------------------------------------
// Validation
// ---------------------------------------------------------------------------------------------------

#[test]
fn test_ingest_when_security_is_unknown_should_fail_with_unknown_security() {
    let (_dir, store) = store_with(&["AAA"]);
    let e = store
        .ingest_bars("NOPE", &[bar("2024-03-01", 1.0, 1)], "t", d("2024-03-01"))
        .unwrap_err();
    assert!(matches!(e, MarketError::UnknownSecurity(_)), "{e:?}");
    let e = store
        .ingest_actions("NOPE", &[split("2024-03-01", 2.0)], "t", d("2024-03-01"))
        .unwrap_err();
    assert!(matches!(e, MarketError::UnknownSecurity(_)), "{e:?}");
    assert_eq!(store.stats().unwrap().versions, 0);
}

#[test]
fn test_ingest_bars_when_a_bar_is_invalid_should_reject_the_whole_call() {
    let good = bar("2024-03-01", 100.0, 10);
    let cases: Vec<(&str, RawBar)> = vec![
        (
            "high < low",
            ohlc("2024-03-04", 100.0, 99.0, 101.0, 100.0, 1),
        ),
        (
            "negative open",
            ohlc("2024-03-04", -1.0, 100.0, 90.0, 95.0, 1),
        ),
        (
            "negative close",
            ohlc("2024-03-04", 100.0, 101.0, 99.0, -0.01, 1),
        ),
        ("NaN close", bar("2024-03-04", f64::NAN, 1)),
        (
            "inf high",
            ohlc("2024-03-04", 1.0, f64::INFINITY, 1.0, 1.0, 1),
        ),
        (
            "-inf low",
            ohlc("2024-03-04", 1.0, 1.0, f64::NEG_INFINITY, 1.0, 1),
        ),
    ];
    for (why, bad) in cases {
        let (_dir, store) = store_with(&["AAA"]);
        let e = store
            .ingest_bars("AAA", &[good.clone(), bad], "t", d("2024-03-04"))
            .unwrap_err();
        assert!(matches!(e, MarketError::Validation(_)), "{why}: {e:?}");
        assert_eq!(
            store.stats().unwrap().versions,
            0,
            "{why}: the valid bar in the same call must not be written either"
        );
    }
}

#[test]
fn test_ingest_bars_when_dates_repeat_within_one_call_should_fail_validation() {
    let (_dir, store) = store_with(&["AAA"]);
    let e = store
        .ingest_bars(
            "AAA",
            &[bar("2024-03-01", 100.0, 1), bar("2024-03-01", 101.0, 1)],
            "t",
            d("2024-03-04"),
        )
        .unwrap_err();
    assert!(matches!(e, MarketError::Validation(_)), "{e:?}");
    assert_eq!(store.stats().unwrap().versions, 0);
}

#[test]
fn test_ingest_bars_when_input_is_empty_should_succeed_with_zero_stats() {
    let (_dir, store) = store_with(&["AAA"]);
    let s = ingest(&store, "AAA", &[], "2024-03-01");
    assert_eq!((s.inserted, s.revised, s.unchanged), (0, 0, 0));
}

#[test]
fn test_ingest_actions_when_value_is_invalid_should_fail_validation() {
    let bad = vec![
        split("2024-03-04", 0.0),
        split("2024-03-04", -2.0),
        split("2024-03-04", f64::NAN),
        split("2024-03-04", f64::INFINITY),
        dividend("2024-03-04", -0.5),
        dividend("2024-03-04", 0.0),
        dividend("2024-03-04", f64::NAN),
        dividend("2024-03-04", f64::INFINITY),
    ];
    for a in bad {
        let (_dir, store) = store_with(&["AAA"]);
        let e = store
            .ingest_actions("AAA", std::slice::from_ref(&a), "t", d("2024-03-04"))
            .unwrap_err();
        assert!(matches!(e, MarketError::Validation(_)), "{a:?}: {e:?}");
        assert!(store.actions("AAA", d("2100-01-01")).unwrap().is_empty());
    }
}

// ---------------------------------------------------------------------------------------------------
// Bar versioning
// ---------------------------------------------------------------------------------------------------

/// First ingest inserts with known_from = the bar date, so a backfill ingested on 03-20 is already
/// visible as of the bar's own date (the documented vendor-view limitation).
#[test]
fn test_ingest_bars_when_first_seen_should_insert_and_be_known_from_the_bar_date() {
    let (_dir, store) = store_with(&["AAA"]);
    let s = ingest(
        &store,
        "AAA",
        &[
            bar("2024-03-01", 100.0, 10),
            bar("2024-03-04", 101.0, 11),
            bar("2024-03-05", 102.0, 12),
        ],
        "2024-03-20",
    );
    assert_eq!((s.inserted, s.revised, s.unchanged), (3, 0, 0));
    let as_of_first = bars_of(&store, "AAA", "2024-03-01", Adjustment::Raw);
    assert_eq!(as_of_first.len(), 1);
    assert_close(&as_of_first[0], "2024-03-01", 100.0);
    assert_eq!(
        bars_of(&store, "AAA", "2024-03-04", Adjustment::Raw).len(),
        2
    );
    assert_eq!(
        bars_of(&store, "AAA", "2024-03-20", Adjustment::Raw).len(),
        3
    );
}

#[test]
fn test_ingest_bars_when_reingesting_identical_data_should_write_nothing() {
    let (_dir, store) = store_with(&["AAA"]);
    let data = [
        ohlc("2024-03-01", 99.0, 101.0, 98.0, 100.0, 10),
        ohlc("2024-03-04", 100.0, 102.0, 99.0, 101.0, 11),
    ];
    ingest(&store, "AAA", &data, "2024-03-04");
    let before = store.stats().unwrap();
    let s = ingest(&store, "AAA", &data, "2024-04-01");
    assert_eq!((s.inserted, s.revised, s.unchanged), (0, 0, 2));
    let after = store.stats().unwrap();
    assert_eq!(before.versions, after.versions);
    assert_eq!(before.bars, after.bars);
    // Idempotent at the read side too: as_of between the two ingests is unchanged.
    assert_eq!(
        bars_of(&store, "AAA", "2024-03-10", Adjustment::Raw).len(),
        2
    );
}

/// OHLC within 1e-9 relative counts as equal; a volume difference of 1 does not.
#[test]
fn test_ingest_bars_when_difference_is_below_tolerance_should_be_unchanged_but_volume_change_revises(
) {
    let (_dir, store) = store_with(&["AAA"]);
    ingest(
        &store,
        "AAA",
        &[bar("2024-03-01", 100.0, 1000)],
        "2024-03-01",
    );
    // 100 * (1 + 1e-12) is a relative change of 1e-12 < 1e-9.
    let s = ingest(
        &store,
        "AAA",
        &[bar("2024-03-01", 100.0 * (1.0 + 1e-12), 1000)],
        "2024-03-05",
    );
    assert_eq!((s.inserted, s.revised, s.unchanged), (0, 0, 1));
    let s = ingest(
        &store,
        "AAA",
        &[bar("2024-03-01", 100.0, 1001)],
        "2024-03-06",
    );
    assert_eq!((s.inserted, s.revised, s.unchanged), (0, 1, 0));
    // 1e-6 relative price change is a revision.
    let s = ingest(
        &store,
        "AAA",
        &[bar("2024-03-01", 100.0001, 1001)],
        "2024-03-07",
    );
    assert_eq!((s.inserted, s.revised, s.unchanged), (0, 1, 0));
}

/// close 100 (first seen 03-04) revised to 101 on 03-10: a new version known from 03-10.
#[test]
fn test_ingest_bars_when_value_differs_should_add_a_version_visible_only_from_ingest_date() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest(&store, "AAA", &[bar("2024-03-04", 100.0, 10)], "2024-03-04");
    let s = ingest(&store, "AAA", &[bar("2024-03-04", 101.0, 10)], "2024-03-10");
    assert_eq!((s.inserted, s.revised, s.unchanged), (0, 1, 0));
    let st = store.stats().unwrap();
    assert_eq!((st.bars, st.versions), (1, 2));
    let at = |as_of: &str| closes(&store, "AAA", as_of, Adjustment::Raw);
    assert_eq!(at("2024-03-04"), vec![(d("2024-03-04"), 100.0)]);
    assert_eq!(at("2024-03-09"), vec![(d("2024-03-04"), 100.0)]);
    assert_eq!(at("2024-03-10"), vec![(d("2024-03-04"), 101.0)]);
    assert_eq!(at("2024-12-31"), vec![(d("2024-03-04"), 101.0)]);
}

/// 100 -> 101 (03-10) -> back to 100 (03-15): the third ingest differs from the LATEST version, so it
/// is a new version, and every as_of sees the version current at that time.
#[test]
fn test_ingest_bars_when_value_flips_back_should_compare_against_latest_version() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest(&store, "AAA", &[bar("2024-03-04", 100.0, 10)], "2024-03-04");
    ingest(&store, "AAA", &[bar("2024-03-04", 101.0, 10)], "2024-03-10");
    let s = ingest(&store, "AAA", &[bar("2024-03-04", 100.0, 10)], "2024-03-15");
    assert_eq!((s.inserted, s.revised, s.unchanged), (0, 1, 0));
    assert_eq!(store.stats().unwrap().versions, 3);
    let at = |as_of: &str| closes(&store, "AAA", as_of, Adjustment::Raw)[0].1;
    assert_eq!(
        [at("2024-03-09"), at("2024-03-12"), at("2024-03-15")],
        [100.0, 101.0, 100.0]
    );
}

#[test]
fn test_bars_when_one_date_is_revised_should_leave_other_dates_untouched() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest(
        &store,
        "AAA",
        &[bar("2024-03-04", 100.0, 10), bar("2024-03-05", 110.0, 10)],
        "2024-03-05",
    );
    ingest(&store, "AAA", &[bar("2024-03-04", 105.0, 10)], "2024-03-20");
    assert_eq!(
        closes(&store, "AAA", "2024-03-31", Adjustment::Raw),
        vec![(d("2024-03-04"), 105.0), (d("2024-03-05"), 110.0)]
    );
}

#[test]
fn test_bars_when_a_bar_is_dated_after_as_of_should_not_show_it() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest(
        &store,
        "AAA",
        &[
            bar("2024-03-01", 100.0, 1),
            bar("2024-03-04", 101.0, 1),
            bar("2024-03-05", 102.0, 1),
            bar("2024-03-06", 103.0, 1),
        ],
        "2024-03-06",
    );
    let seen = bars_of(&store, "AAA", "2024-03-04", Adjustment::Raw);
    assert_eq!(
        seen.iter().map(|b| b.date).collect::<Vec<_>>(),
        vec![d("2024-03-01"), d("2024-03-04")]
    );
    assert!(bars_of(&store, "AAA", "2024-02-29", Adjustment::Raw).is_empty());
}

#[test]
fn test_bars_when_range_is_given_should_be_inclusive_ascending_and_limited() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest(
        &store,
        "AAA",
        &[
            bar("2024-03-06", 103.0, 1),
            bar("2024-03-01", 100.0, 1),
            bar("2024-03-05", 102.0, 1),
            bar("2024-03-04", 101.0, 1),
        ],
        "2024-03-06",
    );
    let got = store
        .bars(
            "AAA",
            d("2024-03-04"),
            d("2024-03-05"),
            d("2024-03-31"),
            Adjustment::Raw,
        )
        .unwrap();
    assert_eq!(
        got.iter().map(|b| b.date).collect::<Vec<_>>(),
        vec![d("2024-03-04"), d("2024-03-05")]
    );
    let all = bars_of(&store, "AAA", "2024-03-31", Adjustment::Raw);
    let dates: Vec<_> = all.iter().map(|b| b.date).collect();
    let mut sorted = dates.clone();
    sorted.sort();
    assert_eq!(dates, sorted);
}

#[test]
fn test_bars_when_security_has_no_data_should_return_empty() {
    let (_dir, store) = store_with(&["AAA", "BBB"]);
    ingest(&store, "BBB", &[bar("2024-03-01", 5.0, 1)], "2024-03-01");
    assert!(bars_of(&store, "AAA", "2024-03-31", Adjustment::Raw).is_empty());
}

#[test]
fn test_bars_when_two_securities_exist_should_not_mix_their_rows() {
    let (_dir, store) = store_with(&["AAA", "BBB"]);
    ingest(&store, "AAA", &[bar("2024-03-01", 10.0, 1)], "2024-03-01");
    ingest(&store, "BBB", &[bar("2024-03-01", 20.0, 1)], "2024-03-01");
    ingest_act(&store, "BBB", &[split("2024-03-04", 2.0)], "2024-03-04");
    assert_eq!(
        closes(&store, "AAA", "2024-03-31", Adjustment::Split),
        vec![(d("2024-03-01"), 10.0)]
    );
    assert_eq!(
        closes(&store, "BBB", "2024-03-31", Adjustment::Split),
        vec![(d("2024-03-01"), 10.0)],
        "BBB's split halves BBB only"
    );
    assert!(store.actions("AAA", d("2024-03-31")).unwrap().is_empty());
}

// ---------------------------------------------------------------------------------------------------
// Action versioning
// ---------------------------------------------------------------------------------------------------

/// First-seen action is known from its ex-date, even if ingested later.
#[test]
fn test_ingest_actions_when_first_seen_should_be_known_from_ex_date() {
    let (_dir, store) = store_with(&["AAA"]);
    let s = ingest_act(
        &store,
        "AAA",
        &[split("2024-03-04", 2.0), dividend("2024-03-05", 0.25)],
        "2024-03-20",
    );
    assert_eq!((s.inserted, s.revised, s.unchanged), (2, 0, 0));
    assert!(store.actions("AAA", d("2024-03-03")).unwrap().is_empty());
    assert_eq!(
        store.actions("AAA", d("2024-03-04")).unwrap(),
        vec![split("2024-03-04", 2.0)]
    );
    assert_eq!(
        store.actions("AAA", d("2024-03-31")).unwrap(),
        vec![split("2024-03-04", 2.0), dividend("2024-03-05", 0.25)]
    );
}

#[test]
fn test_ingest_actions_when_reingesting_identical_should_be_unchanged() {
    let (_dir, store) = store_with(&["AAA"]);
    let acts = [split("2024-03-04", 2.0), dividend("2024-03-05", 0.25)];
    ingest_act(&store, "AAA", &acts, "2024-03-05");
    let s = ingest_act(&store, "AAA", &acts, "2024-04-01");
    assert_eq!((s.inserted, s.revised, s.unchanged), (0, 0, 2));
    assert_eq!(store.actions("AAA", d("2024-04-30")).unwrap().len(), 2);
}

/// Split and dividend on the same ex-date are distinct actions (key includes the kind).
#[test]
fn test_ingest_actions_when_split_and_dividend_share_an_ex_date_should_keep_both() {
    let (_dir, store) = store_with(&["AAA"]);
    let s = ingest_act(
        &store,
        "AAA",
        &[split("2024-03-04", 2.0), dividend("2024-03-04", 0.5)],
        "2024-03-04",
    );
    assert_eq!(s.inserted, 2);
    let got = store.actions("AAA", d("2024-03-04")).unwrap();
    assert_eq!(got.len(), 2);
    assert!(got.contains(&split("2024-03-04", 2.0)));
    assert!(got.contains(&dividend("2024-03-04", 0.5)));
}

/// Dividend 1.0 first seen 03-04, corrected to 1.5 on 03-10: a revision visible from 03-10 only.
#[test]
fn test_ingest_actions_when_value_changes_should_revise_from_ingest_date() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest_act(&store, "AAA", &[dividend("2024-03-04", 1.0)], "2024-03-04");
    let s = ingest_act(&store, "AAA", &[dividend("2024-03-04", 1.5)], "2024-03-10");
    assert_eq!((s.inserted, s.revised, s.unchanged), (0, 1, 0));
    assert_eq!(
        store.actions("AAA", d("2024-03-09")).unwrap(),
        vec![dividend("2024-03-04", 1.0)]
    );
    assert_eq!(
        store.actions("AAA", d("2024-03-10")).unwrap(),
        vec![dividend("2024-03-04", 1.5)]
    );
}

/// Revising a split ratio (2.0 -> 3.0 on 03-10) changes adjusted history only from 03-10 on.
#[test]
fn test_bars_when_split_ratio_is_revised_should_adjust_with_the_version_known_as_of() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest(&store, "AAA", &[bar("2024-03-01", 120.0, 10)], "2024-03-01");
    ingest_act(&store, "AAA", &[split("2024-03-04", 2.0)], "2024-03-04");
    ingest_act(&store, "AAA", &[split("2024-03-04", 3.0)], "2024-03-10");
    // 120/2 = 60 as of 03-09; 120/3 = 40 as of 03-10.
    assert_eq!(
        closes(&store, "AAA", "2024-03-09", Adjustment::Split),
        vec![(d("2024-03-01"), 60.0)]
    );
    assert_eq!(
        closes(&store, "AAA", "2024-03-10", Adjustment::Split),
        vec![(d("2024-03-01"), 40.0)]
    );
}

fn count_rows(store: &MarketStore, table: &str) -> String {
    store
        .query_readonly(&format!("SELECT count(*) FROM {table}"), 10)
        .unwrap()
        .rows[0][0]
        .clone()
        .unwrap()
}

/// Dividend 1.0 first seen 03-04, removed on 03-10: absent from 03-10, still present before.
#[test]
fn test_remove_action_when_dividend_is_removed_should_disappear_from_ingest_date() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest(
        &store,
        "AAA",
        &[
            bar("2024-03-01", 100.0, 1),
            bar("2024-03-04", 99.0, 1),
            bar("2024-03-05", 99.0, 1),
        ],
        "2024-03-05",
    );
    ingest_act(&store, "AAA", &[dividend("2024-03-04", 1.0)], "2024-03-04");
    store
        .remove_action("AAA", d("2024-03-04"), ActionTag::Dividend, d("2024-03-10"))
        .unwrap();
    assert_eq!(store.actions("AAA", d("2024-03-09")).unwrap().len(), 1);
    assert!(store.actions("AAA", d("2024-03-10")).unwrap().is_empty());
    assert!(store.actions("AAA", d("2024-12-31")).unwrap().is_empty());
    assert_eq!(
        count_rows(&store, "corporate_actions"),
        "2",
        "original + tombstone version"
    );
    // Total before the removal: 03-01 close 100 * f (c_prev = 100, f = 1 - 1/100 = 0.99) = 99.
    let before = bars_of(&store, "AAA", "2024-03-09", Adjustment::Total);
    assert_close(&before[0], "2024-03-01", 99.0);
    // After the removal Total equals Split (no dividend adjustment).
    assert_eq!(
        closes(&store, "AAA", "2024-03-10", Adjustment::Total),
        closes(&store, "AAA", "2024-03-10", Adjustment::Split)
    );
}

/// 2:1 split ex 03-04 on a 03-01 close of 100: Split-adjusted 50 while the split is known; removed on
/// 03-10 the series is raw (100) again from then on; re-added on 03-15 it is 50 again from 03-15.
#[test]
fn test_remove_action_when_split_is_removed_and_re_added_should_change_adjusted_series_by_as_of() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest(
        &store,
        "AAA",
        &[bar("2024-03-01", 100.0, 10), bar("2024-03-04", 51.0, 20)],
        "2024-03-05",
    );
    ingest_act(&store, "AAA", &[split("2024-03-04", 2.0)], "2024-03-04");
    store
        .remove_action("AAA", d("2024-03-04"), ActionTag::Split, d("2024-03-10"))
        .unwrap();
    let first = |as_of: &str| closes(&store, "AAA", as_of, Adjustment::Split)[0].1;
    assert_eq!(first("2024-03-09"), 50.0);
    assert_eq!(first("2024-03-10"), 100.0);
    assert_eq!(first("2024-03-14"), 100.0);
    assert!(store.actions("AAA", d("2024-03-14")).unwrap().is_empty());
    // Re-adding is a normal revision.
    ingest_act(&store, "AAA", &[split("2024-03-04", 2.0)], "2024-03-15");
    assert_eq!(first("2024-03-14"), 100.0);
    assert_eq!(first("2024-03-15"), 50.0);
    assert_eq!(
        store.actions("AAA", d("2024-03-15")).unwrap(),
        vec![split("2024-03-04", 2.0)]
    );
}

/// Removal is per (ex_date, kind): removing the dividend keeps the split of the same day.
#[test]
fn test_remove_action_when_split_and_dividend_share_a_date_should_remove_only_that_kind() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest_act(
        &store,
        "AAA",
        &[split("2024-03-04", 2.0), dividend("2024-03-04", 0.5)],
        "2024-03-04",
    );
    store
        .remove_action("AAA", d("2024-03-04"), ActionTag::Dividend, d("2024-03-10"))
        .unwrap();
    assert_eq!(
        store.actions("AAA", d("2024-03-10")).unwrap(),
        vec![split("2024-03-04", 2.0)]
    );
}

/// Same-day removal: the tombstone's known_from equals the original's, so it replaces it in place.
#[test]
fn test_remove_action_when_done_on_the_day_it_was_added_should_replace_in_place() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest_act(&store, "AAA", &[dividend("2024-03-04", 1.0)], "2024-03-04");
    store
        .remove_action("AAA", d("2024-03-04"), ActionTag::Dividend, d("2024-03-04"))
        .unwrap();
    assert!(store.actions("AAA", d("2024-03-04")).unwrap().is_empty());
    assert_eq!(
        count_rows(&store, "corporate_actions"),
        "1",
        "no duplicate key"
    );
}

#[test]
fn test_remove_action_when_security_is_unknown_should_fail_with_unknown_security() {
    let (_dir, store) = store_with(&["AAA"]);
    let e = store
        .remove_action("NOPE", d("2024-03-04"), ActionTag::Split, d("2024-03-10"))
        .unwrap_err();
    assert!(matches!(e, MarketError::UnknownSecurity(_)), "{e:?}");
}

// ---------------------------------------------------------------------------------------------------
// Same-day revisions replace in place (R2)
// ---------------------------------------------------------------------------------------------------

/// A provisional bar ingested on its own date, then corrected the same day: one version, corrected values.
#[test]
fn test_ingest_bars_when_corrected_on_the_same_day_should_replace_the_version_in_place() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest(
        &store,
        "AAA",
        &[ohlc("2024-03-04", 99.0, 101.0, 98.0, 100.0, 10)],
        "2024-03-04",
    );
    let before = store.stats().unwrap();
    let s = ingest(
        &store,
        "AAA",
        &[ohlc("2024-03-04", 99.5, 102.0, 98.5, 101.0, 12)],
        "2024-03-04",
    );
    assert_eq!((s.inserted, s.revised, s.unchanged), (0, 1, 0));
    let after = store.stats().unwrap();
    assert_eq!((after.bars, after.versions), (before.bars, before.versions));
    assert_eq!(after.versions, 1);
    let got = bars_of(&store, "AAA", "2024-03-04", Adjustment::Raw);
    assert_eq!(got.len(), 1);
    assert_adj(&got[0], "2024-03-04", 99.5, 102.0, 98.5, 101.0, 12.0);
}

/// A later same-day write wins over an earlier one, and writing the first values back is also a revision.
#[test]
fn test_ingest_bars_when_written_several_times_in_a_day_should_keep_the_last_write() {
    let (_dir, store) = store_with(&["AAA"]);
    for (close, vol) in [(100.0, 10u64), (101.0, 11), (102.0, 12), (100.0, 10)] {
        ingest(
            &store,
            "AAA",
            &[bar("2024-03-04", close, vol)],
            "2024-03-04",
        );
    }
    assert_eq!(store.stats().unwrap().versions, 1);
    assert_eq!(
        closes(&store, "AAA", "2024-03-04", Adjustment::Raw),
        vec![(d("2024-03-04"), 100.0)]
    );
}

/// Revision on a later day still creates a new version; a same-day correction of THAT revision replaces
/// only it, leaving the original version (as_of before it) intact.
#[test]
fn test_ingest_bars_when_a_later_revision_is_corrected_the_same_day_should_keep_older_versions() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest(&store, "AAA", &[bar("2024-03-04", 100.0, 10)], "2024-03-04");
    ingest(&store, "AAA", &[bar("2024-03-04", 101.0, 10)], "2024-03-10");
    ingest(&store, "AAA", &[bar("2024-03-04", 103.0, 10)], "2024-03-10");
    assert_eq!(store.stats().unwrap().versions, 2);
    let at = |as_of: &str| closes(&store, "AAA", as_of, Adjustment::Raw)[0].1;
    assert_eq!(at("2024-03-09"), 100.0);
    assert_eq!(at("2024-03-10"), 103.0);
}

/// A revision can never get a known_from earlier than the latest version's: an out-of-order ingest dated
/// 03-05 after one dated 03-10 replaces the 03-10 version; it never rewrites what was visible at 03-09.
#[test]
fn test_ingest_bars_when_ingest_date_goes_backwards_should_not_rewrite_earlier_history() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest(&store, "AAA", &[bar("2024-03-04", 100.0, 10)], "2024-03-04");
    ingest(&store, "AAA", &[bar("2024-03-04", 101.0, 10)], "2024-03-10");
    ingest(&store, "AAA", &[bar("2024-03-04", 102.0, 10)], "2024-03-05");
    let at = |as_of: &str| closes(&store, "AAA", as_of, Adjustment::Raw)[0].1;
    assert_eq!(at("2024-03-04"), 100.0);
    assert_eq!(
        at("2024-03-09"),
        100.0,
        "history before the latest version is untouched"
    );
    assert_eq!(at("2024-03-10"), 102.0);
    assert_eq!(store.stats().unwrap().versions, 2);
}

/// Dividend corrected the same day it was first seen: one stored version, corrected amount.
/// Also covers an early announcement (ingested 03-01 for ex 03-04, known_from = 03-04) corrected on 03-02.
#[test]
fn test_ingest_actions_when_corrected_on_the_same_day_should_replace_the_version_in_place() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest_act(&store, "AAA", &[dividend("2024-03-04", 1.0)], "2024-03-04");
    let s = ingest_act(&store, "AAA", &[dividend("2024-03-04", 1.5)], "2024-03-04");
    assert_eq!((s.inserted, s.revised, s.unchanged), (0, 1, 0));
    assert_eq!(count_rows(&store, "corporate_actions"), "1");
    assert_eq!(
        store.actions("AAA", d("2024-03-04")).unwrap(),
        vec![dividend("2024-03-04", 1.5)]
    );
    ingest_act(&store, "AAA", &[split("2024-03-08", 2.0)], "2024-03-01");
    ingest_act(&store, "AAA", &[split("2024-03-08", 3.0)], "2024-03-02");
    assert_eq!(count_rows(&store, "corporate_actions"), "2");
    let got = store.actions("AAA", d("2024-03-08")).unwrap();
    assert!(got.contains(&split("2024-03-08", 3.0)) && !got.contains(&split("2024-03-08", 2.0)));
}

#[test]
fn test_actions_when_ex_date_is_after_as_of_should_not_be_visible() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest_act(
        &store,
        "AAA",
        &[split("2024-03-04", 2.0), dividend("2024-06-03", 0.5)],
        "2024-06-03",
    );
    assert_eq!(store.actions("AAA", d("2024-05-31")).unwrap().len(), 1);
    assert_eq!(store.actions("AAA", d("2024-06-03")).unwrap().len(), 2);
}

#[test]
fn test_actions_when_listed_should_be_ordered_by_ex_date() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest_act(
        &store,
        "AAA",
        &[
            dividend("2024-06-03", 0.5),
            split("2024-03-04", 2.0),
            dividend("2024-04-01", 0.1),
        ],
        "2024-06-03",
    );
    let dates: Vec<_> = store
        .actions("AAA", d("2024-12-31"))
        .unwrap()
        .iter()
        .map(|a| a.ex_date)
        .collect();
    assert_eq!(
        dates,
        vec![d("2024-03-04"), d("2024-04-01"), d("2024-06-03")]
    );
}

// ---------------------------------------------------------------------------------------------------
// Adjustment on read (hand-computed numbers)
// ---------------------------------------------------------------------------------------------------

/// 2:1 split ex 03-04. Raw closes: 03-01 100 (v10), 03-04 51 (v22), 03-05 52 (v20).
/// Split mode: 03-01 -> 50, vol 20; later bars untouched.
#[test]
fn test_bars_when_mode_is_split_should_apply_known_splits() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest(
        &store,
        "AAA",
        &[
            bar("2024-03-01", 100.0, 10),
            bar("2024-03-04", 51.0, 22),
            bar("2024-03-05", 52.0, 20),
        ],
        "2024-03-05",
    );
    ingest_act(&store, "AAA", &[split("2024-03-04", 2.0)], "2024-03-05");
    let out = bars_of(&store, "AAA", "2024-03-31", Adjustment::Split);
    assert_adj(&out[0], "2024-03-01", 50.0, 50.0, 50.0, 50.0, 20.0);
    assert_adj(&out[1], "2024-03-04", 51.0, 51.0, 51.0, 51.0, 22.0);
    assert_adj(&out[2], "2024-03-05", 52.0, 52.0, 52.0, 52.0, 20.0);
    let raw = bars_of(&store, "AAA", "2024-03-31", Adjustment::Raw);
    assert_adj(&raw[0], "2024-03-01", 100.0, 100.0, 100.0, 100.0, 10.0);
}

/// A split with ex-date after as_of is invisible: as of 03-03 the bar is raw (100), as of 03-04 it is 50.
#[test]
fn test_bars_when_split_ex_date_is_after_as_of_should_return_unadjusted_prices() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest(
        &store,
        "AAA",
        &[bar("2024-03-01", 100.0, 10), bar("2024-03-04", 51.0, 22)],
        "2024-03-05",
    );
    ingest_act(&store, "AAA", &[split("2024-03-04", 2.0)], "2024-03-05");
    assert_eq!(
        closes(&store, "AAA", "2024-03-03", Adjustment::Split),
        vec![(d("2024-03-01"), 100.0)]
    );
    assert_eq!(
        closes(&store, "AAA", "2024-03-04", Adjustment::Split)[0],
        (d("2024-03-01"), 50.0)
    );
}

/// Dividend 1.0 ex 03-04, c_prev (03-01 close) = 100 -> f = 0.99. Total on 03-01 = 99; on/after ex: 99.
#[test]
fn test_bars_when_mode_is_total_should_apply_known_dividends() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest(
        &store,
        "AAA",
        &[bar("2024-03-01", 100.0, 10), bar("2024-03-04", 99.0, 10)],
        "2024-03-04",
    );
    ingest_act(&store, "AAA", &[dividend("2024-03-04", 1.0)], "2024-03-04");
    let total = bars_of(&store, "AAA", "2024-03-31", Adjustment::Total);
    assert_close(&total[0], "2024-03-01", 99.0);
    assert_close(&total[1], "2024-03-04", 99.0);
    let split_only = bars_of(&store, "AAA", "2024-03-31", Adjustment::Split);
    assert_close(&split_only[0], "2024-03-01", 100.0);
    // Dividend not yet known as of 03-03: Total == Raw on 03-01.
    let early = bars_of(&store, "AAA", "2024-03-03", Adjustment::Total);
    assert_close(&early[0], "2024-03-01", 100.0);
}

// ---------------------------------------------------------------------------------------------------
// cross_section
// ---------------------------------------------------------------------------------------------------

#[test]
fn test_cross_section_when_several_securities_trade_should_return_one_row_each() {
    let (_dir, store) = store_with(&["AAA", "BBB", "CCC", "DDD"]);
    ingest(
        &store,
        "AAA",
        &[bar("2024-03-01", 10.0, 1), bar("2024-03-04", 11.0, 1)],
        "2024-03-04",
    );
    ingest(&store, "BBB", &[bar("2024-03-04", 20.0, 2)], "2024-03-04");
    // CCC has no bar on 03-04 (only an earlier one): no forward fill.
    ingest(&store, "CCC", &[bar("2024-03-01", 30.0, 3)], "2024-03-04");
    // DDD only trades on 03-05, after the requested date.
    ingest(&store, "DDD", &[bar("2024-03-05", 40.0, 4)], "2024-03-05");
    let mut rows = store
        .cross_section(d("2024-03-04"), d("2024-03-31"), Adjustment::Raw)
        .unwrap();
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    let ids: Vec<&str> = rows.iter().map(|r| r.0.as_str()).collect();
    assert_eq!(ids, vec!["AAA", "BBB"]);
    assert_close(&rows[0].1, "2024-03-04", 11.0);
    assert_close(&rows[1].1, "2024-03-04", 20.0);
}

/// Adjustment is relative to as_of: AAA 03-01 close 100, split 2:1 ex 03-04. Cross-section for 03-01 as of
/// 03-31 is 50 (Split), as of 03-03 it is 100 (split not yet visible). A revised bar picks the version
/// known as_of.
#[test]
fn test_cross_section_when_mode_and_as_of_vary_should_adjust_and_version_like_bars() {
    let (_dir, store) = store_with(&["AAA", "BBB"]);
    ingest(&store, "AAA", &[bar("2024-03-01", 100.0, 10)], "2024-03-01");
    ingest(&store, "BBB", &[bar("2024-03-01", 7.0, 10)], "2024-03-01");
    ingest(&store, "BBB", &[bar("2024-03-01", 8.0, 10)], "2024-03-20");
    ingest_act(&store, "AAA", &[split("2024-03-04", 2.0)], "2024-03-04");
    let at = |as_of: &str, mode: Adjustment| {
        let mut r = store
            .cross_section(d("2024-03-01"), d(as_of), mode)
            .unwrap();
        r.sort_by(|a, b| a.0.cmp(&b.0));
        r.into_iter()
            .map(|(id, b)| (id, b.close))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        at("2024-03-31", Adjustment::Split),
        vec![("AAA".to_string(), 50.0), ("BBB".to_string(), 8.0)]
    );
    assert_eq!(
        at("2024-03-03", Adjustment::Split),
        vec![("AAA".to_string(), 100.0), ("BBB".to_string(), 7.0)]
    );
    assert_eq!(
        at("2024-03-31", Adjustment::Raw),
        vec![("AAA".to_string(), 100.0), ("BBB".to_string(), 8.0)]
    );
}

#[test]
fn test_cross_section_when_nothing_traded_that_day_should_be_empty() {
    let (_dir, store) = store_with(&["AAA"]);
    ingest(&store, "AAA", &[bar("2024-03-01", 10.0, 1)], "2024-03-01");
    let rows = store
        .cross_section(d("2024-03-02"), d("2024-03-31"), Adjustment::Raw)
        .unwrap();
    assert!(rows.is_empty());
}

// ---------------------------------------------------------------------------------------------------
// stats
// ---------------------------------------------------------------------------------------------------

#[test]
fn test_stats_when_store_is_empty_should_be_all_zero_with_no_date_range() {
    let (_dir, store) = store_with(&[]);
    let s = store.stats().unwrap();
    assert_eq!((s.securities, s.bars, s.versions), (0, 0, 0));
    assert_eq!((s.first_date, s.last_date), (None, None));
    assert!(s.file_bytes > 0, "an opened store has a non-empty file");
}

#[test]
fn test_stats_when_data_and_revisions_exist_should_count_keys_versions_and_range() {
    let (_dir, store) = store_with(&["AAA", "BBB"]);
    ingest(
        &store,
        "AAA",
        &[
            bar("2024-03-01", 10.0, 1),
            bar("2024-03-04", 11.0, 1),
            bar("2024-03-05", 12.0, 1),
        ],
        "2024-03-05",
    );
    ingest(&store, "BBB", &[bar("2024-02-28", 5.0, 1)], "2024-03-05");
    ingest(&store, "AAA", &[bar("2024-03-04", 11.5, 1)], "2024-03-10"); // revision
    let s = store.stats().unwrap();
    assert_eq!(s.securities, 2);
    assert_eq!(s.bars, 4, "distinct (security, date) keys");
    assert_eq!(s.versions, 5, "all stored versions");
    assert_eq!(s.first_date, Some(d("2024-02-28")));
    assert_eq!(s.last_date, Some(d("2024-03-05")));
    assert!(s.file_bytes > 0);
}

// ---------------------------------------------------------------------------------------------------
// Property: point-in-time reads equal a store built from ingests up to D
// ---------------------------------------------------------------------------------------------------

#[derive(Clone)]
struct Op {
    on: NaiveDate,
    bars: Vec<RawBar>,
    actions: Vec<CorporateAction>,
    /// (ex_date, is_split) removed via `remove_action` after the actions of this op are ingested.
    removals: Vec<(NaiveDate, bool)>,
}

fn tag(a: &CorporateAction) -> (NaiveDate, u8, u64) {
    match a.kind {
        ActionKind::Split { ratio } => (a.ex_date, 0, ratio.to_bits()),
        ActionKind::Dividend { amount } => (a.ex_date, 1, amount.to_bits()),
    }
}

/// Live-ingestion sequences only (see the note on the test): every op, dated `on = base + 5 * (k + 1)`,
///  - adds one NEW bar dated `on` (first ingest on the bar's own date),
///  - re-sends some earlier bars with a value from a tiny set (unchanged or revised),
///  - maybe announces a NEW action with ex-date in `on ..= on + 3`,
///  - maybe re-sends an earlier action with another value (or removes one via remove_action).
fn gen_ops(seed: u64, n_ops: usize) -> Vec<Op> {
    let mut rng = Rng(seed.wrapping_mul(7919) + 1);
    let base = d("2024-01-01");
    let closes_set = [100.0, 101.5, 103.0, 98.0];
    let mut dates: Vec<NaiveDate> = Vec::new();
    // (ex_date, is_split) -> sent before; `live` tracks which may be removed.
    let mut sent: Vec<(NaiveDate, bool)> = Vec::new();
    let mut live: HashSet<(NaiveDate, bool)> = HashSet::new();
    let mut ops = Vec::new();
    for k in 0..n_ops {
        let on = plus_days(base, 5 * (k as u64 + 1));
        let mut bars = vec![RawBar {
            date: on,
            open: 100.0,
            high: 104.0,
            low: 97.0,
            close: rng.pick(&closes_set),
            volume: rng.pick(&[1000u64, 2000]),
        }];
        for &dt in &dates {
            if rng.chance(0.35) {
                bars.push(RawBar {
                    date: dt,
                    open: 100.0,
                    high: 104.0,
                    low: 97.0,
                    close: rng.pick(&closes_set),
                    volume: rng.pick(&[1000u64, 2000]),
                });
            }
        }
        dates.push(on);
        let mut actions: Vec<CorporateAction> = Vec::new();
        let mut removals: Vec<(NaiveDate, bool)> = Vec::new();
        let mut used: HashSet<(NaiveDate, bool)> = HashSet::new();
        if rng.chance(0.45) {
            let ex = plus_days(on, rng.below(4) as u64);
            let is_split = rng.chance(0.4);
            if !sent.contains(&(ex, is_split)) {
                let kind = if is_split {
                    ActionKind::Split {
                        ratio: rng.pick(&[2.0, 0.5, 3.0]),
                    }
                } else {
                    ActionKind::Dividend {
                        amount: rng.pick(&[0.5, 1.0]),
                    }
                };
                sent.push((ex, is_split));
                live.insert((ex, is_split));
                used.insert((ex, is_split));
                actions.push(CorporateAction { ex_date: ex, kind });
            }
        }
        if rng.chance(0.4) && !sent.is_empty() {
            let (ex, is_split) = sent[rng.below(sent.len())];
            if !used.contains(&(ex, is_split)) {
                if live.contains(&(ex, is_split)) && rng.chance(0.4) {
                    live.remove(&(ex, is_split));
                    removals.push((ex, is_split));
                } else {
                    let kind = if is_split {
                        ActionKind::Split {
                            ratio: rng.pick(&[2.0, 0.5, 3.0]),
                        }
                    } else {
                        ActionKind::Dividend {
                            amount: rng.pick(&[0.5, 1.0, 1.5]),
                        }
                    };
                    live.insert((ex, is_split));
                    actions.push(CorporateAction { ex_date: ex, kind });
                }
            }
        }
        ops.push(Op {
            on,
            bars,
            actions,
            removals,
        });
    }
    ops
}

fn apply(store: &MarketStore, ops: &[Op]) {
    for op in ops {
        store.ingest_bars("AAA", &op.bars, "t", op.on).unwrap();
        if !op.actions.is_empty() {
            store
                .ingest_actions("AAA", &op.actions, "t", op.on)
                .unwrap();
        }
        for &(ex, is_split) in &op.removals {
            let tag = if is_split {
                ActionTag::Split
            } else {
                ActionTag::Dividend
            };
            store.remove_action("AAA", ex, tag, op.on).unwrap();
        }
    }
}

/// Spec 3 property: for random ingest sequences, `bars(as_of = D)` equals what a store built only from
/// the ingests dated <= D returns (also for `actions` and every adjustment mode).
///
/// Spec note: this holds only for LIVE ingestion (a bar's first ingest happens on or before its own
/// date). A backfilled bar (first ingested after its date) has known_from = its date by 2.3, so the full
/// store shows it as of D while a store of "ingests <= D" does not contain it at all; and a revision with
/// ingest date <= the existing version's known_from would collide on the key (security, date, known_from).
/// The generator therefore sends new bars/actions on or before their own dates and revisions strictly
/// later (the 5-day spacing keeps ex-dates <= on + 3 before the next ingest).
#[test]
fn test_property_as_of_reads_should_equal_a_store_built_from_ingests_up_to_that_date() {
    let n_ops = 7;
    for seed in 0..10u64 {
        let ops = gen_ops(seed, n_ops);
        let (_d1, full) = store_with(&["AAA"]);
        apply(&full, &ops);
        let last = plus_days(ops[n_ops - 1].on, 30);
        for k in 0..n_ops {
            let (_d2, prefix) = store_with(&["AAA"]);
            apply(&prefix, &ops[..=k]);
            // D = the ingest date itself, and 3 days later (still before the next ingest).
            for as_of in [ops[k].on, plus_days(ops[k].on, 3)] {
                for mode in [Adjustment::Raw, Adjustment::Split, Adjustment::Total] {
                    let a = full
                        .bars("AAA", d("2000-01-01"), last, as_of, mode)
                        .unwrap();
                    let b = prefix
                        .bars("AAA", d("2000-01-01"), last, as_of, mode)
                        .unwrap();
                    assert_eq!(a, b, "seed {seed} k {k} as_of {as_of} mode {mode:?}");
                }
                let mut a: Vec<_> = full
                    .actions("AAA", as_of)
                    .unwrap()
                    .iter()
                    .map(tag)
                    .collect();
                let mut b: Vec<_> = prefix
                    .actions("AAA", as_of)
                    .unwrap()
                    .iter()
                    .map(tag)
                    .collect();
                a.sort();
                b.sort();
                assert_eq!(a, b, "seed {seed} k {k} as_of {as_of}: actions");
            }
        }
    }
}

// ---------------------------------------------------------------------------------------------------
// V5: one open per path per process
// ---------------------------------------------------------------------------------------------------

#[test]
fn test_open_when_path_is_already_open_should_fail_with_already_open_until_dropped() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("market.duckdb");
    let first = MarketStore::open(&path).unwrap();
    let e = MarketStore::open(&path).unwrap_err();
    assert!(matches!(e, MarketError::AlreadyOpen(_)), "{e:?}");
    let e = MarketStore::open_read_only(&path).unwrap_err();
    assert!(matches!(e, MarketError::AlreadyOpen(_)), "{e:?}");
    // The same file under another spelling is still the same path.
    let alias = dir.path().join(".").join("market.duckdb");
    let e = MarketStore::open(&alias).unwrap_err();
    assert!(matches!(e, MarketError::AlreadyOpen(_)), "{e:?}");
    // The failed attempts did not disturb the first store.
    first.upsert_security(&stock("AAA")).unwrap();
    drop(first);
    let again = MarketStore::open(&path).unwrap();
    assert_eq!(again.securities().unwrap().len(), 1);
}

#[test]
fn test_open_read_only_when_path_is_already_open_read_only_should_fail_with_already_open() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("market.duckdb");
    drop(MarketStore::open(&path).unwrap());
    let ro = MarketStore::open_read_only(&path).unwrap();
    let e = MarketStore::open_read_only(&path).unwrap_err();
    assert!(matches!(e, MarketError::AlreadyOpen(_)), "{e:?}");
    let e = MarketStore::open(&path).unwrap_err();
    assert!(matches!(e, MarketError::AlreadyOpen(_)), "{e:?}");
    drop(ro);
    drop(MarketStore::open_read_only(&path).unwrap());
}

#[test]
fn test_open_when_paths_differ_should_be_independent() {
    let dir = TempDir::new().unwrap();
    let a = MarketStore::open(&dir.path().join("a.duckdb")).unwrap();
    let b = MarketStore::open(&dir.path().join("b.duckdb")).unwrap();
    a.upsert_security(&stock("AAA")).unwrap();
    assert_eq!(a.securities().unwrap().len(), 1);
    assert!(b.securities().unwrap().is_empty());
}

// ---------------------------------------------------------------------------------------------------
// V8: split ratio bounds
// ---------------------------------------------------------------------------------------------------

#[test]
fn test_ingest_actions_when_split_ratio_is_outside_bounds_should_fail_validation() {
    for ratio in [1e-7, 9.9e-7, 1_000_001.0, 2e6, 1e300] {
        let (_dir, store) = store_with(&["AAA"]);
        let e = store
            .ingest_actions("AAA", &[split("2024-03-04", ratio)], "t", d("2024-03-04"))
            .unwrap_err();
        assert!(matches!(e, MarketError::Validation(_)), "{ratio}: {e:?}");
        assert!(store.actions("AAA", d("2100-01-01")).unwrap().is_empty());
    }
}

#[test]
fn test_ingest_actions_when_split_ratio_is_on_the_bounds_should_be_accepted() {
    for ratio in [1e-6, 1e6, 0.5, 2.0] {
        let (_dir, store) = store_with(&["AAA"]);
        ingest_act(&store, "AAA", &[split("2024-03-04", ratio)], "2024-03-04");
        assert_eq!(store.actions("AAA", d("2024-03-04")).unwrap().len(), 1);
    }
}

// ---------------------------------------------------------------------------------------------------
// V10: SchemaTooNew leaves the file untouched
// ---------------------------------------------------------------------------------------------------

fn db_with_future_schema(dir: &TempDir) -> std::path::PathBuf {
    let path = dir.path().join("market.duckdb");
    drop(MarketStore::open(&path).unwrap());
    let conn = duckdb::Connection::open(&path).unwrap();
    conn.execute_batch("INSERT INTO schema_version (version) VALUES (99)")
        .unwrap();
    drop(conn);
    path
}

fn snapshot(path: &std::path::Path) -> (Vec<u8>, bool) {
    let wal = path.with_file_name("market.duckdb.wal");
    (std::fs::read(path).unwrap(), wal.exists())
}

#[test]
fn test_open_when_schema_is_newer_should_fail_with_schema_too_new_and_not_touch_the_file() {
    let dir = TempDir::new().unwrap();
    let path = db_with_future_schema(&dir);
    let before = snapshot(&path);
    let e = MarketStore::open(&path).unwrap_err();
    assert!(
        matches!(e, MarketError::SchemaTooNew { found: 99, .. }),
        "{e:?}"
    );
    assert_eq!(
        snapshot(&path),
        before,
        "a refused open must not modify the file"
    );
    // The refusal released the path: a second attempt reports the same error, not AlreadyOpen.
    let e = MarketStore::open(&path).unwrap_err();
    assert!(matches!(e, MarketError::SchemaTooNew { .. }), "{e:?}");
}

#[test]
fn test_open_read_only_when_schema_is_newer_should_fail_with_schema_too_new_and_not_touch_the_file()
{
    let dir = TempDir::new().unwrap();
    let path = db_with_future_schema(&dir);
    let before = snapshot(&path);
    let e = MarketStore::open_read_only(&path).unwrap_err();
    assert!(
        matches!(e, MarketError::SchemaTooNew { found: 99, .. }),
        "{e:?}"
    );
    assert_eq!(snapshot(&path), before);
    let e = MarketStore::open_read_only(&path).unwrap_err();
    assert!(matches!(e, MarketError::SchemaTooNew { .. }), "{e:?}");
}

// ---------------------------------------------------------------------------------------------------
// Review round 2 (W3, W4): one open per FILE (device + inode), symlinks, `~`, reserved stems
// ---------------------------------------------------------------------------------------------------

#[test]
fn test_open_when_a_hard_link_to_an_open_store_is_opened_should_fail_with_already_open() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("market.duckdb");
    // A FRESH store: the file is created by this open, and a link made afterwards must still collide.
    let first = MarketStore::open(&path).unwrap();
    let hard = dir.path().join("hard.duckdb");
    std::fs::hard_link(&path, &hard).unwrap();
    let e = MarketStore::open(&hard).unwrap_err();
    assert!(matches!(e, MarketError::AlreadyOpen(_)), "{e:?}");
    let e = MarketStore::open_read_only(&hard).unwrap_err();
    assert!(matches!(e, MarketError::AlreadyOpen(_)), "{e:?}");
    first.upsert_security(&stock("AAA")).unwrap();
    drop(first);
    // Released: the link opens and sees the same data.
    let via_link = MarketStore::open(&hard).unwrap();
    assert_eq!(via_link.securities().unwrap().len(), 1);
}

#[test]
fn test_open_when_a_hard_link_is_made_to_an_existing_store_should_still_collide() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("market.duckdb");
    drop(MarketStore::open(&path).unwrap());
    let hard = dir.path().join("hard.duckdb");
    std::fs::hard_link(&path, &hard).unwrap();
    let first = MarketStore::open(&path).unwrap();
    for e in [
        MarketStore::open(&hard).unwrap_err(),
        MarketStore::open_read_only(&hard).unwrap_err(),
    ] {
        assert!(matches!(e, MarketError::AlreadyOpen(_)), "{e:?}");
    }
    drop(first);
    // And the other way round: opened through the link, the original name collides.
    let via_link = MarketStore::open(&hard).unwrap();
    let e = MarketStore::open(&path).unwrap_err();
    assert!(matches!(e, MarketError::AlreadyOpen(_)), "{e:?}");
    drop(via_link);
}

/// Only meaningful on a case-insensitive file system (default macOS): detected by probing at run time.
#[test]
fn test_open_when_path_differs_only_in_case_should_fail_with_already_open_on_case_insensitive_fs() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("CaseProbe.tmp"), b"x").unwrap();
    if !dir.path().join("caseprobe.TMP").exists() {
        eprintln!("note: temp dir is on a case-sensitive file system; case-variant test skipped");
        return;
    }
    let path = dir.path().join("market.duckdb");
    let first = MarketStore::open(&path).unwrap();
    for variant in ["MARKET.duckdb", "Market.DuckDB"] {
        let e = MarketStore::open(&dir.path().join(variant)).unwrap_err();
        assert!(matches!(e, MarketError::AlreadyOpen(_)), "{variant}: {e:?}");
        let e = MarketStore::open_read_only(&dir.path().join(variant)).unwrap_err();
        assert!(matches!(e, MarketError::AlreadyOpen(_)), "{variant}: {e:?}");
    }
    drop(first);
}

#[cfg(unix)]
#[test]
fn test_open_when_path_is_a_symlink_to_the_store_should_open_it_and_collide_while_open() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("market.duckdb");
    drop(MarketStore::open(&path).unwrap());
    let link = dir.path().join("link.duckdb");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    // Original closed: the symlink opens, and writes land in the real file.
    let via_link = MarketStore::open(&link).unwrap();
    via_link.upsert_security(&stock("AAA")).unwrap();
    // While open through the link, both names collide.
    for p in [&path, &link] {
        let e = MarketStore::open(p).unwrap_err();
        assert!(matches!(e, MarketError::AlreadyOpen(_)), "{p:?}: {e:?}");
    }
    drop(via_link);
    assert_eq!(
        MarketStore::open(&path)
            .unwrap()
            .securities()
            .unwrap()
            .len(),
        1
    );
    // Original open: the symlink collides, in both modes.
    let orig = MarketStore::open(&path).unwrap();
    for e in [
        MarketStore::open(&link).unwrap_err(),
        MarketStore::open_read_only(&link).unwrap_err(),
    ] {
        assert!(matches!(e, MarketError::AlreadyOpen(_)), "{e:?}");
    }
    drop(orig);
}

/// The CLI expands `~` before calling, so a library path starting with `~` is a mistake, not a folder
/// named `~`. Nothing may be created. (Cleans up after itself in case the check is missing.)
#[test]
fn test_open_when_path_starts_with_tilde_should_fail_validation_and_create_nothing() {
    let literal = std::path::Path::new("~ghost_alpha_w3_probe");
    let nested = std::path::Path::new("~/ghost_alpha_w3_probe");
    let tilde_existed = std::path::Path::new("~").exists();
    assert!(!literal.exists());
    for p in [
        literal.join("market.duckdb"),
        nested.join("market.duckdb"),
        std::path::PathBuf::from("~/market.duckdb"),
    ] {
        let r = MarketStore::open(&p);
        let created = literal.exists()
            || nested.exists()
            || (!tilde_existed && std::path::Path::new("~").exists());
        let _ = std::fs::remove_dir_all(literal);
        let _ = std::fs::remove_dir_all(nested);
        if !tilde_existed {
            let _ = std::fs::remove_dir_all("~");
        }
        assert!(matches!(r, Err(MarketError::Validation(_))), "{p:?}: {r:?}");
        assert!(
            !created,
            "{p:?}: a literal `~` folder was created in the cwd"
        );
    }
}

/// `memory` is DuckDB's own catalog name, and the console relies on the store being `market`.
#[test]
fn test_open_when_file_stem_is_memory_should_fail_validation_and_create_nothing() {
    let dir = TempDir::new().unwrap();
    for name in ["memory.duckdb", "memory.db", "memory"] {
        let path = dir.path().join(name);
        let e = MarketStore::open(&path).unwrap_err();
        assert!(matches!(e, MarketError::Validation(_)), "{name}: {e:?}");
        assert!(!path.exists(), "{name} must not be created");
    }
    // Other stems are fine.
    drop(MarketStore::open(&dir.path().join("memory2.duckdb")).unwrap());
}

// ---------------------------------------------------------------------------------------------------
// Review round 3 (X2, X5): creation race and `memory` behind a symlink
// ---------------------------------------------------------------------------------------------------

/// Two threads release together and open the SAME new file under two spellings. Exactly one wins, the
/// loser gets `AlreadyOpen` (not a database lock error), a third open while the winner lives is refused
/// under both spellings, and once the winner is dropped a fresh open succeeds.
fn race_two_spellings(dir: &std::path::Path, spell_a: &str, spell_b: &str, rounds: usize) {
    use std::sync::{Arc, Barrier};
    for round in 0..rounds {
        let sub = dir.join(format!("r{round}"));
        std::fs::create_dir(&sub).unwrap();
        let (a, b) = (sub.join(spell_a), sub.join(spell_b));
        let barrier = Arc::new(Barrier::new(2));
        let handles: Vec<_> = [a.clone(), b.clone()]
            .into_iter()
            .map(|p| {
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    barrier.wait();
                    MarketStore::open(&p)
                })
            })
            .collect();
        let results: Vec<Result<MarketStore, MarketError>> =
            handles.into_iter().map(|h| h.join().unwrap()).collect();
        let (oks, errs): (Vec<_>, Vec<_>) = results.into_iter().partition(|r| r.is_ok());
        assert_eq!(oks.len(), 1, "round {round}: exactly one open may win");
        assert_eq!(errs.len(), 1, "round {round}");
        let loser = errs.into_iter().next().unwrap().unwrap_err();
        assert!(
            matches!(loser, MarketError::AlreadyOpen(_)),
            "round {round}: the loser must get AlreadyOpen, got {loser:?}"
        );
        let winner = oks.into_iter().next().unwrap().unwrap();
        for p in [&a, &b] {
            let e = MarketStore::open(p).unwrap_err();
            assert!(
                matches!(e, MarketError::AlreadyOpen(_)),
                "round {round}: third open of {p:?}: {e:?}"
            );
        }
        drop(winner);
        drop(MarketStore::open(&a).unwrap_or_else(|e| panic!("round {round}: reopen: {e:?}")));
    }
}

#[test]
fn test_open_when_two_threads_create_the_same_file_under_two_spellings_should_let_exactly_one_win()
{
    let dir = TempDir::new().unwrap();
    race_two_spellings(dir.path(), "x.duckdb", "./x.duckdb", 30);
}

#[test]
fn test_open_when_two_threads_create_the_same_file_under_two_cases_should_let_exactly_one_win() {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("CaseProbe.tmp"), b"x").unwrap();
    if !dir.path().join("caseprobe.TMP").exists() {
        eprintln!("note: temp dir is on a case-sensitive file system; case race test skipped");
        return;
    }
    race_two_spellings(dir.path(), "x.duckdb", "X.DuckDB", 30);
}

/// The `memory` stem rule looks at the resolved file, so a harmless-looking symlink to it is refused too.
#[cfg(unix)]
#[test]
fn test_open_when_a_symlink_points_at_a_memory_stem_file_should_fail_validation() {
    let dir = TempDir::new().unwrap();
    // Build a valid store, then give it the reserved name so the link target really exists.
    let ok = dir.path().join("ok.duckdb");
    drop(MarketStore::open(&ok).unwrap());
    let target = dir.path().join("memory.duckdb");
    std::fs::rename(&ok, &target).unwrap();
    let link = dir.path().join("link.duckdb");
    std::os::unix::fs::symlink(&target, &link).unwrap();
    let before = std::fs::read(&target).unwrap();
    let e = MarketStore::open(&link).unwrap_err();
    assert!(matches!(e, MarketError::Validation(_)), "{e:?}");
    assert_eq!(
        std::fs::read(&target).unwrap(),
        before,
        "nothing was opened or modified"
    );
    // Nothing is left registered: an unrelated store still opens.
    drop(MarketStore::open(&dir.path().join("other.duckdb")).unwrap());
}
