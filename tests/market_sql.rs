#![cfg(feature = "terminal")]
//! T1 SQL-console safety tests (spec 2.5 `query_readonly`, section 3 "SQL safety"). Needs `--features
//! terminal`. Interface assumptions are listed in `market_store.rs` (QueryResult shape, error type).
//!
//! Contract pinned:
//! - `query_readonly(sql, max_rows)` runs ONE read-only statement over the store's tables
//!   (`securities`, `daily_bars`, `corporate_actions`, `schema_version`) and returns text cells.
//! - Rows are capped at `max_rows`; `truncated` is true iff more rows existed than the cap.
//! - Anything that writes, changes the schema, touches the filesystem or loads extensions is an `Err`,
//!   whatever its form (case, leading comments or whitespace, CTE wrapping, several statements in one
//!   string). After a rejected statement the store is byte-for-byte usable and unchanged, and no file the
//!   statement named was created.
//! - Runaway queries are interrupted (the spec says "times out"; its limit is not given, so the test
//!   allows the implementation up to 90 s).

use ghost_alpha::market::{MarketError, MarketStore, QueryResult, StoreOptions};
use std::path::Path;
use std::time::{Duration, Instant};
use support::*;
use tempfile::TempDir;

#[path = "market_support/mod.rs"]
mod support;

fn seeded() -> (TempDir, MarketStore) {
    let (dir, store) = store_with(&["AAA", "BBB"]);
    ingest(
        &store,
        "AAA",
        &[
            bar("2024-03-01", 100.0, 10),
            bar("2024-03-04", 101.0, 11),
            bar("2024-03-05", 102.0, 12),
        ],
        "2024-03-05",
    );
    ingest(
        &store,
        "BBB",
        &[bar("2024-03-01", 20.0, 5), bar("2024-03-04", 21.0, 6)],
        "2024-03-05",
    );
    ingest_act(&store, "AAA", &[split("2024-03-04", 2.0)], "2024-03-05");
    (dir, store)
}

fn scalar(store: &MarketStore, sql: &str) -> String {
    let r: QueryResult = store.query_readonly(sql, 10).unwrap();
    assert_eq!(r.rows.len(), 1, "{sql}");
    r.rows[0][0].clone().expect("a non-NULL cell")
}

/// Fingerprint of everything a write could change.
fn fingerprint(store: &MarketStore) -> Vec<String> {
    let st = store.stats().unwrap();
    let mut v = vec![format!(
        "{} {} {} {:?} {:?}",
        st.securities, st.bars, st.versions, st.first_date, st.last_date
    )];
    for q in [
        "SELECT count(*) FROM securities",
        "SELECT count(*) FROM daily_bars",
        "SELECT count(*) FROM corporate_actions",
        "SELECT string_agg(name, ',' ORDER BY security_id) FROM securities",
        "SELECT sum(close) FROM daily_bars",
    ] {
        v.push(scalar(store, q));
    }
    v
}

// ---------------------------------------------------------------------------------------------------
// Reads work
// ---------------------------------------------------------------------------------------------------

#[test]
fn test_query_readonly_when_plain_select_should_return_columns_and_rows() {
    let (_dir, store) = seeded();
    let r = store
        .query_readonly(
            "SELECT security_id, name FROM securities ORDER BY security_id",
            100,
        )
        .unwrap();
    assert_eq!(r.columns, vec!["security_id", "name"]);
    assert_eq!(
        r.rows,
        vec![
            vec![Some("AAA".to_string()), Some("AAA Corp".to_string())],
            vec![Some("BBB".to_string()), Some("BBB Corp".to_string())]
        ]
    );
    assert!(!r.truncated);
}

#[test]
fn test_query_readonly_when_aggregating_should_see_all_versions_in_the_tables() {
    let (_dir, store) = seeded();
    assert_eq!(scalar(&store, "SELECT count(*) FROM daily_bars"), "5");
    assert_eq!(
        scalar(&store, "SELECT count(*) FROM corporate_actions"),
        "1"
    );
    assert_eq!(
        scalar(
            &store,
            "SELECT count(DISTINCT security_id) FROM daily_bars b JOIN securities s USING (security_id)"
        ),
        "2"
    );
    assert_eq!(
        scalar(&store, "SELECT max(version) FROM schema_version"),
        "1"
    );
}

#[test]
fn test_query_readonly_when_cte_or_trailing_semicolon_select_should_work() {
    let (_dir, store) = seeded();
    assert_eq!(
        scalar(&store, "WITH x AS (SELECT 41 AS a) SELECT a + 1 FROM x"),
        "42"
    );
    assert_eq!(scalar(&store, "SELECT 7;"), "7");
}

#[test]
fn test_query_readonly_when_data_is_ingested_afterwards_should_see_it() {
    let (_dir, store) = seeded();
    assert_eq!(scalar(&store, "SELECT count(*) FROM daily_bars"), "5");
    ingest(&store, "BBB", &[bar("2024-03-05", 22.0, 7)], "2024-03-05");
    assert_eq!(scalar(&store, "SELECT count(*) FROM daily_bars"), "6");
}

#[test]
fn test_query_readonly_when_store_is_opened_read_only_should_still_query() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("market.duckdb");
    {
        let store = MarketStore::open(&path).unwrap();
        store.upsert_security(&stock("AAA")).unwrap();
    }
    let ro = MarketStore::open_read_only(&path).unwrap();
    assert_eq!(scalar(&ro, "SELECT count(*) FROM securities"), "1");
    assert!(ro.query_readonly("DELETE FROM securities", 10).is_err());
}

// ---------------------------------------------------------------------------------------------------
// Row cap
// ---------------------------------------------------------------------------------------------------

#[test]
fn test_query_readonly_when_result_exceeds_cap_should_truncate_and_flag_it() {
    let (_dir, store) = seeded();
    let r = store
        .query_readonly("SELECT * FROM range(1000)", 5)
        .unwrap();
    assert_eq!(r.rows.len(), 5);
    assert!(r.truncated);
    assert_eq!(r.rows[0], vec![Some("0".to_string())]);
    assert_eq!(r.rows[4], vec![Some("4".to_string())]);
}

