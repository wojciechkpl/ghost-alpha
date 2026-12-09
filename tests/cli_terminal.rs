#![cfg(feature = "terminal")]
//! Binary-level tests for `ghost-alpha-terminal` (spec 2.6), offline, on a temporary data folder.
//! Needs `--features terminal` (the binary has `required-features = ["terminal"]`).
//!
//! Contract pinned:
//!
//! ```text
//! ghost-alpha-terminal store init | stats
//! ghost-alpha-terminal bars <TICKER> [--from D] [--to D] [--as-of D] [--adjust raw|split|total]
//!                      [--format table|json|csv]
//! ghost-alpha-terminal sql "<SELECT ...>" [--max-rows N] [--format table|json|csv]
//! ```
//!
//! - Data folder: env `GHOST_ALPHA_MARKET_DIR`, else `[terminal] data_dir` in `config.toml` in the working
//!   directory (assumption: same implicit `config.toml` default as the main binary), else the platform
//!   default (`$HOME/Library/Application Support/ghost-alpha/market` on macOS, `$XDG_DATA_HOME` or
//!   `$HOME/.local/share` + `ghost-alpha/market` on Linux). The DuckDB file is `<folder>/market.duckdb`.
//!   `store init` creates the folder (and parents) and is idempotent.
//! - `store stats` prints human text on stdout; it must contain a line mentioning `securities` with the
//!   security count, a line mentioning `versions` with the version count, and a `bars` line (without the
//!   word `versions`) with the distinct-bar count; the first and last bar dates appear as YYYY-MM-DD.
//!   Exact layout is free.
//! - `bars --format json`: stdout is one JSON array of objects with keys `date` ("YYYY-MM-DD"), `open`,
//!   `high`, `low`, `close`, `volume` (numbers), ascending by date. `--format csv`: header
//!   `date,open,high,low,close,volume` then one row per bar. `--format table` (default): free text that
//!   contains every returned date as YYYY-MM-DD and no date that was filtered out.
//! - `--as-of` defaults to today, `--from`/`--to` default to unbounded (inclusive when given). The default
//!   `--adjust` is not pinned (tests that omit it use a security without corporate actions).
//! - `bars` for a ticker that is not in the store exits non-zero with a message on stderr that names the
//!   ticker, and prints nothing on stdout. A known ticker with no bars in range prints `[]` (json) and
//!   exits 0.
//! - `sql --format json`: one JSON array of objects keyed by column name; cell values may be JSON strings
//!   or numbers (tests compare their text). Rejected statements and invalid arguments exit non-zero with
//!   stderr text and nothing on stdout.

use serde_json::Value;
use std::path::Path;
use std::process::{Command, Output};
use support::*;
use tempfile::TempDir;

use ghost_alpha::market::MarketStore;

#[path = "market_support/mod.rs"]
mod support;

fn cli(dir: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_ghost-alpha-terminal"));
    for (k, _) in std::env::vars_os() {
        let up = k.to_string_lossy().to_uppercase();
        if up.starts_with("GHOST_ALPHA_") || up.starts_with("FINNHUB") {
            c.env_remove(&k);
        }
    }
    // Run in an empty cwd so no stray config.toml is picked up; offline by construction (no HTTP client).
    let cwd = dir.join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    c.current_dir(cwd)
        .env("RUST_LOG", "error")
        .env("GHOST_ALPHA_MARKET_DIR", dir.join("market"));
    c
}

fn run(dir: &Path, args: &[&str]) -> Output {
    cli(dir).args(args).output().unwrap()
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}

#[track_caller]
fn ok(dir: &Path, args: &[&str]) -> String {
    let o = run(dir, args);
    assert!(
        o.status.success(),
        "{args:?} failed: stdout={} stderr={}",
        out(&o),
        err(&o)
    );
    assert!(
        !err(&o).contains("unrecognized subcommand"),
        "{args:?}: {}",
        err(&o)
    );
    out(&o)
}

/// Asserts a clean failure: non-zero exit, a message on stderr, nothing on stdout.
#[track_caller]
fn fails(dir: &Path, args: &[&str]) -> String {
    let o = run(dir, args);
    assert!(!o.status.success(), "{args:?} should fail: {}", out(&o));
    assert!(
        out(&o).trim().is_empty(),
        "{args:?} printed to stdout: {}",
        out(&o)
    );
    assert!(!err(&o).trim().is_empty(), "{args:?}: empty stderr");
    err(&o)
}

