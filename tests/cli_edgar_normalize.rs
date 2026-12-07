//! Binary-level tests for `ghost-alpha edgar normalize --facts-file` (F1a, hermetic, no network).
//!
//! Contract pinned (spec section 2.4 "CLI (small)"):
//!
//! ```text
//! ghost-alpha edgar normalize <TICKER> --facts-file <PATH> [--as-of YYYY-MM-DD =today]
//!        [--annual | --quarterly (mutually exclusive; default annual)] [--format table|json =table]
//! ```
//!
//! - `--facts-file` loads a SEC companyfacts JSON document from disk instead of fetching; no network,
//!   no User-Agent, no config file are needed in that mode (the tests unset every GHOST_ALPHA_* variable
//!   and point the SEC base URLs at a closed port, so any fetch attempt fails the test).
//!   `<TICKER>` stays a required positional (used only for display when `--facts-file` is given).
//! - The built-in concept table is used. `--as-of` defaults to today.
//! - `--annual` prints only FY periods; `--quarterly` prints only Q1..Q4 periods (Q4 derived).
//! - `--format json`: stdout is exactly one JSON array of periods, ascending, each the serde form of
//!   `StandardPeriod`:
//!   `{"fiscal_year":2023,"fiscal_period":"FY","start":"2023-01-01","end":"2023-12-31","non_usd":false,
//!     "items":{"revenue":{"value":1000.0,"provenance":{"concept":"us-gaap:Revenues","form":"10-K",
//!     "filed":"2024-02-14","accn":"..","derived_from":[]}}}}`
//!   Items are keyed by snake_case line-item name; absent items are absent keys; `derived_from` is an array
//!   of line-item names. Diagnostics go to stderr only.
//! - `--format table` (default): human-readable text on stdout. Free-form except that it must contain, for
//!   every period, the end date (YYYY-MM-DD), each resolved line-item snake_case name, its value printed as
//!   plain digits without thousands separators (e.g. `1234000`, a fractional part is allowed), and the
//!   provenance concept and accession number. Missing items are not printed as `0`.
//! - Errors (unreadable file, invalid JSON, invalid `--as-of`, both `--annual` and `--quarterly`) exit non-zero
//!   with a message on stderr and nothing on stdout.

use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;

#[path = "fundamentals_support/facts.rs"]
mod support;
use support::{facts_json, Fx};

fn scratch_cwd() -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "ghost_alpha_edgar_normalize_cwd_{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn ghost() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_ghost-alpha"));
    c.current_dir(scratch_cwd()).env("RUST_LOG", "error");
    for (k, _) in std::env::vars_os() {
        let k_s = k.to_string_lossy().to_uppercase();
        if k_s.starts_with("GHOST_ALPHA_") || k_s.starts_with("FINNHUB") {
            c.env_remove(&k);
        }
    }
    // Any attempt to fetch from SEC hits a closed port and fails.
    c.env("GHOST_ALPHA_EDGAR_DATA_URL", "http://127.0.0.1:9")
        .env("GHOST_ALPHA_EDGAR_WWW_URL", "http://127.0.0.1:9")
        .env(
            "GHOST_ALPHA_EDGAR_CACHE_DIR",
            scratch_cwd().join("cache-is-a-dir-nobody-uses"),
        );
    c
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}
fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}
fn describe(o: &Output) -> String {
    format!(
        "status={:?}\n--- stdout ---\n{}\n--- stderr ---\n{}",
        o.status,
        stdout(o),
        stderr(o)
    )
}

/// A failing run that reached the `normalize` handler (not clap rejecting the unknown subcommand).
fn assert_rejected_by_normalize(o: &Output) {
    assert!(!o.status.success(), "{}", describe(o));
    assert!(stdout(o).trim().is_empty(), "{}", describe(o));
    assert!(
        !stderr(o).contains("unrecognized subcommand"),
        "normalize subcommand must exist:\n{}",
        describe(o)
    );
}