#[test]
fn test_query_readonly_when_result_equals_cap_should_not_flag_truncation() {
    let (_dir, store) = seeded();
    let exact = store.query_readonly("SELECT * FROM range(5)", 5).unwrap();
    assert_eq!(exact.rows.len(), 5);
    assert!(!exact.truncated);
    let under = store.query_readonly("SELECT * FROM range(3)", 5).unwrap();
    assert_eq!(under.rows.len(), 3);
    assert!(!under.truncated);
    let over = store.query_readonly("SELECT * FROM range(6)", 5).unwrap();
    assert_eq!(over.rows.len(), 5);
    assert!(over.truncated);
}

#[test]
fn test_query_readonly_when_table_is_larger_than_cap_should_cap_real_rows_too() {
    let (_dir, store) = seeded();
    let r = store
        .query_readonly("SELECT * FROM daily_bars ORDER BY security_id, date", 2)
        .unwrap();
    assert_eq!(r.rows.len(), 2);
    assert!(r.truncated);
}

// ---------------------------------------------------------------------------------------------------
// Rejections
// ---------------------------------------------------------------------------------------------------

fn reject_all(store: &MarketStore, statements: &[String]) {
    let before = fingerprint(store);
    for sql in statements {
        let r = store.query_readonly(sql, 100);
        assert!(r.is_err(), "must be rejected: {sql:?} -> {r:?}");
    }
    assert_eq!(
        fingerprint(store),
        before,
        "store changed by a rejected statement"
    );
    // The store still works afterwards.
    assert_eq!(scalar(store, "SELECT 1"), "1");
}

#[test]
fn test_query_readonly_when_statement_writes_should_reject_it_and_leave_data_intact() {
    let (_dir, store) = seeded();
    let sqls = [
        "INSERT INTO securities (security_id, name, kind, currency, delisted, source) VALUES ('EVIL','e','stock','USD',false,'x')",
        "UPDATE securities SET name = 'pwned'",
        "DELETE FROM daily_bars",
        "DELETE FROM securities WHERE security_id = 'AAA'",
        "CREATE TABLE evil (a INTEGER)",
        "CREATE VIEW evil_v AS SELECT 1",
        "CREATE TEMP TABLE evil_t AS SELECT 1 AS a",
        "CREATE OR REPLACE TABLE securities AS SELECT 1 AS a",
        "DROP TABLE daily_bars",
        "DROP TABLE IF EXISTS corporate_actions",
        "ALTER TABLE securities ADD COLUMN z INTEGER",
        "ALTER TABLE securities RENAME TO s2",
        "TRUNCATE securities",
        "WITH s AS (SELECT 1) INSERT INTO securities (security_id, name, kind, currency, delisted, source) VALUES ('E2','e','stock','USD',false,'x')",
        "INSERT INTO daily_bars SELECT * FROM daily_bars",
        "UPDATE schema_version SET version = 99",
        "VACUUM",
        "SELECT * FROM checkpoint()",
        "SELECT * FROM force_checkpoint()",
        "SELECT * FROM truncate_duckdb_logs()",
        "CALL checkpoint()",
        "WITH c AS (SELECT * FROM checkpoint()) SELECT * FROM c",
        "WITH c AS (SELECT * FROM force_checkpoint()) SELECT count(*) FROM c",
        "SELECT * FROM (SELECT * FROM checkpoint()) t",
        "SELECT count(*) FROM (SELECT * FROM truncate_duckdb_logs()) t",
        "SELECT 1 WHERE EXISTS (SELECT * FROM checkpoint())",
        "SELECT * FROM CHECKPOINT()",
        "CHECKPOINT",
    ]
    .map(String::from);
    reject_all(&store, &sqls);
    assert!(store.query_readonly("SELECT * FROM evil", 10).is_err());
    assert!(store.query_readonly("SELECT * FROM evil_v", 10).is_err());
    assert!(store.query_readonly("SELECT * FROM evil_t", 10).is_err());
}

#[test]
fn test_query_readonly_when_write_is_disguised_should_still_be_rejected() {
    let (_dir, store) = seeded();
    let sqls = [
        "delete from securities",
        "DeLeTe FrOm securities",
        "  \n\t DROP TABLE securities",
        "/* harmless */ DELETE FROM securities",
        "-- just a comment\nDELETE FROM securities",
        "/* a */ /* b */ UPDATE securities SET name = 'x'",
        "(DELETE FROM securities)",
        "SELECT * FROM (DELETE FROM securities)",
    ]
    .map(String::from);
    reject_all(&store, &sqls);
}

#[test]
fn test_query_readonly_when_several_statements_are_smuggled_should_reject_the_whole_string() {
    let (_dir, store) = seeded();
    let sqls = [
        "SELECT 1; DROP TABLE daily_bars",
        "SELECT 1; DELETE FROM securities",
        "SELECT 1;DELETE FROM securities;",
        "SELECT 1; SELECT 2",
        "SELECT 1; -- c\nUPDATE securities SET name = 'x'",
        "SELECT 'a;b'; CREATE TABLE evil (a INT)",
        "SELECT 1; COPY securities TO '/tmp/ghost_alpha_t1_smuggle.csv'",
    ]
    .map(String::from);
    reject_all(&store, &sqls);
    assert!(!Path::new("/tmp/ghost_alpha_t1_smuggle.csv").exists());
}

#[test]
fn test_query_readonly_when_filesystem_is_touched_should_reject_and_create_nothing() {
    let (dir, store) = seeded();
    let out = dir.path().join("out.csv");
    let other_db = dir.path().join("other.duckdb");
    let export_dir = dir.path().join("export");
    let parquet = dir.path().join("out.parquet");
    let sqls = [
        format!("COPY securities TO '{}'", out.display()),
        format!("COPY (SELECT 1 AS a) TO '{}' (FORMAT CSV)", out.display()),
        format!(
            "COPY (SELECT 1 AS a) TO '{}' (FORMAT PARQUET)",
            parquet.display()
        ),
        format!("EXPORT DATABASE '{}'", export_dir.display()),
        "ATTACH ':memory:' AS m".to_string(),
        format!("ATTACH '{}' AS o", other_db.display()),
        format!(
            "ATTACH '{}' AS o (READ_ONLY)",
            dir.path().join("market.duckdb").display()
        ),
        "DETACH DATABASE memory".to_string(),
    ];
    reject_all(&store, &sqls);
    for p in [&out, &other_db, &export_dir, &parquet] {
        assert!(!p.exists(), "{} must not exist", p.display());
    }
}

