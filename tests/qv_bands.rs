//! Q1 contract: intrinsic-value price bands and zone classification.
//!
//! Assumed public API in `ghost_alpha::strategy::quality_value`:
//!   QualityTier::{A,B,C}; IntrinsicValue::new(bear, base, bull) -> Result<_, _>;
//!   price_bands(&IntrinsicValue, QualityTier, &QualityValueConfig) -> PriceBands
//!   PriceBands { margin_of_safety, buy_below, ladder: Vec<LadderStep>, trim_above, sell_above } (pub f64 fields)
//!   LadderStep { price, fraction }; classify(price: f64, &PriceBands) -> BandZone
//!   BandZone::{Buy{tranches}, Hold, Trim, SellAbove} (Debug, PartialEq).
//! Ambiguity resolved: ladder prices are derived from the (cent-rounded) buy_below
//! and golden inputs are chosen so that rounding order does not matter.

use ghost_alpha::strategy::quality_value::{
    classify, price_bands, BandZone, IntrinsicValue, PriceBands, QualityTier, QualityValueConfig,
};

fn close(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-9
}

fn golden(tier: QualityTier) -> PriceBands {
    let iv = IntrinsicValue::new(214.0, 262.0, 301.0).unwrap();
    price_bands(&iv, tier, &QualityValueConfig::default())
}

// ---------------------------------------------------------------- IntrinsicValue

#[test]
fn test_intrinsic_value_new_when_ordered_should_be_ok() {
    assert!(IntrinsicValue::new(214.0, 262.0, 301.0).is_ok());
    assert!(IntrinsicValue::new(100.0, 100.0, 100.0).is_ok());
    assert!(IntrinsicValue::new(100.0, 100.0, 120.0).is_ok());
    assert!(IntrinsicValue::new(80.0, 100.0, 100.0).is_ok());
}

#[test]
fn test_intrinsic_value_new_when_invalid_should_error() {
    let bad = [
        (262.0, 214.0, 301.0),
        (214.0, 301.0, 262.0),
        (0.0, 100.0, 120.0),
        (-1.0, 100.0, 120.0),
        (f64::NAN, 100.0, 120.0),
        (80.0, f64::NAN, 120.0),
        (80.0, 100.0, f64::NAN),
        (80.0, 100.0, f64::INFINITY),
        (f64::NEG_INFINITY, 100.0, 120.0),
    ];
    for (a, b, c) in bad {
        assert!(IntrinsicValue::new(a, b, c).is_err(), "{a} {b} {c}");
    }
}

// ---------------------------------------------------------------- price_bands golden

#[test]
fn test_price_bands_when_golden_tier_a_should_match_plan_numbers() {
    let b = golden(QualityTier::A);
    assert!(close(b.margin_of_safety, 0.15));
    assert!(close(b.buy_below, 222.70), "{}", b.buy_below);
    assert_eq!(b.ladder.len(), 3);
    let want = [(222.70, 0.40), (200.43, 0.30), (178.16, 0.30)];
    for (step, (p, f)) in b.ladder.iter().zip(want) {
        assert!(close(step.price, p), "price {} != {p}", step.price);
        assert!(close(step.fraction, f), "fraction {} != {f}", step.fraction);
    }
    assert!(close(b.trim_above, 327.50), "{}", b.trim_above);
    assert!(close(b.sell_above, 331.10), "{}", b.sell_above);
}

#[test]
fn test_price_bands_when_tier_b_should_use_tier_b_margin() {
    let b = golden(QualityTier::B);
    assert!(close(b.margin_of_safety, 0.25));
    assert!(close(b.buy_below, 196.50), "{}", b.buy_below);
}

#[test]
fn test_price_bands_when_tier_c_should_use_tier_c_margin() {
    let b = golden(QualityTier::C);
    assert!(close(b.margin_of_safety, 0.35));
    assert!(close(b.buy_below, 170.30), "{}", b.buy_below);
}

#[test]
fn test_price_bands_when_bull_equals_base_should_make_sell_above_equal_trim_above() {
    let iv = IntrinsicValue::new(200.0, 262.0, 262.0).unwrap();
    let b = price_bands(&iv, QualityTier::A, &QualityValueConfig::default());
    assert!(close(b.trim_above, 327.50));
    assert!(close(b.sell_above, b.trim_above), "{}", b.sell_above);
}

