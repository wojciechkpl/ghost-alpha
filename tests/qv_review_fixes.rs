//! Regression tests for the code-review should-fixes on the QV slice.
//! Choices: degenerate-IV CLI cases use bear=base=bull; the config-validation test goes
//! through `AppConfig::from_file` (the public load path that calls the private `validate`).

use ghost_alpha::config::AppConfig;
use ghost_alpha::strategy::quality_value::{
    price_bands, IntrinsicValue, QualityTier, QualityValueConfig,
};
use std::process::{Command, Output};
use tempfile::TempDir;

fn cents(x: f64) -> i64 {
    (x * 100.0).round() as i64
}

// ------------------------------------------------------------ 1. rounding

#[test]
fn test_price_bands_when_base_100_30_tier_b_should_round_on_exact_decimal() {
    let iv = IntrinsicValue::new(100.30, 100.30, 100.30).unwrap();
    let b = price_bands(&iv, QualityTier::B, &QualityValueConfig::default());
    assert_eq!(cents(b.buy_below), 7523, "buy_below {}", b.buy_below);
    assert_eq!(cents(b.ladder[0].price), 7523);
}

#[test]
fn test_price_bands_when_every_cent_base_should_match_integer_oracle() {
    let cfg = QualityValueConfig::default();
    let tiers = [
        (QualityTier::A, 15i64),
        (QualityTier::B, 25),
        (QualityTier::C, 35),
    ];
    let mut bad = Vec::new();
    for base_c in 100i64..=99_999 {
        let bull_c = (base_c * 115 + 50) / 100;
        let iv = IntrinsicValue::new(
            base_c as f64 / 100.0,
            base_c as f64 / 100.0,
            bull_c as f64 / 100.0,
        )
        .unwrap();
        let trim = (base_c * 125 * 2 + 100) / 200;
        let sell = ((bull_c * 110 * 2 + 100) / 200).max(trim);
        for (tier, m) in tiers {
            let k = base_c * (100 - m);
            let want = [
                (k * 2 + 100) / 200,
                (k * 9 * 2 + 1000) / 2000,
                (k * 8 * 2 + 1000) / 2000,
                trim,
                sell,
            ];
            let b = price_bands(&iv, tier, &cfg);
            let got = [
                cents(b.buy_below),
                cents(b.ladder[1].price),
                cents(b.ladder[2].price),
                cents(b.trim_above),
                cents(b.sell_above),
            ];
            // ladder[0] must equal buy_below
            if got != want || cents(b.ladder[0].price) != want[0] {
                if bad.len() < 10 {
                    bad.push(format!(
                        "base={base_c}c tier={tier:?} got={got:?} want={want:?}"
                    ));
                } else {
                    break;
                }
            }
        }
    }
    assert!(
        bad.is_empty(),
        "oracle mismatches (first 10):\n{}",
        bad.join("\n")
    );
}

// ------------------------------------------------------------ 2. AppConfig validation

fn write(dir: &TempDir, name: &str, body: &str) -> String {
    let p = dir.path().join(name);
    std::fs::write(&p, body).unwrap();
    p.to_string_lossy().to_string()
}

#[test]
fn test_app_config_from_file_when_quality_value_invalid_should_fail_validation() {
    let dir = TempDir::new().unwrap();
    let base = "[plugins]\nactive_provider = \"yahoo\"\n";
    let ok = write(
        &dir,
        "ok.toml",
        &format!("{base}[quality_value]\nmos_tier_a = 0.2\n"),
    );
    assert!(
        AppConfig::from_file(&ok).is_ok(),
        "control config must load"
    );
    let bad = write(
        &dir,
        "bad.toml",
        &format!("{base}[quality_value]\nmos_tier_a = 1.5\n"),
    );
    assert!(AppConfig::from_file(&bad).is_err());
}

// ------------------------------------------------------------ CLI helpers

fn ghost() -> Command {
    let d = std::env::temp_dir().join(format!("ghost_alpha_qv_rf_cwd_{}", std::process::id()));
    std::fs::create_dir_all(&d).unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_ghost-alpha"));
    c.current_dir(d).env("RUST_LOG", "error");
    for (k, _) in std::env::vars_os() {
        let s = k.to_string_lossy().to_uppercase();
        if s.starts_with("GHOST_ALPHA_") || s.starts_with("FINNHUB") {
            c.env_remove(&k);
        }
    }
    c
}

fn so(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).to_string()
}
fn se(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).to_string()
}