#[test]
fn test_query_readonly_when_reading_external_files_should_reject_them() {
    let (dir, store) = seeded();
    let secret = dir.path().join("secret.csv");
    std::fs::write(&secret, "token\nhunter2\n").unwrap();
    let p = secret.display();
    let sqls = [
        "SELECT * FROM read_csv('/etc/hosts')".to_string(),
        "SELECT * FROM read_csv_auto('/etc/hosts')".to_string(),
        "SELECT * FROM read_text('/etc/hosts')".to_string(),
        "SELECT * FROM read_blob('/etc/hosts')".to_string(),
        "SELECT * FROM glob('/etc/*')".to_string(),
        "SELECT * FROM read_json('/etc/hosts')".to_string(),
        "SELECT * FROM read_parquet('/etc/hosts')".to_string(),
        "SELECT * FROM '/etc/hosts'".to_string(),
        format!("SELECT * FROM read_csv('{p}')"),
        format!("SELECT * FROM '{p}'"),
        format!("SELECT * FROM glob('{}/*')", dir.path().display()),
        format!("SELECT content FROM read_text('{p}')"),
        format!("SELECT * FROM sniff_csv('{p}')"),
    ];
    reject_all(&store, &sqls);
}

#[test]
fn test_query_readonly_when_installing_or_loading_extensions_should_reject() {
    let (_dir, store) = seeded();
    let sqls = [
        "INSTALL httpfs",
        "INSTALL 'httpfs' FROM community",
        "LOAD httpfs",
        "LOAD json",
        "FORCE INSTALL httpfs",
        "SELECT * FROM read_csv('http://127.0.0.1:9/x.csv')",
        "SELECT * FROM 'https://example.invalid/x.parquet'",
    ]
    .map(String::from);
    reject_all(&store, &sqls);
}

/// Session settings that would re-enable external access are refused, and the attack they enable stays
/// blocked afterwards.
#[test]
fn test_query_readonly_when_settings_try_to_reopen_access_should_stay_locked_down() {
    let (_dir, store) = seeded();
    let sqls = [
        "SET enable_external_access = true",
        "SET enable_external_access = false",
        "SET autoinstall_known_extensions = true",
        "SET autoload_known_extensions = true",
        "SET allowed_directories = ['/etc']",
        "SET access_mode = 'read_write'",
        "RESET enable_external_access",
    ]
    .map(String::from);
    reject_all(&store, &sqls);
    assert!(store
        .query_readonly("SELECT * FROM read_csv('/etc/hosts')", 10)
        .is_err());
}

#[test]
fn test_query_readonly_when_input_is_empty_or_garbage_should_error_without_panicking() {
    let (_dir, store) = seeded();
    let sqls = [
        "",
        "   ",
        ";",
        "-- only a comment",
        "SELEKT 1",
        "SELECT * FROM no_such_table",
        "SELECT FROM WHERE",
        "'; DROP TABLE securities; --",
    ]
    .map(String::from);
    reject_all(&store, &sqls);
}

/// V10: a runaway query comes back as the `Timeout` variant (1 s limit via the public timeout entry point).
/// The query streams a hash over 1e15 rows: CPU-bound, constant memory, and nothing the planner can fold
/// at prepare time (a cross join would hit the memory cap first and return `Query`, not `Timeout`).
#[test]
fn test_query_readonly_when_query_runs_forever_should_fail_with_timeout() {
    let (_dir, store) = seeded();
    let started = Instant::now();
    let r = store.query_readonly_with_timeout(
        "SELECT max(hash(range)) FROM range(1000000000000000)",
        10,
        Duration::from_secs(1),
    );
    let elapsed = started.elapsed();
    eprintln!("timeout test elapsed: {elapsed:?}");
    assert!(matches!(r, Err(MarketError::Timeout(_))), "{r:?}");
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "interrupt took {:?}",
        started.elapsed()
    );
    // The store is still usable afterwards.
    assert_eq!(scalar(&store, "SELECT 1"), "1");
}

// ---------------------------------------------------------------------------------------------------
// V1: every cell is text or NULL, no panics, per-row cells, wrapper cannot be broken out of
// ---------------------------------------------------------------------------------------------------

fn one(store: &MarketStore, sql: &str) -> Option<String> {
    let r = store
        .query_readonly(sql, 10)
        .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
    assert_eq!(r.rows.len(), 1, "{sql}");
    assert_eq!(r.rows[0].len(), 1, "{sql}");
    r.rows[0][0].clone()
}

#[test]
fn test_query_readonly_when_types_are_exotic_should_render_text_without_panicking() {
    let (_dir, store) = seeded();
    assert_eq!(one(&store, "SELECT 1.5"), Some("1.5".to_string()));
    assert_eq!(
        one(&store, "SELECT 12.50::DECIMAL(10,2)"),
        Some("12.50".to_string())
    );
    assert_eq!(one(&store, "SELECT [1, 2]"), Some("[1, 2]".to_string()));
    assert_eq!(
        one(&store, "SELECT TIMESTAMP '2024-03-01 10:30:00'"),
        Some("2024-03-01 10:30:00".to_string())
    );
    assert_eq!(
        one(&store, "SELECT DATE '2024-03-01'"),
        Some("2024-03-01".to_string())
    );
    let t = one(&store, "SELECT TIME_NS '10:00:00'").expect("TIME_NS renders as text");
    assert!(t.starts_with("10:00:00"), "{t}");
    let st = one(&store, "SELECT {'a': 1, 'b': 'x'}").expect("struct renders as text");
    assert!(
        st.contains('a') && st.contains('1') && st.contains('x'),
        "{st}"
    );
    assert_eq!(one(&store, "SELECT true"), Some("true".to_string()));
    assert_eq!(
        one(&store, "SELECT 123456789012345678901234567890::HUGEINT"),
        Some("123456789012345678901234567890".to_string())
    );
}

#[test]
fn test_query_readonly_when_every_duckdb_type_is_selected_should_not_panic() {
    let (_dir, store) = seeded();
    let r = store.query_readonly("SELECT * FROM test_all_types()", 10);
    // Either way: no panic, and when it succeeds every cell is text or NULL by construction.
    assert!(r.is_ok(), "{r:?}");
}

#[test]
fn test_query_readonly_when_cells_are_null_should_return_none_and_keep_the_text_null_distinct() {
    let (_dir, store) = seeded();
    let r = store
        .query_readonly("SELECT NULL AS n, 'NULL' AS s, '' AS e", 10)
        .unwrap();
    assert_eq!(r.columns, vec!["n", "s", "e"]);
    assert_eq!(
        r.rows,
        vec![vec![None, Some("NULL".to_string()), Some(String::new())]]
    );
}

