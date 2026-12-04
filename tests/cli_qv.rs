//! Binary-level tests for `ghost-alpha qv bands ...` (hermetic: no network, no config.toml).
//!
//! CLI contract pinned here:
//!   ghost-alpha [-c FILE] qv bands --iv-bear X --iv-base Y --iv-bull Z --tier A|B|C
//!        [--price P] [--format table|json =table]
//!   json: stdout is exactly one JSON object with keys tier, margin_of_safety, iv{bear,base,bull},
//!        buy_below, ladder[{price,fraction}], trim_above, sell_above, price (number|null),
//!        zone ("buy_1"|"buy_2"|"buy_3"|"hold"|"trim"|"sell_above"|null).
//!   table: human text containing each band price (two decimals).
//!   `[quality_value]` of an existing -c file overrides defaults; missing file => defaults.
//!   Failures: non-zero exit, message on stderr, no panic.
//! Ambiguity resolved: `tier` is serialized as the string "A"/"B"/"C".

use serde_json::Value;
use std::path::PathBuf;
use std::process::{Command, Output};
use tempfile::TempDir;

fn scratch_cwd() -> PathBuf {
    let d = std::env::temp_dir().join(format!("ghost_alpha_qv_cli_cwd_{}", std::process::id()));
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

const IV: [&str; 6] = ["--iv-bear", "214", "--iv-base", "262", "--iv-bull", "301"];

fn bands(config: Option<&str>, tier: &str, extra: &[&str]) -> Output {
    let mut c = ghost();
    if let Some(cfg) = config {
        c.args(["-c", cfg]);
    }
    c.args(["qv", "bands"])
        .args(IV)
        .args(["--tier", tier])
        .args(extra)
        .output()
        .expect("spawn ghost-alpha")
}

fn json(o: &Output) -> Value {
    assert!(o.status.success(), "{}", describe(o));
    serde_json::from_str(stdout(o).trim())
        .unwrap_or_else(|e| panic!("stdout is not one pure JSON object ({e})\n{}", describe(o)))
}

fn num(v: &Value, key: &str) -> f64 {
    v[key]
        .as_f64()
        .unwrap_or_else(|| panic!("{key} not a number in {v}"))
}

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

fn write_cfg(dir: &TempDir, body: &str) -> String {
    let p = dir.path().join("qv_cli_test.toml");
    std::fs::write(&p, body).unwrap();
    p.to_string_lossy().to_string()
}

#[test]
fn test_qv_bands_json_when_golden_tier_a_should_emit_full_object() {
    let v = json(&bands(None, "A", &["--format", "json"]));
    assert_eq!(v["tier"], "A");
    assert!(close(num(&v, "margin_of_safety"), 0.15));
    assert!(close(num(&v["iv"], "bear"), 214.0));
    assert!(close(num(&v["iv"], "base"), 262.0));
    assert!(close(num(&v["iv"], "bull"), 301.0));
    assert!(close(num(&v, "buy_below"), 222.70));
    assert!(close(num(&v, "trim_above"), 327.50));
    assert!(close(num(&v, "sell_above"), 331.10));
    let ladder = v["ladder"].as_array().expect("ladder array");
    assert_eq!(ladder.len(), 3);
    let want = [(222.70, 0.40), (200.43, 0.30), (178.16, 0.30)];
    for (step, (p, f)) in ladder.iter().zip(want) {
        assert!(close(num(step, "price"), p), "{step}");
        assert!(close(num(step, "fraction"), f), "{step}");
    }
    assert!(v["price"].is_null());
    assert!(v["zone"].is_null());
}

#[test]
fn test_qv_bands_json_when_tier_b_should_use_tier_b_margin() {
    let v = json(&bands(None, "B", &["--format", "json"]));
    assert_eq!(v["tier"], "B");
    assert!(close(num(&v, "margin_of_safety"), 0.25));
    assert!(close(num(&v, "buy_below"), 196.50));
}

#[test]
fn test_qv_bands_json_when_price_given_should_report_zone() {
    let cases = [
        ("150", "buy_3"),
        ("190", "buy_2"),
        ("210", "buy_1"),
        ("250", "hold"),
        ("327.50", "trim"),
        ("400", "sell_above"),
    ];
    for (price, zone) in cases {
        let v = json(&bands(None, "A", &["--price", price, "--format", "json"]));
        assert!(
            close(num(&v, "price"), price.parse().unwrap()),
            "price {price}"
        );
        assert_eq!(v["zone"], zone, "price {price}");
    }
}

#[test]
fn test_qv_bands_table_when_default_format_should_show_every_band_price() {
    let o = bands(None, "A", &[]);
    assert!(o.status.success(), "{}", describe(&o));
    let out = stdout(&o);
    for p in ["222.70", "200.43", "178.16", "327.50", "331.10"] {
        assert!(out.contains(p), "missing {p}\n{out}");
    }
}

#[test]
fn test_qv_bands_json_when_config_overrides_mos_tier_a_should_change_buy_below() {
    let dir = TempDir::new().unwrap();
    let cfg = write_cfg(&dir, "[quality_value]\nmos_tier_a = 0.20\n");
    let v = json(&bands(Some(&cfg), "A", &["--format", "json"]));
    assert!(close(num(&v, "margin_of_safety"), 0.20));
    assert!(close(num(&v, "buy_below"), 209.60), "{v}");
    // untouched keys keep defaults
    assert!(close(num(&v, "trim_above"), 327.50));
}

#[test]
fn test_qv_bands_json_when_config_file_missing_should_use_defaults() {
    let dir = TempDir::new().unwrap();
    let missing = dir.path().join("does_not_exist.toml");
    let v = json(&bands(
        Some(missing.to_str().unwrap()),
        "A",
        &["--format", "json"],
    ));
    assert!(close(num(&v, "buy_below"), 222.70));
}

#[test]
fn test_qv_bands_json_when_config_has_no_quality_section_should_use_defaults() {
    let dir = TempDir::new().unwrap();
    let cfg = write_cfg(&dir, "[storage]\n");
    let v = json(&bands(Some(&cfg), "A", &["--format", "json"]));
    assert!(close(num(&v, "buy_below"), 222.70));
}

fn assert_clean_failure(o: &Output) {
    assert!(!o.status.success(), "{}", describe(o));
    assert!(!stderr(o).trim().is_empty(), "{}", describe(o));
    assert!(!stderr(o).contains("panicked"), "{}", describe(o));
    assert_ne!(o.status.code(), Some(101), "{}", describe(o));
    // must be a qv-level rejection, not clap not knowing the subcommand
    assert!(
        !stderr(o).contains("unrecognized subcommand"),
        "{}",
        describe(o)
    );
}

#[test]
fn test_qv_bands_when_bear_above_base_should_fail_cleanly() {
    let o = ghost()
        .args(["qv", "bands", "--iv-bear", "300", "--iv-base", "262"])
        .args(["--iv-bull", "301", "--tier", "A"])
        .output()
        .unwrap();
    assert_clean_failure(&o);
}

#[test]
fn test_qv_bands_when_base_above_bull_should_fail_cleanly() {
    let o = ghost()
        .args(["qv", "bands", "--iv-bear", "200", "--iv-base", "320"])
        .args(["--iv-bull", "301", "--tier", "A"])
        .output()
        .unwrap();
    assert_clean_failure(&o);
}

#[test]
fn test_qv_bands_when_non_positive_iv_should_fail_cleanly() {
    let o = ghost()
        .args(["qv", "bands", "--iv-bear", "0", "--iv-base", "262"])
        .args(["--iv-bull", "301", "--tier", "A"])
        .output()
        .unwrap();
    assert_clean_failure(&o);
}

#[test]
fn test_qv_bands_when_tier_invalid_should_fail_cleanly() {
    assert_clean_failure(&bands(None, "D", &[]));
}

#[test]
fn test_qv_bands_when_config_invalid_should_fail_cleanly() {
    let dir = TempDir::new().unwrap();
    for body in [
        "[quality_value]\nmos_tier_a = 1.5\n",
        "[quality_value]\ntrim_above_mult = 0.9\n",
        "[quality_value]\nlookback_mode = \"rolling\"\n",
    ] {
        let cfg = write_cfg(&dir, body);
        assert_clean_failure(&bands(Some(&cfg), "A", &["--format", "json"]));
    }
}