fn write_facts(dir: &TempDir, rows: &[Fx]) -> PathBuf {
    let p = dir.path().join("facts.json");
    std::fs::write(&p, facts_json(rows)).unwrap();
    p
}

fn normalize(file: &Path, extra: &[&str]) -> Output {
    ghost()
        .args(["edgar", "normalize", "SYNTH", "--facts-file"])
        .arg(file)
        .args(extra)
        .output()
        .unwrap()
}

fn json_periods(o: &Output) -> Vec<Value> {
    assert!(o.status.success(), "{}", describe(o));
    let v: Value = serde_json::from_str(&stdout(o))
        .unwrap_or_else(|e| panic!("stdout is not JSON ({e}): {}", describe(o)));
    v.as_array()
        .unwrap_or_else(|| panic!("stdout must be a JSON array: {}", describe(o)))
        .clone()
}

/// Calendar 2022 (amended later) and 2023, plus 2023 quarters for Q4 derivation. Builtin-table concepts.
fn rows() -> Vec<Fx> {
    let rev = "us-gaap:Revenues";
    let ni = "us-gaap:NetIncomeLoss";
    vec![
        Fx::annual(
            rev,
            "2022-01-01",
            "2022-12-31",
            1000000.0,
            "2023-02-15",
            "0000999999-23-000010",
        ),
        Fx::annual(
            rev,
            "2022-01-01",
            "2022-12-31",
            1100000.0,
            "2023-06-01",
            "0000999999-23-000020",
        )
        .form("10-K/A"),
        Fx::annual(
            rev,
            "2023-01-01",
            "2023-12-31",
            2000000.0,
            "2024-02-14",
            "0000999999-24-000010",
        ),
        Fx::annual(
            ni,
            "2023-01-01",
            "2023-12-31",
            -50.5,
            "2024-02-14",
            "0000999999-24-000010",
        ),
        Fx::quarter(
            rev,
            "Q1",
            "2023-01-01",
            "2023-03-31",
            400000.0,
            "2023-05-05",
            "0000999999-23-000030",
        ),
        Fx::quarter(
            rev,
            "Q2",
            "2023-04-01",
            "2023-06-30",
            500000.0,
            "2023-08-04",
            "0000999999-23-000040",
        ),
        Fx::quarter(
            rev,
            "Q3",
            "2023-07-01",
            "2023-09-30",
            600000.0,
            "2023-11-03",
            "0000999999-23-000050",
        ),
        Fx::instant(
            "us-gaap:Assets",
            "2023-12-31",
            7777000.0,
            "10-K",
            "2024-02-14",
            "0000999999-24-000010",
        ),
    ]
}

#[test]
fn test_normalize_cli_when_json_annual_should_print_fy_periods_with_provenance() {
    let dir = TempDir::new().unwrap();
    let f = write_facts(&dir, &rows());
    let o = normalize(&f, &["--as-of", "2024-12-31", "--format", "json"]);
    let ps = json_periods(&o);
    assert_eq!(ps.len(), 2, "{}", describe(&o));
    assert!(ps.iter().all(|p| p["fiscal_period"] == "FY"));
    assert_eq!(ps[0]["fiscal_year"], 2022);
    assert_eq!(ps[1]["fiscal_year"], 2023);
    assert_eq!(ps[1]["start"], "2023-01-01");
    assert_eq!(ps[1]["end"], "2023-12-31");

    let rev = &ps[1]["items"]["revenue"];
    assert_eq!(rev["value"], 2000000.0);
    assert_eq!(rev["provenance"]["concept"], "us-gaap:Revenues");
    assert_eq!(rev["provenance"]["form"], "10-K");
    assert_eq!(rev["provenance"]["filed"], "2024-02-14");
    assert_eq!(rev["provenance"]["accn"], "0000999999-24-000010");
    assert_eq!(rev["provenance"]["derived_from"], serde_json::json!([]));

    assert_eq!(ps[1]["items"]["net_income"]["value"], -50.5);
    assert_eq!(ps[1]["items"]["total_assets"]["value"], 7777000.0);
    assert!(
        ps[1]["items"].get("gross_profit").is_none() && ps[1]["items"].get("cash").is_none(),
        "missing items are absent keys, not zero"
    );
}

