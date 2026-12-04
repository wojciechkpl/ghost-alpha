//! Q1 contract: sleeve skeleton (`ghost_alpha::strategy`) and `QualityValueConfig`.
//!
//! Assumed public API (see the quality-value plan, sections 1 and 4.2):
//!   strategy::{SleeveId, Sleeve, SleeveRegistry, StrategyError}
//!   strategy::quality_value::{QualityValueConfig, QualityValueStrategy}
//!   QualityValueConfig has pub fields named exactly as the TOML keys; `ladder` is a
//!   Vec of structs with pub `multiple: f64` and `fraction: f64`. The config derives
//!   Debug, Clone, PartialEq, Deserialize, Default.
//!   AppConfig gains `pub quality_value: QualityValueConfig`.

use ghost_alpha::config::AppConfig;
use ghost_alpha::strategy::quality_value::{QualityValueConfig, QualityValueStrategy};
use ghost_alpha::strategy::{Sleeve, SleeveId, SleeveRegistry, StrategyError};
use std::str::FromStr;

// ---------------------------------------------------------------- SleeveId

#[test]
fn test_sleeve_id_as_str_when_each_variant_should_use_snake_case() {
    assert_eq!(SleeveId::Momentum.as_str(), "momentum");
    assert_eq!(SleeveId::QualityValue.as_str(), "quality_value");
}

#[test]
fn test_sleeve_id_display_when_formatted_should_match_as_str() {
    assert_eq!(SleeveId::Momentum.to_string(), "momentum");
    assert_eq!(SleeveId::QualityValue.to_string(), "quality_value");
}

#[test]
fn test_sleeve_id_from_str_when_round_tripped_should_return_same_variant() {
    for id in [SleeveId::Momentum, SleeveId::QualityValue] {
        assert_eq!(SleeveId::from_str(id.as_str()).unwrap(), id);
        assert_eq!(id.to_string().parse::<SleeveId>().unwrap(), id);
    }
}

#[test]
fn test_sleeve_id_from_str_when_unknown_should_error() {
    for bad in [
        "",
        "value",
        "QualityValue",
        "quality-value",
        " momentum",
        "x",
    ] {
        assert!(SleeveId::from_str(bad).is_err(), "should reject {bad:?}");
    }
}

// ---------------------------------------------------------------- registry

#[test]
fn test_registry_default_when_queried_should_contain_quality_value() {
    let reg = SleeveRegistry::default();
    let s = reg
        .get(SleeveId::QualityValue)
        .expect("QV sleeve registered");
    assert_eq!(s.id(), SleeveId::QualityValue);
    assert!(!s.description().is_empty());
}

#[test]
fn test_quality_value_strategy_when_benchmarks_requested_should_be_exact_list() {
    let reg = SleeveRegistry::default();
    let s = reg.get(SleeveId::QualityValue).unwrap();
    assert_eq!(s.benchmarks(), &["SPY", "RSP", "QUAL", "MOAT", "BRK-B"]);
}

#[test]
fn test_quality_value_strategy_when_used_as_trait_object_should_be_send_sync() {
    fn assert_send_sync<T: Send + Sync + ?Sized>() {}
    assert_send_sync::<dyn Sleeve>();
    assert_send_sync::<QualityValueStrategy>();
}

// ---------------------------------------------------------------- defaults

#[test]
fn test_config_default_when_constructed_should_match_plan_values() {
    let c = QualityValueConfig::default();
    assert!(c.enabled);
    assert_eq!(c.universe, "sp500-pit");
    assert_eq!(c.lookback_years, 5);
    assert_eq!(c.lookback_mode, "fixed");
    assert_eq!(c.min_years_history, 5);
    assert_eq!(c.roe_min, 0.15);
    assert_eq!(c.roic_min, 0.12);
    assert_eq!(c.gross_margin_min, 0.40);
    assert!(c.sector_relative);
    assert_eq!(c.gm_stdev_max, 0.03);
    assert_eq!(c.debt_to_fcf_max, 4.0);
    assert_eq!(c.owner_earnings_to_ni_min, 0.8);
    assert_eq!(c.share_count_cagr_max, 0.0);
    assert_eq!(c.sbc_to_revenue_max, 0.05);
    let sectors: Vec<&str> = c.exclude_sectors.iter().map(|s| s.as_str()).collect();
    assert_eq!(sectors, vec!["Financials", "Real Estate"]);
    assert_eq!(c.max_names, 20);
    assert_eq!(c.max_weight, 0.10);
    assert_eq!(c.discount_rate_floor, 0.09);
    assert_eq!(c.equity_premium_over_10y, 0.04);
    assert_eq!(c.mos_tier_a, 0.15);
    assert_eq!(c.mos_tier_b, 0.25);
    assert_eq!(c.mos_tier_c, 0.35);
    assert_eq!(c.trim_above_mult, 1.25);
    assert_eq!(c.sell_above_mult, 1.10);
    let ladder: Vec<(f64, f64)> = c.ladder.iter().map(|l| (l.multiple, l.fraction)).collect();
    assert_eq!(ladder, vec![(1.0, 0.40), (0.90, 0.30), (0.80, 0.30)]);
}