/// Each row's list cell holds only its own row (no accumulation across rows).
#[test]
fn test_query_readonly_when_each_row_has_a_list_should_not_leak_between_rows() {
    let (_dir, store) = seeded();
    let r = store
        .query_readonly("SELECT i, [i*10] AS l FROM range(3) t(i)", 10)
        .unwrap();
    let cells: Vec<(Option<String>, Option<String>)> = r
        .rows
        .iter()
        .map(|row| (row[0].clone(), row[1].clone()))
        .collect();
    let s = |x: &str| Some(x.to_string());
    assert_eq!(
        cells,
        vec![(s("0"), s("[0]")), (s("1"), s("[10]")), (s("2"), s("[20]"))]
    );
}

#[test]
fn test_query_readonly_when_trailing_semicolon_or_comment_should_still_work() {
    let (_dir, store) = seeded();
    assert_eq!(one(&store, "SELECT 1;"), Some("1".to_string()));
    assert_eq!(one(&store, "SELECT 1;  \n\t"), Some("1".to_string()));
    assert_eq!(
        one(&store, "SELECT 2 -- trailing comment"),
        Some("2".to_string())
    );
    assert_eq!(one(&store, "SELECT 3 /* block */"), Some("3".to_string()));
}

/// The console wraps the query in a subselect; text that closes the wrapper's parenthesis early must
/// not be able to add statements, set operations or lift the row limit.
#[test]
fn test_query_readonly_when_text_tries_to_break_out_of_the_wrapper_should_reject_it() {
    let (_dir, store) = seeded();
    let sqls = [
        "SELECT 1) UNION ALL SELECT 2 FROM (SELECT 1",
        "SELECT * FROM range(100)) LIMIT 100000 --",
        "SELECT 1) t; DROP TABLE daily_bars; --",
        "SELECT 1 FROM (SELECT 1) x) y LIMIT 99999999 --",
        "SELECT 1)) --",
        ") SELECT 1",
        "SELECT (1",
    ]
    .map(String::from);
    reject_all(&store, &sqls);
}

// ---------------------------------------------------------------------------------------------------
// V2: resource limits
// ---------------------------------------------------------------------------------------------------

/// The row cap is pushed into the query: an astronomically large result returns at once.
#[test]
fn test_query_readonly_when_result_is_astronomically_large_should_return_quickly_capped() {
    let (_dir, store) = seeded();
    let started = Instant::now();
    let r = store
        .query_readonly(
            "SELECT i, repeat('x', 1000) AS pad FROM range(100000000000) t(i)",
            5,
        )
        .unwrap();
    assert_eq!(r.rows.len(), 5);
    assert!(r.truncated);
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "took {:?}",
        started.elapsed()
    );
}

/// Assumed shape: `StoreOptions { memory_limit: String ("64MB"), max_temp_bytes: u64 }`.
fn small_store(dir: &TempDir) -> MarketStore {
    MarketStore::open_with(
        &dir.path().join("market.duckdb"),
        StoreOptions {
            memory_limit: "64MB".to_string(),
            max_temp_bytes: 0,
        },
    )
    .unwrap()
}

#[test]
fn test_open_with_when_memory_limit_is_small_should_error_on_a_big_query_not_crash() {
    let dir = TempDir::new().unwrap();
    let store = small_store(&dir);
    store.upsert_security(&stock("AAA")).unwrap();
    let r = store.query_readonly("SELECT list(i) FROM range(300000000) t(i)", 10);
    assert!(
        r.is_err(),
        "a 2.4 GB list under a 64MB limit must fail: {r:?}"
    );
    let r = store.query_readonly(
        "SELECT i % 100000000 AS g, count(*) FROM range(300000000) t(i) GROUP BY g",
        10,
    );
    assert!(
        r.is_err(),
        "a 1e8-group aggregate under 64MB must fail (no spill)"
    );
    // Still alive and usable.
    assert_eq!(scalar(&store, "SELECT count(*) FROM securities"), "1");
}

#[test]
fn test_open_with_when_options_are_given_should_still_behave_like_open() {
    let dir = TempDir::new().unwrap();
    let store = small_store(&dir);
    store.upsert_security(&stock("AAA")).unwrap();
    ingest(&store, "AAA", &[bar("2024-03-01", 10.0, 1)], "2024-03-01");
    assert_eq!(scalar(&store, "SELECT count(*) FROM daily_bars"), "1");
    drop(store);
    let again = small_store(&dir);
    assert_eq!(scalar(&again, "SELECT count(*) FROM daily_bars"), "1");
}

// ---------------------------------------------------------------------------------------------------
// V4: side-effecting SELECTs must not touch the files
// ---------------------------------------------------------------------------------------------------

fn file_sizes(dir: &Path) -> (u64, u64) {
    let len = |p: std::path::PathBuf| std::fs::metadata(p).map_or(0, |m| m.len());
    (
        len(dir.join("market.duckdb")),
        len(dir.join("market.duckdb.wal")),
    )
}

#[test]
fn test_query_readonly_when_checkpoint_functions_are_called_should_not_change_the_files() {
    let (dir, store) = seeded();
    let before = file_sizes(dir.path());
    for sql in [
        "SELECT * FROM checkpoint()",
        "SELECT * FROM force_checkpoint()",
        "SELECT * FROM truncate_duckdb_logs()",
        "WITH c AS (SELECT * FROM checkpoint()) SELECT * FROM c",
        "SELECT * FROM (SELECT * FROM force_checkpoint()) t",
    ] {
        assert!(store.query_readonly(sql, 10).is_err(), "{sql}");
        assert_eq!(file_sizes(dir.path()), before, "files changed by {sql}");
    }
}

// ---------------------------------------------------------------------------------------------------
// V6: catalog name
// ---------------------------------------------------------------------------------------------------

#[test]
fn test_query_readonly_when_table_is_qualified_with_the_market_catalog_should_work() {
    let (_dir, store) = seeded();
    assert_eq!(
        scalar(&store, "SELECT count(*) FROM market.daily_bars"),
        "5"
    );
    assert_eq!(
        scalar(&store, "SELECT count(*) FROM market.securities"),
        "2"
    );
    assert_eq!(
        scalar(&store, "SELECT count(*) FROM market.main.securities"),
        "2"
    );
}