#[test]
fn test_normalize_cli_when_as_of_before_amendment_should_show_original_value() {
    let dir = TempDir::new().unwrap();
    let f = write_facts(&dir, &rows());

    let before = json_periods(&normalize(
        &f,
        &["--as-of", "2023-05-31", "--format", "json"],
    ));
    assert_eq!(before.len(), 1);
    assert_eq!(before[0]["items"]["revenue"]["value"], 1000000.0);
    assert_eq!(before[0]["items"]["revenue"]["provenance"]["form"], "10-K");

    let after = json_periods(&normalize(
        &f,
        &["--as-of", "2023-06-01", "--format", "json"],
    ));
    assert_eq!(after.len(), 1);
    assert_eq!(after[0]["items"]["revenue"]["value"], 1100000.0);
    assert_eq!(after[0]["items"]["revenue"]["provenance"]["form"], "10-K/A");
    assert_eq!(
        after[0]["items"]["revenue"]["provenance"]["accn"],
        "0000999999-23-000020"
    );
}

#[test]
fn test_normalize_cli_when_quarterly_should_print_quarters_with_derived_q4() {
    let dir = TempDir::new().unwrap();
    let f = write_facts(&dir, &rows());
    let o = normalize(
        &f,
        &["--quarterly", "--as-of", "2024-12-31", "--format", "json"],
    );
    let ps = json_periods(&o);
    let fps: Vec<&str> = ps
        .iter()
        .map(|p| p["fiscal_period"].as_str().unwrap())
        .collect();
    assert_eq!(fps, vec!["Q1", "Q2", "Q3", "Q4"], "{}", describe(&o));
    let q4 = &ps[3];
    assert_eq!(q4["end"], "2023-12-31");
    assert_eq!(q4["items"]["revenue"]["value"], 500000.0);
    let prov = &q4["items"]["revenue"]["provenance"];
    assert_eq!(prov["derived_from"], serde_json::json!(["revenue"]));
    assert!(prov["concept"].is_null() && prov["accn"].is_null());
}

#[test]
fn test_normalize_cli_when_annual_flag_explicit_should_match_the_default() {
    let dir = TempDir::new().unwrap();
    let f = write_facts(&dir, &rows());
    let default = normalize(&f, &["--as-of", "2024-12-31", "--format", "json"]);
    let explicit = normalize(
        &f,
        &["--annual", "--as-of", "2024-12-31", "--format", "json"],
    );
    assert!(default.status.success(), "{}", describe(&default));
    assert_eq!(stdout(&default), stdout(&explicit));
}

#[test]
fn test_normalize_cli_when_table_format_should_show_dates_items_values_and_provenance() {
    let dir = TempDir::new().unwrap();
    let f = write_facts(&dir, &rows());
    let o = normalize(&f, &["--as-of", "2024-12-31"]);
    assert!(o.status.success(), "{}", describe(&o));
    let out = stdout(&o);
    for needle in [
        "2023-12-31",
        "revenue",
        "2000000",
        "us-gaap:Revenues",
        "0000999999-24-000010",
        "net_income",
        "-50.5",
        "total_assets",
        "7777000",
        "2022-12-31",
        "1100000",
        "0000999999-23-000020",
    ] {
        assert!(
            out.contains(needle),
            "table output lacks {needle:?}:\n{out}"
        );
    }
    assert!(
        !out.contains("gross_profit") && !out.contains("cash "),
        "missing items are not printed:\n{out}"
    );
    assert!(
        serde_json::from_str::<Value>(&out).is_err(),
        "table output is not JSON"
    );
}