/// AAA: 03-01 close 100 v10, 03-04 close 51 v22, 03-05 close 52 v20; split 2:1 ex 03-04, dividend 0.5 ex 03-05.
/// BBB: 03-01 close 20 (ingested 03-01), revised to 21 on 03-20; no actions.
/// 2 securities, 4 distinct bars, 5 bar versions.
fn seed(dir: &Path) {
    std::fs::create_dir_all(dir.join("market")).unwrap();
    let store = MarketStore::open(&dir.join("market").join("market.duckdb")).unwrap();
    for id in ["AAA", "BBB"] {
        store.upsert_security(&stock(id)).unwrap();
    }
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
    ingest_act(
        &store,
        "AAA",
        &[split("2024-03-04", 2.0), dividend("2024-03-05", 0.5)],
        "2024-03-05",
    );
    ingest(&store, "BBB", &[bar("2024-03-01", 20.0, 5)], "2024-03-01");
    ingest(&store, "BBB", &[bar("2024-03-01", 21.0, 5)], "2024-03-20");
}

fn seeded() -> TempDir {
    let dir = TempDir::new().unwrap();
    seed(dir.path());
    dir
}

fn json_rows(s: &str) -> Vec<Value> {
    let v: Value = serde_json::from_str(s).unwrap_or_else(|e| panic!("not JSON ({e}): {s}"));
    v.as_array().expect("a JSON array").clone()
}

fn num(v: &Value, key: &str) -> f64 {
    v[key]
        .as_f64()
        .unwrap_or_else(|| panic!("{key} is not a number in {v}"))
}

fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------------------------------------------
// store init / stats / data folder
// ---------------------------------------------------------------------------------------------------

#[test]
fn test_store_init_when_folder_is_missing_should_create_it_and_be_idempotent() {
    let dir = TempDir::new().unwrap();
    let db = dir.path().join("market").join("market.duckdb");
    assert!(!db.exists());
    ok(dir.path(), &["store", "init"]);
    assert!(db.exists());
    ok(dir.path(), &["store", "init"]);
    assert!(db.exists());
}

#[test]
fn test_store_init_when_data_exists_should_not_wipe_it() {
    let dir = seeded();
    ok(dir.path(), &["store", "init"]);
    let rows = json_rows(&ok(
        dir.path(),
        &["bars", "AAA", "--adjust", "raw", "--format", "json"],
    ));
    assert_eq!(rows.len(), 3);
}

#[test]
fn test_store_stats_when_store_is_fresh_should_report_zero_securities() {
    let dir = TempDir::new().unwrap();
    ok(dir.path(), &["store", "init"]);
    let s = ok(dir.path(), &["store", "stats"]);
    let line = s
        .lines()
        .find(|l| l.to_lowercase().contains("securities"))
        .unwrap_or_else(|| panic!("no securities line in: {s}"));
    assert!(line.contains('0'), "{line}");
}

#[test]
fn test_store_stats_when_data_exists_should_report_counts() {
    let dir = seeded();
    let s = ok(dir.path(), &["store", "stats"]).to_lowercase();
    let line_with = |needle: &str, exclude: Option<&str>| -> String {
        s.lines()
            .find(|l| l.contains(needle) && !exclude.is_some_and(|x| l.contains(x)))
            .unwrap_or_else(|| panic!("no `{needle}` line in: {s}"))
            .to_string()
    };
    assert!(line_with("securities", None).contains('2'));
    assert!(line_with("versions", None).contains('5'));
    assert!(line_with("bars", Some("versions")).contains('4'));
    assert!(
        s.contains("2024-03-01") && s.contains("2024-03-05"),
        "date range: {s}"
    );
}

#[test]
fn test_cli_when_data_dir_is_unset_should_use_the_platform_default_folder() {
    let dir = TempDir::new().unwrap();
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let mut c = cli(dir.path());
    c.env_remove("GHOST_ALPHA_MARKET_DIR")
        .env_remove("XDG_DATA_HOME")
        .env("HOME", &home)
        .args(["store", "init"]);
    let o = c.output().unwrap();
    assert!(o.status.success(), "{}", err(&o));
    let base = if cfg!(target_os = "macos") {
        home.join("Library/Application Support")
    } else {
        home.join(".local/share")
    };
    assert!(
        base.join("ghost-alpha/market/market.duckdb").exists(),
        "expected the default data folder under {}",
        base.display()
    );
}