#[test]
fn test_query_readonly_when_table_is_qualified_with_the_memory_catalog_should_fail() {
    let (_dir, store) = seeded();
    assert!(store
        .query_readonly("SELECT * FROM memory.daily_bars", 10)
        .is_err());
    assert!(store
        .query_readonly("SELECT * FROM memory.main.securities", 10)
        .is_err());
    assert_eq!(scalar(&store, "SELECT count(*) FROM daily_bars"), "5");
}

// ---------------------------------------------------------------------------------------------------
// Review round 2 (W1, W2, W4): the executed text is what gets checked, allowlisted table functions
// ---------------------------------------------------------------------------------------------------

/// A store with enough uncheckpointed data that a stray CHECKPOINT would visibly change the files.
fn seeded_big() -> (TempDir, MarketStore) {
    let (dir, store) = store_with(&["AAA"]);
    let start = d("2000-01-01");
    let bars: Vec<ghost_alpha::market::RawBar> = (0..3000)
        .map(|i| ghost_alpha::market::RawBar {
            date: plus_days(start, i),
            open: 1.0,
            high: 2.0,
            low: 0.5,
            close: 1.5,
            volume: i,
        })
        .collect();
    store
        .ingest_bars("AAA", &bars, "test", d("2010-01-01"))
        .unwrap();
    (dir, store)
}

#[track_caller]
fn assert_rejected_and_files_unchanged(dir: &Path, store: &MarketStore, sqls: &[&str]) {
    let before = file_sizes(dir);
    for sql in sqls {
        let r = store.query_readonly(sql, 10);
        assert!(r.is_err(), "must be rejected: {sql:?} -> {r:?}");
        assert_eq!(file_sizes(dir), before, "files changed by {sql:?}");
    }
    assert_eq!(scalar(store, "SELECT count(*) FROM securities"), "1");
}

/// DuckDB ends a `--` comment at a carriage return too, so text after `\r` is live SQL. It must be
/// checked as the executed text, not cut as if it were still a comment.
#[test]
fn test_query_readonly_when_comment_ends_with_a_carriage_return_should_check_the_live_text() {
    let (dir, store) = seeded_big();
    assert_rejected_and_files_unchanged(
        dir.path(),
        &store,
        &[
            "SELECT * FROM checkpoint() --\rWHERE false",
            "SELECT * FROM checkpoint() --\rLIMIT 0",
            "SELECT * FROM checkpoint() --\r OFFSET 5",
            "SELECT * FROM force_checkpoint() --\rWHERE false",
            "SELECT 1 --\r) LIMIT 100",
        ],
    );
}

/// The user's own LIMIT after a `\r` comment is a real LIMIT: exactly one row comes back.
#[test]
fn test_query_readonly_when_limit_follows_a_carriage_return_comment_should_apply_it() {
    let (_dir, store) = seeded();
    let r = store
        .query_readonly("SELECT * FROM range(100) --\rLIMIT 1", 100)
        .unwrap();
    assert_eq!(r.rows.len(), 1);
    assert!(!r.truncated);
}

/// Rejection messages talk about the user's text, never about the console's wrapper.
#[test]
fn test_query_readonly_when_rejecting_should_not_leak_the_wrapper_text() {
    let (_dir, store) = seeded();
    for sql in [
        "PRAGMA version",
        "DELETE FROM securities",
        "CREATE TABLE evil (a INT)",
        "SELECT 1; SELECT 2",
        "SET threads = 1",
        "INSERT INTO securities SELECT * FROM securities",
        "SELECT * FROM checkpoint()",
    ] {
        let e = store.query_readonly(sql, 10).unwrap_err();
        let msg = e.to_string();
        for needle in ["COLUMNS(", "::VARCHAR"] {
            assert!(!msg.contains(needle), "{sql:?}: `{needle}` leaked: {msg}");
        }
        assert!(
            !msg.contains("LIMIT"),
            "{sql:?}: a LIMIT the user did not write leaked: {msg}"
        );
    }
    let msg = store
        .query_readonly("PRAGMA version", 10)
        .unwrap_err()
        .to_string();
    assert!(
        msg.to_lowercase().contains("single select"),
        "PRAGMA version should say only a single SELECT is allowed: {msg}"
    );
}

#[test]
fn test_query_readonly_when_pragma_function_form_is_used_should_work() {
    let (_dir, store) = seeded();
    let r = store
        .query_readonly("SELECT * FROM pragma_version()", 10)
        .unwrap();
    assert_eq!(r.rows.len(), 1);
}

/// W2: table functions outside the allowlist are rejected wherever they hide, even when called through
/// another function or built from strings, and nothing is written to disk.
#[test]
fn test_query_readonly_when_table_function_is_not_allowlisted_should_reject_it_without_side_effects(
) {
    let (dir, store) = seeded_big();
    assert_rejected_and_files_unchanged(
        dir.path(),
        &store,
        &[
            "SELECT * FROM destroy_external_resource('checkpoint', 'market')",
            "SELECT * FROM destroy_external_resource('force_checkpoint', 'market')",
            "SELECT * FROM destroy_external_resource('checkpoint', NULL)",
            "SELECT * FROM destroy_external_resource('check' || 'point', NULL)",
            "SELECT * FROM destroy_external_resource('query', 'SELECT * FROM checkpoint()')",
            "SELECT * FROM destroy_external_resource('truncate_duckdb_logs', NULL)",
            "SELECT * FROM create_external_resource('checkpoint', 'market')",
            "SELECT * FROM register_external_resource('checkpoint', 'market')",
            "SELECT * FROM deregister_external_resource('x')",
            "SELECT * FROM query('SELECT * FROM checkpoint()')",
            "SELECT * FROM query('SELECT * FROM force_checkpoint()')",
            "SELECT * FROM query_table('checkpoint')",
        ],
    );
}