fn run(cfg: Option<&str>, bear: &str, base: &str, bull: &str, extra: &[&str]) -> Output {
    let mut c = ghost();
    if let Some(p) = cfg {
        c.args(["-c", p]);
    }
    c.args([
        "qv",
        "bands",
        "--iv-bear",
        bear,
        "--iv-base",
        base,
        "--iv-bull",
        bull,
    ])
    .args(["--tier", "C", "--format", "json"])
    .args(extra)
    .output()
    .unwrap()
}

fn assert_rejected(o: &Output) {
    let ctx = format!("status={:?}\nstdout={}\nstderr={}", o.status, so(o), se(o));
    assert!(!o.status.success(), "{ctx}");
    assert!(!se(o).trim().is_empty(), "{ctx}");
    assert!(so(o).trim().is_empty(), "stdout must be empty: {ctx}");
    assert!(!se(o).contains("panicked"), "{ctx}");
    assert!(!se(o).contains("unrecognized subcommand"), "{ctx}");
}

// ------------------------------------------------------------ 3. degenerate bands

#[test]
fn test_qv_bands_when_iv_degenerate_should_be_rejected() {
    for v in ["0.10", "0.01", "0.001", "1e307"] {
        let o = run(None, v, v, v, &[]);
        let ctx = format!("iv={v}");
        assert!(!o.status.success(), "{ctx}\nstdout={}", so(&o));
        assert_rejected(&o);
    }
}

#[test]
fn test_qv_bands_when_price_not_positive_finite_should_be_rejected() {
    for p in ["0", "-5", "NaN"] {
        let o = run(None, "214", "262", "301", &["--price", p]);
        assert!(!o.status.success(), "price={p}\nstdout={}", so(&o));
        assert_rejected(&o);
    }
}

#[test]
fn test_qv_bands_when_lowest_rung_below_fifty_cents_should_reject_consistently() {
    // Tier C: lowest rung = base * 0.65 * 0.80 = base * 0.52; floor is $0.50 => base >= 0.9615...
    let mut wrong = Vec::new();
    for b in ["0.70", "0.705", "0.71", "0.735", "0.74", "0.75", "0.96"] {
        let o = run(None, b, b, b, &[]);
        if o.status.success() || !so(&o).trim().is_empty() || se(&o).trim().is_empty() {
            wrong.push(format!("{b}: expected rejection, status={:?}", o.status));
        }
    }
    for b in ["0.97", "1.00", "5.00"] {
        let o = run(None, b, b, b, &[]);
        let ok =
            o.status.success() && serde_json::from_str::<serde_json::Value>(so(&o).trim()).is_ok();
        if !ok {
            wrong.push(format!("{b}: expected JSON success, stderr={}", se(&o)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

// ------------------------------------------------------------ 4. -c directory

#[test]
fn test_qv_bands_when_config_path_is_directory_should_fail() {
    let dir = TempDir::new().unwrap();
    let o = run(Some(dir.path().to_str().unwrap()), "214", "262", "301", &[]);
    assert_rejected(&o);
}

#[test]
fn test_qv_bands_when_config_path_missing_should_still_use_defaults() {
    let dir = TempDir::new().unwrap();
    let missing = dir.path().join("nope.toml");
    let o = run(Some(missing.to_str().unwrap()), "214", "262", "301", &[]);
    assert!(o.status.success(), "stderr={}", se(&o));
    let v: serde_json::Value = serde_json::from_str(so(&o).trim()).unwrap();
    let bb = v["buy_below"].as_f64().unwrap();
    assert!((bb - 170.30).abs() < 1e-9, "{v}");
}

// ------------------------------------------------------------ 5. unknown keys

#[test]
fn test_config_deserialize_when_unknown_key_should_error() {
    let r: Result<QualityValueConfig, _> = toml::from_str("mos_teir_b = 0.5\n");
    assert!(r.is_err());
}

#[test]
fn test_qv_bands_when_config_has_unknown_key_should_fail() {
    let dir = TempDir::new().unwrap();
    let cfg = write(&dir, "typo.toml", "[quality_value]\nmos_teir_b = 0.5\n");
    let o = run(Some(&cfg), "214", "262", "301", &[]);
    assert_rejected(&o);
}

// ------------------------------------------------------------ 6. table margin precision

#[test]
fn test_qv_bands_table_when_margin_has_fraction_should_print_one_decimal() {
    let dir = TempDir::new().unwrap();
    let cfg = write(&dir, "m.toml", "[quality_value]\nmos_tier_a = 0.125\n");
    let o = ghost()
        .args([
            "-c",
            &cfg,
            "qv",
            "bands",
            "--iv-bear",
            "214",
            "--iv-base",
            "262",
        ])
        .args(["--iv-bull", "301", "--tier", "A"])
        .output()
        .unwrap();
    assert!(o.status.success(), "stderr={}", se(&o));
    assert!(so(&o).contains("12.5%"), "{}", so(&o));
}