#[test]
fn test_cli_when_config_sets_terminal_data_dir_should_use_it() {
    let dir = TempDir::new().unwrap();
    let data = dir.path().join("from_config");
    let mut c = cli(dir.path());
    c.env_remove("GHOST_ALPHA_MARKET_DIR")
        .args(["store", "init"]);
    let cwd = dir.path().join("cwd");
    let cfg = format!("[terminal]\ndata_dir = {:?}\n", data.display().to_string());
    std::fs::write(cwd.join("config.toml"), cfg).unwrap();
    let o = c.output().unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(data.join("market.duckdb").exists());
}

// ---------------------------------------------------------------------------------------------------
// bars
// ---------------------------------------------------------------------------------------------------

#[test]
fn test_bars_when_json_raw_should_print_stored_values() {
    let dir = seeded();
    let rows = json_rows(&ok(
        dir.path(),
        &["bars", "AAA", "--adjust", "raw", "--format", "json"],
    ));
    assert_eq!(rows.len(), 3);
    let dates: Vec<String> = rows.iter().map(|r| text(&r["date"])).collect();
    assert_eq!(dates, vec!["2024-03-01", "2024-03-04", "2024-03-05"]);
    for (r, (close, vol)) in rows.iter().zip([(100.0, 10.0), (51.0, 22.0), (52.0, 20.0)]) {
        assert!(near(num(r, "close"), close), "{r}");
        assert!(
            near(num(r, "open"), close)
                && near(num(r, "high"), close)
                && near(num(r, "low"), close)
        );
        assert!(near(num(r, "volume"), vol), "{r}");
    }
}

/// Split: 03-01 100/2 = 50, volume 10*2 = 20; later bars untouched.
#[test]
fn test_bars_when_json_split_should_apply_the_split() {
    let dir = seeded();
    let rows = json_rows(&ok(
        dir.path(),
        &["bars", "AAA", "--adjust", "split", "--format", "json"],
    ));
    assert!(near(num(&rows[0], "close"), 50.0), "{}", rows[0]);
    assert!(near(num(&rows[0], "volume"), 20.0), "{}", rows[0]);
    assert!(near(num(&rows[1], "close"), 51.0));
    assert!(near(num(&rows[2], "close"), 52.0));
}

/// Total: dividend 0.5 ex 03-05, c_prev = 51 (03-04, post-split basis) -> f = 1 - 0.5/51 = 0.990196...
///   03-01: 50 * f = 49.50980392...   03-04: 51 * f = 50.5   03-05: 52 (ex-date, untouched)
#[test]
fn test_bars_when_json_total_should_apply_split_and_dividend() {
    let dir = seeded();
    let rows = json_rows(&ok(
        dir.path(),
        &["bars", "AAA", "--adjust", "total", "--format", "json"],
    ));
    let f = 1.0 - 0.5 / 51.0;
    assert!(near(num(&rows[0], "close"), 50.0 * f), "{}", rows[0]);
    assert!(near(num(&rows[1], "close"), 50.5), "{}", rows[1]);
    assert!(near(num(&rows[2], "close"), 52.0), "{}", rows[2]);
    assert!(
        near(num(&rows[0], "volume"), 20.0),
        "volume only split-adjusted"
    );
}

#[test]
fn test_bars_when_csv_should_have_header_and_one_row_per_bar() {
    let dir = seeded();
    let s = ok(
        dir.path(),
        &["bars", "AAA", "--adjust", "split", "--format", "csv"],
    );
    let mut rdr = csv::Reader::from_reader(s.as_bytes());
    let header: Vec<String> = rdr.headers().unwrap().iter().map(String::from).collect();
    assert_eq!(
        header,
        vec!["date", "open", "high", "low", "close", "volume"]
    );
    let recs: Vec<csv::StringRecord> = rdr.records().map(|r| r.unwrap()).collect();
    assert_eq!(recs.len(), 3);
    assert_eq!(&recs[0][0], "2024-03-01");
    assert!(near(recs[0][4].parse::<f64>().unwrap(), 50.0));
    assert!(near(recs[0][5].parse::<f64>().unwrap(), 20.0));
    assert_eq!(&recs[2][0], "2024-03-05");
}