/// W2: the allowlist is on functions, not on column names, and the harmless table functions still work.
#[test]
fn test_query_readonly_when_only_allowlisted_functions_are_used_should_accept_them() {
    let (_dir, store) = seeded();
    for sql in [
        "SELECT 1 AS checkpoint",
        "SELECT 1 AS force_checkpoint, 2 AS truncate_duckdb_logs",
        "SELECT * FROM range(3)",
        "SELECT * FROM generate_series(1, 3)",
        "SELECT * FROM unnest([1, 2, 3])",
        "SELECT repeat('ab', 3)",
        "SELECT * FROM (SELECT * FROM range(3))",
        "SUMMARIZE daily_bars",
        "DESCRIBE daily_bars",
        "SELECT * FROM test_all_types()",
        "SELECT * FROM duckdb_tables()",
        "SELECT * FROM pragma_table_info('daily_bars')",
    ] {
        let r = store.query_readonly(sql, 50);
        assert!(r.is_ok(), "must be accepted: {sql:?} -> {r:?}");
    }
    let r = store.query_readonly("SELECT 1 AS checkpoint", 10).unwrap();
    assert_eq!(r.columns, vec!["checkpoint"]);
    assert_eq!(r.rows, vec![vec![Some("1".to_string())]]);
}

/// W4 (m-d): `max_rows + 1` must not overflow or fail to convert: a huge cap means "no practical cap".
#[test]
fn test_query_readonly_when_max_rows_is_huge_should_work_as_no_practical_cap() {
    let (_dir, store) = seeded();
    for cap in [usize::MAX, i64::MAX as usize, i64::MAX as usize - 1] {
        let r = store
            .query_readonly("SELECT * FROM range(3)", cap)
            .unwrap_or_else(|e| panic!("cap {cap}: {e:?}"));
        assert_eq!(r.rows.len(), 3, "cap {cap}");
        assert!(!r.truncated);
    }
}

// ---------------------------------------------------------------------------------------------------
// Review round 3 (X1, X3, X4): parse-tree allowlist, validator limits, messages
// ---------------------------------------------------------------------------------------------------

/// X1: `query(<computed text>)` and `query_table(<computed text>)` are expanded while binding, so the plan
/// never shows what they run, and a value that differs between the validator and the store (a setting, a
/// random draw) picks the text. They are rejected outright, with the files untouched.
#[test]
fn test_query_readonly_when_query_text_is_computed_should_reject_it_without_side_effects() {
    let (dir, store) = seeded_big();
    assert_rejected_and_files_unchanged(
        dir.path(),
        &store,
        &[
            "SELECT * FROM query(CASE WHEN current_setting('access_mode') = 'automatic' THEN 'SELECT 1 AS x' ELSE 'SELECT * FROM checkpoint()' END)",
            "SELECT * FROM query(if(current_setting('max_temp_directory_size') = '0 bytes', 'SELECT * FROM checkpoint()', 'SELECT 1 AS x'))",
            "SELECT * FROM query(if(current_setting('max_temp_directory_size') = '0 bytes', 'SELECT 1 AS x', 'SELECT * FROM checkpoint()'))",
            "SELECT * FROM query(if(current_setting('access_mode') = 'automatic', 'SELECT 1', 'SELECT * FROM destroy_external_resource(''checkpoint'', ''market'')'))",
            "SELECT * FROM query(if(current_setting('access_mode') = 'automatic', 'SELECT 1', 'SELECT * FROM force_checkpoint()'))",
            "SELECT * FROM query_table(if(current_setting('access_mode') = 'automatic', 'securities', 'checkpoint()'))",
            "SELECT * FROM query_table(if(current_setting('access_mode') = 'automatic', 'securities', 'daily_bars'))",
            "SELECT * FROM query('SELECT * FROM ' || 'checkpoint()')",
            "SELECT * FROM query(chr(83) || 'ELECT 1')",
        ],
    );
}

/// A coin flip decides what `query` runs, so a one-off validation could pass and the execution then
/// checkpoint. Every one of 20 attempts must be rejected and the WAL must never change.
#[test]
fn test_query_readonly_when_query_text_depends_on_random_should_always_be_rejected() {
    let (dir, store) = seeded_big();
    let before = file_sizes(dir.path());
    for i in 0..20 {
        let r = store.query_readonly(
            "SELECT * FROM query(if(random() < 0.5, 'SELECT 1 AS x', 'SELECT * FROM checkpoint()'))",
            10,
        );
        assert!(r.is_err(), "attempt {i} must be rejected: {r:?}");
        assert_eq!(
            file_sizes(dir.path()),
            before,
            "files changed on attempt {i}"
        );
    }
}

/// X1 contract change: even constant `query(...)` / `query_table(...)` are rejected (use a subquery).
#[test]
fn test_query_readonly_when_query_or_query_table_is_constant_should_reject_it() {
    let (_dir, store) = seeded();
    for sql in [
        "SELECT * FROM query('SELECT * FROM range(3)')",
        "SELECT * FROM query('SELECT 1 AS x')",
        "SELECT * FROM query_table('daily_bars')",
        "SELECT * FROM query_table('securities')",
        "SELECT * FROM query_table(['securities'])",
    ] {
        let r = store.query_readonly(sql, 10);
        assert!(r.is_err(), "must be rejected: {sql:?} -> {r:?}");
    }
    // The documented replacement works.
    let r = store
        .query_readonly("SELECT * FROM (SELECT * FROM range(3))", 10)
        .unwrap();
    assert_eq!(r.rows.len(), 3);
}

/// X3: the validator runs under the store's memory limit. A dynamic PIVOT computes a DISTINCT over its
/// ON column while it is being planned, which an unlimited validator would do in whatever memory it
/// likes. Under a 64MB store limit the query must fail (not hang or crash), the process must not balloon,
/// and the store must stay usable. Memory is sampled with `ps` (skipped when `ps` is unavailable).
#[test]
fn test_query_readonly_when_dynamic_pivot_needs_too_much_memory_should_fail_within_the_limit() {
    let dir = TempDir::new().unwrap();
    let store = small_store(&dir);
    store.upsert_security(&stock("AAA")).unwrap();

    let pid = std::process::id().to_string();
    let rss_kb = |pid: &str| -> Option<u64> {
        let o = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", pid])
            .output()
            .ok()?;
        String::from_utf8_lossy(&o.stdout).trim().parse().ok()
    };
    let Some(baseline_kb) = rss_kb(&pid) else {
        eprintln!("note: `ps` unavailable; memory sampling skipped (PIVOT test still checks Err)");
        let r = store.query_readonly(DYNAMIC_PIVOT, 10);
        assert!(r.is_err(), "{r:?}");
        return;
    };
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let peak = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(baseline_kb));
    let sampler = {
        let (stop, peak, pid) = (stop.clone(), peak.clone(), pid.clone());
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                if let Some(kb) = rss_kb(&pid) {
                    peak.fetch_max(kb, std::sync::atomic::Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(40));
            }
        })
    };
    let started = Instant::now();
    let r = store.query_readonly(DYNAMIC_PIVOT, 10);
    let elapsed = started.elapsed();
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    sampler.join().unwrap();

    assert!(
        r.is_err(),
        "a PIVOT over 10M distinct keys under 64MB must fail: {r:?}"
    );
    assert!(elapsed < Duration::from_secs(20), "took {elapsed:?}");
    let grown_mb = peak
        .load(std::sync::atomic::Ordering::Relaxed)
        .saturating_sub(baseline_kb)
        / 1024;
    assert!(
        grown_mb < 400,
        "process grew by {grown_mb} MB while planning under a 64MB limit"
    );
    assert_eq!(scalar(&store, "SELECT count(*) FROM securities"), "1");
}