#[test]
fn test_normalize_cli_when_table_format_is_explicit_should_match_the_default() {
    let dir = TempDir::new().unwrap();
    let f = write_facts(&dir, &rows());
    let default = normalize(&f, &["--as-of", "2024-12-31"]);
    let explicit = normalize(&f, &["--as-of", "2024-12-31", "--format", "table"]);
    assert!(default.status.success(), "{}", describe(&default));
    assert_eq!(stdout(&default), stdout(&explicit));
}

#[test]
fn test_normalize_cli_when_as_of_omitted_should_default_to_today_and_show_all_periods() {
    let dir = TempDir::new().unwrap();
    let f = write_facts(&dir, &rows());
    let ps = json_periods(&normalize(&f, &["--format", "json"]));
    assert_eq!(ps.len(), 2);
    assert_eq!(ps[0]["items"]["revenue"]["value"], 1100000.0);
}

#[test]
fn test_normalize_cli_when_as_of_before_all_filings_should_print_empty_json_array() {
    let dir = TempDir::new().unwrap();
    let f = write_facts(&dir, &rows());
    let o = normalize(&f, &["--as-of", "2000-01-01", "--format", "json"]);
    assert!(json_periods(&o).is_empty());
}

#[test]
fn test_normalize_cli_when_json_should_keep_stdout_clean_json_only() {
    let dir = TempDir::new().unwrap();
    let f = write_facts(&dir, &rows());
    let o = normalize(&f, &["--as-of", "2024-12-31", "--format", "json"]);
    let out = stdout(&o);
    assert!(
        out.trim_start().starts_with('['),
        "stdout must be only the JSON array:\n{out}"
    );
    serde_json::from_str::<Value>(&out).unwrap();
}

#[test]
fn test_normalize_cli_when_facts_file_missing_should_fail_with_message_on_stderr() {
    let dir = TempDir::new().unwrap();
    let missing = dir.path().join("nope.json");
    let o = normalize(&missing, &["--format", "json"]);
    assert_rejected_by_normalize(&o);
    assert!(
        stderr(&o).contains("nope.json"),
        "stderr should name the file:\n{}",
        describe(&o)
    );
}

#[test]
fn test_normalize_cli_when_facts_file_is_not_companyfacts_json_should_fail() {
    let dir = TempDir::new().unwrap();
    let p = dir.path().join("bad.json");
    std::fs::write(&p, "{ not json").unwrap();
    let o = normalize(&p, &[]);
    assert_rejected_by_normalize(&o);
}

#[test]
fn test_normalize_cli_when_as_of_is_not_a_date_should_fail() {
    let dir = TempDir::new().unwrap();
    let f = write_facts(&dir, &rows());
    let o = normalize(&f, &["--as-of", "yesterday"]);
    assert_rejected_by_normalize(&o);
    assert!(
        stderr(&o).contains("as-of") || stderr(&o).contains("yesterday"),
        "{}",
        describe(&o)
    );
}

#[test]
fn test_normalize_cli_when_annual_and_quarterly_both_given_should_fail() {
    let dir = TempDir::new().unwrap();
    let f = write_facts(&dir, &rows());
    let o = normalize(&f, &["--annual", "--quarterly"]);
    assert_rejected_by_normalize(&o);
    assert!(
        stderr(&o).contains("--annual") || stderr(&o).contains("--quarterly"),
        "{}",
        describe(&o)
    );
}

#[test]
fn test_normalize_cli_when_help_requested_should_list_the_flags() {
    let o = ghost()
        .args(["edgar", "normalize", "--help"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", describe(&o));
    let out = stdout(&o);
    for flag in [
        "--facts-file",
        "--as-of",
        "--annual",
        "--quarterly",
        "--format",
    ] {
        assert!(out.contains(flag), "help lacks {flag}:\n{out}");
    }
}

#[test]
fn test_normalize_cli_when_edgar_help_should_list_normalize_subcommand() {
    let o = ghost().args(["edgar", "--help"]).output().unwrap();
    assert!(o.status.success(), "{}", describe(&o));
    assert!(stdout(&o).contains("normalize"), "{}", stdout(&o));
}