#[test]
fn test_config_default_when_validated_should_be_ok() {
    assert!(QualityValueConfig::default().validate().is_ok());
}

#[test]
fn test_config_deserialize_when_empty_toml_should_equal_default() {
    let c: QualityValueConfig = toml::from_str("").unwrap();
    assert_eq!(c, QualityValueConfig::default());
}

#[test]
fn test_config_deserialize_when_partial_should_override_only_given_keys() {
    let c: QualityValueConfig = toml::from_str("mos_tier_a = 0.2\nmax_names = 12\n").unwrap();
    let expected = QualityValueConfig {
        mos_tier_a: 0.2,
        max_names: 12,
        ..Default::default()
    };
    assert_eq!(c, expected);
}

#[test]
fn test_config_deserialize_when_progressive_mode_should_validate_ok() {
    let c: QualityValueConfig = toml::from_str("lookback_mode = \"progressive\"").unwrap();
    assert_eq!(c.lookback_mode, "progressive");
    assert!(c.validate().is_ok());
}

// ---------------------------------------------------------------- AppConfig

#[test]
fn test_app_config_when_section_absent_should_default_quality_value() {
    let app: AppConfig = toml::from_str("").unwrap();
    assert_eq!(app.quality_value, QualityValueConfig::default());
}

#[test]
fn test_app_config_when_partial_section_should_override_only_given_keys() {
    let app: AppConfig = toml::from_str("[quality_value]\nmos_tier_b = 0.30\n").unwrap();
    let expected = QualityValueConfig {
        mos_tier_b: 0.30,
        ..Default::default()
    };
    assert_eq!(app.quality_value, expected);
}

#[test]
fn test_config_example_toml_when_parsed_should_have_quality_value_equal_defaults() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("config.example.toml");
    let text = std::fs::read_to_string(path).unwrap();
    assert!(
        text.contains("[quality_value]"),
        "config.example.toml must document a [quality_value] section"
    );
    let app: AppConfig = toml::from_str(&text).expect("config.example.toml parses");
    assert_eq!(app.quality_value, QualityValueConfig::default());
    assert!(app.quality_value.validate().is_ok());
}

// ---------------------------------------------------------------- validate

fn rejects(mutate: impl FnOnce(&mut QualityValueConfig)) {
    let mut c = QualityValueConfig::default();
    mutate(&mut c);
    let r: Result<(), StrategyError> = c.validate();
    assert!(r.is_err(), "expected validation error for {c:?}");
}

#[test]
fn test_validate_when_mos_outside_open_unit_interval_should_error() {
    for bad in [0.0, 1.0, -0.1, 1.5, f64::NAN] {
        rejects(|c| c.mos_tier_a = bad);
        rejects(|c| c.mos_tier_b = bad);
        rejects(|c| c.mos_tier_c = bad);
    }
}

#[test]
fn test_validate_when_trim_or_sell_mult_not_above_one_should_error() {
    for bad in [1.0, 0.9, 0.0, -1.0] {
        rejects(|c| c.trim_above_mult = bad);
        rejects(|c| c.sell_above_mult = bad);
    }
}

#[test]
fn test_validate_when_ladder_fractions_do_not_sum_to_one_should_error() {
    rejects(|c| c.ladder[2].fraction = 0.25);
    rejects(|c| c.ladder[0].fraction = 0.50);
}

#[test]
fn test_validate_when_ladder_fractions_sum_within_tolerance_should_be_ok() {
    let mut c = QualityValueConfig::default();
    c.ladder[0].fraction = 0.40 + 1e-12;
    assert!(c.validate().is_ok());
}

#[test]
fn test_validate_when_ladder_multiples_not_strictly_descending_should_error() {
    rejects(|c| c.ladder[1].multiple = 1.0); // equal to first
    rejects(|c| c.ladder[2].multiple = 0.95); // ascending after 0.90
    rejects(|c| c.ladder[1].multiple = 0.70); // 0.70 then 0.80
}

#[test]
fn test_validate_when_first_ladder_multiple_not_one_should_error() {
    rejects(|c| c.ladder[0].multiple = 0.95);
    rejects(|c| c.ladder[0].multiple = 1.05);
}

#[test]
fn test_validate_when_max_weight_outside_zero_one_should_error() {
    for bad in [0.0, -0.1, 1.01, f64::NAN] {
        rejects(|c| c.max_weight = bad);
    }
}

#[test]
fn test_validate_when_max_weight_is_exactly_one_should_be_ok() {
    let c = QualityValueConfig {
        max_weight: 1.0,
        ..Default::default()
    };
    assert!(c.validate().is_ok());
}

#[test]
fn test_validate_when_lookback_years_below_min_history_should_error() {
    rejects(|c| {
        c.lookback_years = 4;
        c.min_years_history = 5;
    });
}

#[test]
fn test_validate_when_lookback_years_equals_min_history_should_be_ok() {
    let c = QualityValueConfig {
        lookback_years: 7,
        min_years_history: 7,
        ..Default::default()
    };
    assert!(c.validate().is_ok());
}

#[test]
fn test_validate_when_lookback_mode_unknown_should_error() {
    for bad in ["rolling", "", "Fixed"] {
        rejects(|c| c.lookback_mode = bad.to_string());
    }
}