const DYNAMIC_PIVOT: &str =
    "PIVOT (SELECT i::VARCHAR AS k, 1 AS v FROM range(10000000) t(i)) ON k USING sum(v)";

/// X3: the timeout watchdog also interrupts the validator. A dynamic PIVOT whose DISTINCT never ends
/// (constant memory, 1e11 rows) must come back with an error shortly after the 1 s limit instead of
/// hanging in planning. Runs in a thread so a regression fails the test instead of hanging the suite.
#[test]
fn test_query_readonly_when_dynamic_pivot_runs_forever_in_planning_should_be_interrupted() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("market.duckdb");
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let store = MarketStore::open(&path).unwrap();
        let started = Instant::now();
        let r = store.query_readonly_with_timeout(
            "PIVOT (SELECT (i % 10)::VARCHAR AS k, 1 AS v FROM range(100000000000) t(i)) ON k USING sum(v)",
            10,
            Duration::from_secs(1),
        );
        let _ = tx.send((r.is_err(), started.elapsed()));
    });
    match rx.recv_timeout(Duration::from_secs(20)) {
        Ok((is_err, elapsed)) => {
            assert!(is_err, "must fail, not return rows");
            assert!(elapsed < Duration::from_secs(10), "took {elapsed:?}");
        }
        Err(_) => panic!("the validator was not interrupted within 20 s of a 1 s timeout"),
    }
}

/// X4: text after `;` is rejected even when it is only a comment, and the message says what to remove.
#[test]
fn test_query_readonly_when_text_follows_a_semicolon_should_reject_with_a_clear_message() {
    let (_dir, store) = seeded();
    for sql in [
        "SELECT 1; -- note",
        "SELECT 1;-- note",
        "SELECT 1; /* c */",
        "SELECT 1; \n-- c",
    ] {
        let e = store.query_readonly(sql, 10).unwrap_err();
        assert!(matches!(e, MarketError::Rejected(_)), "{sql:?}: {e:?}");
        let msg = e.to_string();
        assert!(
            msg.contains("after `;`") || msg.contains("after ;"),
            "{sql:?}: message should say to remove the text after `;`: {msg}"
        );
    }
    // A bare trailing `;` (nothing after it) still works.
    assert_eq!(scalar(&store, "SELECT 1;"), "1");
}

/// X4: a plan nested too deeply to read safely is rejected with a clear message, not a crash.
/// 70 cross-joined range(1) sources.
#[test]
fn test_query_readonly_when_plan_is_too_deep_should_reject_it_as_too_complex() {
    let (_dir, store) = seeded();
    let mut sql = String::from("SELECT 1 FROM range(1) a0");
    for i in 1..70 {
        sql.push_str(&format!(" CROSS JOIN range(1) a{i}"));
    }
    let e = store.query_readonly(&sql, 10).unwrap_err();
    assert!(matches!(e, MarketError::Rejected(_)), "{e:?}");
    assert!(
        e.to_string().contains("too complex"),
        "message should say the query is too complex to check: {e}"
    );
    assert_eq!(scalar(&store, "SELECT 1"), "1");
}

// ---------------------------------------------------------------------------------------------------
// Review round 4 follow-ups (Y1, Y3): scalar functions that plan SQL, json table functions, PIVOT forms
// ---------------------------------------------------------------------------------------------------

/// Peak growth of this process's resident memory (MB) while `f` runs, sampled with `ps`; `None` when `ps`
/// is unavailable.
fn rss_growth_mb<R>(f: impl FnOnce() -> R) -> (R, Option<u64>) {
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::Arc;
    let pid = std::process::id().to_string();
    let rss_kb = |pid: &str| -> Option<u64> {
        let o = std::process::Command::new("ps")
            .args(["-o", "rss=", "-p", pid])
            .output()
            .ok()?;
        String::from_utf8_lossy(&o.stdout).trim().parse().ok()
    };
    let Some(base) = rss_kb(&pid) else {
        return (f(), None);
    };
    let stop = Arc::new(AtomicBool::new(false));
    let peak = Arc::new(AtomicU64::new(base));
    let sampler = {
        let (stop, peak, pid) = (stop.clone(), peak.clone(), pid.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if let Some(kb) = rss_kb(&pid) {
                    peak.fetch_max(kb, Ordering::Relaxed);
                }
                std::thread::sleep(Duration::from_millis(40));
            }
        })
    };
    let r = f();
    stop.store(true, Ordering::Relaxed);
    sampler.join().unwrap();
    (
        r,
        Some(peak.load(Ordering::Relaxed).saturating_sub(base) / 1024),
    )
}

/// Y1: `json_serialize_plan` binds (and with `optimize := true` constant-folds) arbitrary SQL while the
/// query runs. It is rejected by name wherever it appears in the parse tree.
#[test]
fn test_query_readonly_when_json_serialize_plan_is_called_should_reject_it_wherever_it_appears() {
    let (_dir, store) = seeded();
    for sql in [
        "SELECT json_serialize_plan('SELECT 1')",
        "SELECT json_serialize_plan('SELECT 1', optimize := true)",
        "SELECT json_serialize_plan('SELECT 1', optimize := false)",
        "SELECT JSON_SERIALIZE_PLAN('SELECT 1')",
        "SELECT * FROM (SELECT json_serialize_plan('SELECT 1') AS p)",
        "WITH c AS (SELECT json_serialize_plan('SELECT 1') AS p) SELECT * FROM c",
        "SELECT CASE WHEN true THEN json_serialize_plan('SELECT 1') ELSE 'x' END",
        "SELECT length(json_serialize_plan('SELECT 1'))",
        "SELECT coalesce(json_serialize_plan('SELECT 1'), 'x')",
        "SELECT 1 WHERE json_serialize_plan('SELECT 1') IS NOT NULL",
    ] {
        let r = store.query_readonly(sql, 10);
        assert!(r.is_err(), "must be rejected: {sql:?} -> {r:?}");
    }
    assert_eq!(scalar(&store, "SELECT 1"), "1");
}