#[test]
fn test_bars_when_table_format_should_list_the_dates_and_respect_the_range() {
    let dir = seeded();
    for args in [
        vec!["bars", "AAA", "--adjust", "raw"],
        vec!["bars", "AAA", "--adjust", "raw", "--format", "table"],
    ] {
        let s = ok(dir.path(), &args);
        for dt in ["2024-03-01", "2024-03-04", "2024-03-05"] {
            assert!(s.contains(dt), "{args:?}: {s}");
        }
    }
    let s = ok(
        dir.path(),
        &[
            "bars",
            "AAA",
            "--adjust",
            "raw",
            "--from",
            "2024-03-04",
            "--to",
            "2024-03-04",
            "--format",
            "table",
        ],
    );
    assert!(s.contains("2024-03-04"));
    assert!(
        !s.contains("2024-03-01") && !s.contains("2024-03-05"),
        "{s}"
    );
}

#[test]
fn test_bars_when_from_and_to_are_given_should_filter_inclusively() {
    let dir = seeded();
    let rows = json_rows(&ok(
        dir.path(),
        &[
            "bars",
            "AAA",
            "--adjust",
            "raw",
            "--from",
            "2024-03-04",
            "--to",
            "2024-03-05",
            "--format",
            "json",
        ],
    ));
    let dates: Vec<String> = rows.iter().map(|r| text(&r["date"])).collect();
    assert_eq!(dates, vec!["2024-03-04", "2024-03-05"]);
}

/// BBB 03-01: 20 as first seen, revised to 21 on 03-20.
#[test]
fn test_bars_when_as_of_is_given_should_show_the_version_known_then() {
    let dir = seeded();
    let at = |as_of: Option<&str>| -> f64 {
        let mut args = vec!["bars", "BBB", "--format", "json"];
        if let Some(a) = as_of {
            args.extend(["--as-of", a]);
        }
        let rows = json_rows(&ok(dir.path(), &args));
        assert_eq!(rows.len(), 1, "{args:?}");
        num(&rows[0], "close")
    };
    assert!(near(at(Some("2024-03-10")), 20.0));
    assert!(near(at(Some("2024-03-20")), 21.0));
    assert!(near(at(None), 21.0), "as-of defaults to today");
}

#[test]
fn test_bars_when_as_of_precedes_a_split_should_show_unadjusted_prices() {
    let dir = seeded();
    let rows = json_rows(&ok(
        dir.path(),
        &[
            "bars",
            "AAA",
            "--adjust",
            "split",
            "--as-of",
            "2024-03-03",
            "--format",
            "json",
        ],
    ));
    assert_eq!(rows.len(), 1, "only 03-01 existed on 03-03");
    assert!(near(num(&rows[0], "close"), 100.0), "split not yet known");
}

#[test]
fn test_bars_when_ticker_has_no_rows_in_range_should_print_an_empty_array() {
    let dir = seeded();
    let rows = json_rows(&ok(
        dir.path(),
        &["bars", "AAA", "--from", "2030-01-01", "--format", "json"],
    ));
    assert!(rows.is_empty());
}

#[test]
fn test_bars_when_ticker_is_unknown_should_fail_naming_it() {
    let dir = seeded();
    let msg = fails(dir.path(), &["bars", "NOPE", "--format", "json"]);
    assert!(msg.contains("NOPE"), "{msg}");
}

#[test]
fn test_bars_when_arguments_are_invalid_should_fail_cleanly() {
    let dir = seeded();
    fails(dir.path(), &["bars", "AAA", "--adjust", "bogus"]);
    fails(dir.path(), &["bars", "AAA", "--format", "xml"]);
    fails(dir.path(), &["bars", "AAA", "--from", "not-a-date"]);
    fails(dir.path(), &["bars", "AAA", "--as-of", "2024-13-45"]);
    fails(dir.path(), &["bars"]);
}

// ---------------------------------------------------------------------------------------------------
// sql
// ---------------------------------------------------------------------------------------------------