#[test]
fn test_price_bands_when_custom_config_should_follow_it() {
    let cfg = QualityValueConfig {
        mos_tier_a: 0.20,
        trim_above_mult: 1.5,
        ..Default::default()
    };
    let iv = IntrinsicValue::new(214.0, 262.0, 301.0).unwrap();
    let b = price_bands(&iv, QualityTier::A, &cfg);
    assert!(close(b.buy_below, 209.60), "{}", b.buy_below);
    assert!(close(b.trim_above, 393.00), "{}", b.trim_above);
}

#[test]
fn test_price_bands_when_values_need_rounding_should_round_half_away_from_zero_to_cents() {
    // base 100.5 * 1.25 = 125.625 exactly in binary -> 125.63 (half away from zero; banker's gives 125.62).
    let iv = IntrinsicValue::new(100.5, 100.5, 100.5).unwrap();
    let b = price_bands(&iv, QualityTier::A, &QualityValueConfig::default());
    for p in [b.buy_below, b.trim_above, b.sell_above]
        .into_iter()
        .chain(b.ladder.iter().map(|l| l.price))
    {
        assert!(
            close((p * 100.0).round(), p * 100.0),
            "{p} is not a whole cent"
        );
    }
    assert!(close(b.trim_above, 125.63), "{}", b.trim_above);
}

// ---------------------------------------------------------------- invariants

#[test]
fn test_price_bands_when_grid_of_inputs_should_hold_ordering_invariants() {
    let cfg = QualityValueConfig::default();
    let bases = [10.0, 25.5, 87.33, 100.0, 262.0, 999.99, 4321.5];
    let bear_f = [0.5, 0.8, 1.0];
    let bull_f = [1.0, 1.1, 1.5, 2.5];
    for base in bases {
        for bf in bear_f {
            for uf in bull_f {
                let iv = IntrinsicValue::new(base * bf, base, base * uf).unwrap();
                for tier in [QualityTier::A, QualityTier::B, QualityTier::C] {
                    let b = price_bands(&iv, tier, &cfg);
                    let ctx = format!("base={base} bf={bf} uf={uf} tier={tier:?} {b:?}");
                    assert_eq!(b.ladder.len(), 3, "{ctx}");
                    for w in b.ladder.windows(2) {
                        assert!(w[0].price > w[1].price, "ladder not descending: {ctx}");
                    }
                    assert!(close(b.ladder[0].price, b.buy_below), "{ctx}");
                    assert!(b.buy_below < b.trim_above, "{ctx}");
                    assert!(b.trim_above <= b.sell_above, "{ctx}");
                    let sum: f64 = b.ladder.iter().map(|l| l.fraction).sum();
                    assert!(close(sum, 1.0), "fractions sum {sum}: {ctx}");
                }
            }
        }
    }
}

// ---------------------------------------------------------------- classify

#[test]
fn test_classify_when_at_ladder_boundaries_should_pick_deepest_tranche_count() {
    let b = golden(QualityTier::A);
    let cases = [
        (100.0, BandZone::Buy { tranches: 3 }),
        (178.16, BandZone::Buy { tranches: 3 }),
        (178.17, BandZone::Buy { tranches: 2 }),
        (200.43, BandZone::Buy { tranches: 2 }),
        (200.44, BandZone::Buy { tranches: 1 }),
        (222.70, BandZone::Buy { tranches: 1 }),
        (222.71, BandZone::Hold),
    ];
    for (p, want) in cases {
        assert_eq!(classify(p, &b), want, "price {p}");
    }
}

#[test]
fn test_classify_when_near_trim_and_sell_should_use_exact_boundaries() {
    let b = golden(QualityTier::A);
    let cases = [
        (300.0, BandZone::Hold),
        (327.49, BandZone::Hold),
        (327.50, BandZone::Trim),
        (331.09, BandZone::Trim),
        (331.10, BandZone::SellAbove),
        (1000.0, BandZone::SellAbove),
    ];
    for (p, want) in cases {
        assert_eq!(classify(p, &b), want, "price {p}");
    }
}

#[test]
fn test_classify_when_trim_equals_sell_should_skip_trim_zone() {
    let iv = IntrinsicValue::new(200.0, 262.0, 262.0).unwrap();
    let b = price_bands(&iv, QualityTier::A, &QualityValueConfig::default());
    assert_eq!(classify(327.49, &b), BandZone::Hold);
    assert_eq!(classify(327.50, &b), BandZone::SellAbove);
}