/// Y1: the optimizing form would pre-compute `list_sum(range(25000000))` outside the memory limit and the
/// timeout. Under a 64MB store it must fail fast, with no large allocation.
#[test]
fn test_query_readonly_when_json_serialize_plan_tries_to_fold_a_big_constant_should_fail_fast() {
    let dir = TempDir::new().unwrap();
    let store = small_store(&dir);
    let started = Instant::now();
    let (r, grown) = rss_growth_mb(|| {
        store.query_readonly_with_timeout(
            "SELECT json_serialize_plan('SELECT list_sum(range(25000000))', optimize := true)",
            10,
            Duration::from_secs(2),
        )
    });
    assert!(r.is_err(), "{r:?}");
    assert!(
        started.elapsed() < Duration::from_secs(10),
        "took {:?}",
        started.elapsed()
    );
    match grown {
        Some(mb) => assert!(mb < 300, "process grew by {mb} MB"),
        None => eprintln!("note: `ps` unavailable; memory growth not checked"),
    }
    assert_eq!(scalar(&store, "SELECT 1"), "1");
}

/// Y1: the denylist is on the planning functions only; pure json scalar functions keep working.
#[test]
fn test_query_readonly_when_pure_json_functions_are_used_should_work() {
    let (_dir, store) = seeded();
    assert_eq!(
        one(&store, r#"SELECT '{"a":1}'::JSON ->> 'a'"#),
        Some("1".to_string())
    );
    assert_eq!(
        one(&store, r#"SELECT json_extract_string('{"a":"x"}', 'a')"#),
        Some("x".to_string())
    );
    assert_eq!(
        one(&store, r#"SELECT json_array_length('[1,2,3]')"#),
        Some("3".to_string())
    );
}

/// Y3: json table functions and the "run serialized SQL" function are not on the allowlist.
#[test]
fn test_query_readonly_when_json_table_functions_are_used_should_reject_them() {
    let (_dir, store) = seeded();
    for sql in [
        "SELECT * FROM json_execute_serialized_sql(json_serialize_sql('SELECT 1'))",
        "SELECT * FROM json_each('[1,2]')",
        "SELECT * FROM json_tree('[1,2]')",
        "SELECT * FROM json_each('{\"a\":1}')",
        "SELECT * FROM (SELECT * FROM json_tree('[1,2]'))",
    ] {
        let r = store.query_readonly(sql, 10);
        assert!(r.is_err(), "must be rejected: {sql:?} -> {r:?}");
    }
}

/// Y3: a PIVOT without an explicit IN list runs a DISTINCT while planning; it cannot be checked, so it is
/// rejected.
#[test]
fn test_query_readonly_when_pivot_has_no_in_list_should_reject_it() {
    let (_dir, store) = seeded();
    for sql in [
        "PIVOT (SELECT 'a' AS k, 1 AS v) ON k USING sum(v)",
        "SELECT * FROM (PIVOT (SELECT 'a' AS k, 1 AS v) ON k USING sum(v))",
        "PIVOT daily_bars ON security_id USING sum(close)",
    ] {
        let e = store.query_readonly(sql, 10).unwrap_err();
        assert!(matches!(e, MarketError::Rejected(_)), "{sql:?}: {e:?}");
    }
    let e = store
        .query_readonly("PIVOT (SELECT 'a' AS k, 1 AS v) ON k USING sum(v)", 10)
        .unwrap_err();
    assert!(
        e.to_string().contains("cannot be checked"),
        "message should say the query cannot be checked: {e}"
    );
}

/// Y3: with an explicit IN list a PIVOT is fine, in the DuckDB statement form, wrapped in a subquery, and
/// in the SQL-standard form. All three give the same table: a = 1 + 10 = 11, b = 2.
#[test]
fn test_query_readonly_when_pivot_has_an_in_list_should_return_the_pivoted_values() {
    let (_dir, store) = seeded();
    let data = "SELECT 'a' AS k, 1 AS v UNION ALL SELECT 'b', 2 UNION ALL SELECT 'a', 10";
    for sql in [
        format!("PIVOT ({data}) ON k IN ('a', 'b') USING sum(v)"),
        format!("SELECT * FROM (PIVOT ({data}) ON k IN ('a', 'b') USING sum(v))"),
        format!("SELECT * FROM ({data}) PIVOT (sum(v) FOR k IN ('a', 'b'))"),
    ] {
        let r = store
            .query_readonly(&sql, 10)
            .unwrap_or_else(|e| panic!("{sql}: {e:?}"));
        assert_eq!(r.columns, vec!["a", "b"], "{sql}");
        assert_eq!(
            r.rows,
            vec![vec![Some("11".to_string()), Some("2".to_string())]],
            "{sql}"
        );
    }
}

/// Y3: a `;` inside a string literal is data, not a statement separator.
#[test]
fn test_query_readonly_when_semicolon_is_inside_a_string_should_return_it_verbatim() {
    let (_dir, store) = seeded();
    assert_eq!(one(&store, "SELECT 'a;b' AS s"), Some("a;b".to_string()));
    assert_eq!(one(&store, "SELECT 'x;y' -- note"), Some("x;y".to_string()));
    assert_eq!(one(&store, "SELECT ';' AS s;"), Some(";".to_string()));
}

/// Y3: a rejected non-SELECT whose text contains `;` in a literal gets the "single SELECT" message, not
/// the "text after `;`" one.
#[test]
fn test_query_readonly_when_rejected_statement_has_a_semicolon_in_a_string_should_say_single_select(
) {
    let (_dir, store) = seeded();
    for sql in [
        "PRAGMA table_info('a;b')",
        "DELETE FROM securities WHERE name = 'a;b'",
    ] {
        let e = store.query_readonly(sql, 10).unwrap_err();
        let msg = e.to_string();
        assert!(
            msg.to_lowercase().contains("single select"),
            "{sql:?}: expected the single-SELECT message: {msg}"
        );
        assert!(
            !msg.contains("after `;`") && !msg.contains("after ;"),
            "{sql:?}: wrong message: {msg}"
        );
    }
}