#[test]
fn test_sql_when_json_should_print_objects_keyed_by_column() {
    let dir = seeded();
    let rows = json_rows(&ok(
        dir.path(),
        &[
            "sql",
            "SELECT security_id, count(*) AS n FROM daily_bars GROUP BY security_id ORDER BY security_id",
            "--format",
            "json",
        ],
    ));
    assert_eq!(rows.len(), 2);
    assert_eq!(text(&rows[0]["security_id"]), "AAA");
    assert_eq!(text(&rows[0]["n"]), "3");
    assert_eq!(text(&rows[1]["security_id"]), "BBB");
    assert_eq!(text(&rows[1]["n"]), "2");
}

#[test]
fn test_sql_when_csv_should_print_header_and_rows() {
    let dir = seeded();
    let s = ok(
        dir.path(),
        &[
            "sql",
            "SELECT security_id, name FROM securities ORDER BY security_id",
            "--format",
            "csv",
        ],
    );
    let mut rdr = csv::Reader::from_reader(s.as_bytes());
    let header: Vec<String> = rdr.headers().unwrap().iter().map(String::from).collect();
    assert_eq!(header, vec!["security_id", "name"]);
    let recs: Vec<csv::StringRecord> = rdr.records().map(|r| r.unwrap()).collect();
    assert_eq!(recs.len(), 2);
    assert_eq!(&recs[0][0], "AAA");
    assert_eq!(&recs[1][1], "BBB Corp");
}

#[test]
fn test_sql_when_table_format_should_contain_columns_and_values() {
    let dir = seeded();
    let s = ok(
        dir.path(),
        &["sql", "SELECT security_id, name FROM securities ORDER BY 1"],
    );
    for needle in ["security_id", "name", "AAA", "BBB Corp"] {
        assert!(s.contains(needle), "{needle} missing in {s}");
    }
}

#[test]
fn test_sql_when_max_rows_is_given_should_cap_the_output() {
    let dir = seeded();
    let rows = json_rows(&ok(
        dir.path(),
        &[
            "sql",
            "SELECT * FROM range(100)",
            "--max-rows",
            "3",
            "--format",
            "json",
        ],
    ));
    assert_eq!(rows.len(), 3);
}

#[test]
fn test_sql_when_statement_writes_should_fail_and_leave_the_store_unchanged() {
    let dir = seeded();
    for sql in [
        "DELETE FROM daily_bars",
        "DROP TABLE securities",
        "UPDATE securities SET name = 'x'",
        "SELECT 1; DROP TABLE daily_bars",
        "SELECT * FROM read_csv('/etc/hosts')",
    ] {
        fails(dir.path(), &["sql", sql]);
    }
    let rows = json_rows(&ok(
        dir.path(),
        &[
            "sql",
            "SELECT count(*) AS n FROM daily_bars",
            "--format",
            "json",
        ],
    ));
    assert_eq!(text(&rows[0]["n"]), "5");
}

#[test]
fn test_sql_when_statement_is_malformed_should_fail_cleanly() {
    let dir = seeded();
    fails(dir.path(), &["sql", "SELEKT nonsense"]);
    fails(dir.path(), &["sql", "SELECT * FROM no_such_table"]);
    fails(dir.path(), &["sql", "SELECT 1", "--format", "xml"]);
    fails(dir.path(), &["sql"]);
}

// ---------------------------------------------------------------------------------------------------
// Review round 1 (V1, V9): NULLs, key order, broken pipe, config handling
// ---------------------------------------------------------------------------------------------------

#[test]
fn test_sql_when_json_has_null_cells_should_write_json_null_and_keep_text_null_as_a_string() {
    let dir = seeded();
    let o = ok(
        dir.path(),
        &[
            "sql",
            "SELECT NULL AS n, 'NULL' AS s, '' AS e, 5 AS k",
            "--format",
            "json",
        ],
    );
    let rows = json_rows(&o);
    assert_eq!(rows.len(), 1);
    assert!(rows[0]["n"].is_null(), "SQL NULL must be JSON null: {o}");
    assert_eq!(rows[0]["s"], Value::String("NULL".to_string()));
    assert_eq!(rows[0]["e"], Value::String(String::new()));
    assert_eq!(text(&rows[0]["k"]), "5");
}

/// Keys come out in query column order (2 AS b, 1 AS a), not alphabetical.
#[test]
fn test_sql_when_json_should_keep_columns_in_query_order() {
    let dir = seeded();
    let o = ok(
        dir.path(),
        &["sql", "SELECT 2 AS b, 1 AS a", "--format", "json"],
    );
    let (pb, pa) = (o.find("\"b\""), o.find("\"a\""));
    assert!(pb.is_some() && pa.is_some(), "{o}");
    assert!(pb < pa, "column order lost: {o}");
    let rows = json_rows(&o);
    assert_eq!(text(&rows[0]["b"]), "2");
    assert_eq!(text(&rows[0]["a"]), "1");
}

/// Exotic types print instead of panicking.
#[test]
fn test_sql_when_cells_are_lists_and_times_should_print_text() {
    let dir = seeded();
    let rows = json_rows(&ok(
        dir.path(),
        &[
            "sql",
            "SELECT [1, 2] AS l, 1.5 AS x, TIME_NS '10:00:00' AS t",
            "--format",
            "json",
        ],
    ));
    assert_eq!(text(&rows[0]["l"]), "[1, 2]");
    assert_eq!(text(&rows[0]["x"]), "1.5");
    assert!(text(&rows[0]["t"]).starts_with("10:00:00"));
}

/// A reader that goes away early must not make the CLI panic or fail: exit 0, no panic on stderr.
#[test]
fn test_sql_when_stdout_is_closed_early_should_exit_zero_without_a_panic() {
    use std::io::Read;
    use std::process::Stdio;
    let dir = seeded();
    for format in ["json", "csv", "table"] {
        let mut child = cli(dir.path())
            .args([
                "sql",
                "SELECT i, repeat('x', 50) AS pad FROM range(200000) t(i)",
                "--max-rows",
                "200000",
                "--format",
                format,
            ])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdout = child.stdout.take().unwrap();
        let mut first = [0u8; 16];
        stdout.read_exact(&mut first).unwrap();
        drop(stdout);
        let mut stderr = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();
        let status = child.wait().unwrap();
        assert!(!stderr.contains("panicked"), "{format}: {stderr}");
        assert!(status.success(), "{format}: {status:?} {stderr}");
    }
}

/// The terminal's settings file is named by the `-c` flag. No env override, an isolated HOME and cwd:
/// only that file can decide the data folder.
fn settings_cli(dir: &Path) -> Command {
    let mut c = cli(dir);
    c.env_remove("GHOST_ALPHA_MARKET_DIR")
        .env_remove("XDG_DATA_HOME")
        .env("HOME", dir.join("home"));
    std::fs::create_dir_all(dir.join("home")).unwrap();
    c
}

#[test]
fn test_cli_when_explicit_settings_file_is_missing_should_fail() {
    let dir = TempDir::new().unwrap();
    // An explicit path, including the literal default name when it is given with -c.
    for args in [
        vec!["-c", "config.toml", "store", "init"],
        vec!["-c", "/nonexistent/dir/cfg.toml", "store", "init"],
        vec!["--config", "missing.toml", "store", "stats"],
    ] {
        let o = settings_cli(dir.path()).args(&args).output().unwrap();
        assert!(!o.status.success(), "{args:?} should fail: {}", out(&o));
        assert!(!err(&o).trim().is_empty(), "{args:?}");
    }
    assert!(!dir.path().join("home").join(".local").exists());
    assert!(!dir.path().join("home").join("Library").exists());
}

#[test]
fn test_cli_when_data_dir_is_not_a_string_should_fail_instead_of_using_the_default() {
    let dir = TempDir::new().unwrap();
    let file = dir.path().join("cwd").join("config.toml");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    for body in [
        "[terminal]\ndata_dir = 5\n",
        "[terminal]\ndata_dir = true\n",
        "[terminal]\ndata_dir = [\"a\"]\n",
    ] {
        std::fs::write(&file, body).unwrap();
        let o = settings_cli(dir.path())
            .args(["store", "init"])
            .output()
            .unwrap();
        assert!(!o.status.success(), "{body:?} should fail: {}", out(&o));
        assert!(err(&o).contains("data_dir"), "{body:?}: {}", err(&o));
    }
    assert!(!dir.path().join("home").join("Library").exists());
    assert!(!dir.path().join("home").join(".local").exists());
}

#[test]
fn test_cli_when_data_dir_starts_with_tilde_should_expand_to_home() {
    let dir = TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("cwd")).unwrap();
    std::fs::write(
        dir.path().join("cwd").join("config.toml"),
        "[terminal]\ndata_dir = \"~/mkt\"\n",
    )
    .unwrap();
    let o = settings_cli(dir.path())
        .args(["store", "init"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(dir.path().join("home/mkt/market.duckdb").exists());
    assert!(
        !dir.path().join("cwd/~").exists(),
        "a literal `~` folder must not be created"
    );
}

#[test]
fn test_cli_when_data_dir_is_relative_should_resolve_against_the_settings_file_folder() {
    let dir = TempDir::new().unwrap();
    let folder = dir.path().join("cfgdir");
    std::fs::create_dir_all(&folder).unwrap();
    let file = folder.join("terminal.toml");
    std::fs::write(&file, "[terminal]\ndata_dir = \"data\"\n").unwrap();
    let o = settings_cli(dir.path())
        .args(["-c", file.to_str().unwrap(), "store", "init"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(folder.join("data/market.duckdb").exists());
    assert!(
        !dir.path().join("cwd/data").exists(),
        "must not resolve against the cwd"
    );
}

#[test]
fn test_cli_when_env_dir_is_set_should_not_read_the_settings_file_at_all() {
    let dir = TempDir::new().unwrap();
    let cwd = dir.path().join("cwd");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::write(cwd.join("config.toml"), "this is [not toml\n").unwrap();
    // `cli()` sets GHOST_ALPHA_MARKET_DIR to <dir>/market.
    let o = cli(dir.path()).args(["store", "init"]).output().unwrap();
    assert!(o.status.success(), "{}", err(&o));
    assert!(dir.path().join("market/market.duckdb").exists());
    // Even an explicit, missing file is not consulted when the env var decides.
    let o = cli(dir.path())
        .args(["-c", "/nonexistent/cfg.toml", "store", "stats"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", err(&o));
}

// ---------------------------------------------------------------------------------------------------
// Review round 2 (W4): broken pipe for every subcommand, huge --max-rows
// ---------------------------------------------------------------------------------------------------

/// Spawns the CLI with stdout closed on our side straight away (so its first write hits a closed pipe),
/// then checks the exit code and that nothing panicked.
#[track_caller]
fn run_with_closed_stdout(dir: &Path, args: &[&str]) {
    use std::io::Read;
    use std::process::Stdio;
    let mut child = cli(dir)
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(child.stdout.take());
    let mut stderr = String::new();
    child
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut stderr)
        .unwrap();
    let status = child.wait().unwrap();
    assert!(!stderr.contains("panicked"), "{args:?}: {stderr}");
    assert!(status.success(), "{args:?}: {status:?} {stderr}");
}

#[test]
fn test_cli_when_stdout_is_closed_should_exit_zero_for_every_subcommand() {
    let dir = seeded();
    run_with_closed_stdout(dir.path(), &["store", "init"]);
    run_with_closed_stdout(dir.path(), &["store", "stats"]);
    run_with_closed_stdout(
        dir.path(),
        &["bars", "AAA", "--adjust", "raw", "--format", "json"],
    );
    run_with_closed_stdout(dir.path(), &["bars", "AAA", "--format", "csv"]);
    run_with_closed_stdout(dir.path(), &["sql", "SELECT 1 AS x", "--format", "json"]);
    run_with_closed_stdout(dir.path(), &["sql", "SELECT 1 AS x"]);
}

#[test]
fn test_cli_when_max_rows_is_huge_should_work_as_no_practical_cap() {
    let dir = seeded();
    for cap in ["9223372036854775807", "18446744073709551615"] {
        let o = run(
            dir.path(),
            &[
                "sql",
                "SELECT * FROM range(3) t(i)",
                "--max-rows",
                cap,
                "--format",
                "json",
            ],
        );
        assert!(
            o.status.success(),
            "--max-rows {cap}: stdout={} stderr={}",
            out(&o),
            err(&o)
        );
        assert_eq!(json_rows(&out(&o)).len(), 3, "--max-rows {cap}");
        let e = err(&o);
        assert!(
            !e.contains("COLUMNS(") && !e.contains("LIMIT"),
            "wrapper text leaked: {e}"
        );
    }
}
