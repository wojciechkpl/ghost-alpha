//! Price bands from intrinsic value (plan section 4.2) and zone classification.

use std::fmt;
use std::str::FromStr;

use super::config::QualityValueConfig;
use crate::strategy::StrategyError;

/// Quality tier; a higher tier needs a smaller margin of safety.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QualityTier {
    A,
    B,
    C,
}

impl QualityTier {
    pub fn as_str(self) -> &'static str {
        match self {
            QualityTier::A => "A",
            QualityTier::B => "B",
            QualityTier::C => "C",
        }
    }
}

impl fmt::Display for QualityTier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for QualityTier {
    type Err = StrategyError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "A" | "a" => Ok(QualityTier::A),
            "B" | "b" => Ok(QualityTier::B),
            "C" | "c" => Ok(QualityTier::C),
            other => Err(StrategyError::UnknownTier(other.to_string())),
        }
    }
}

/// Per-share intrinsic value scenarios with `bear <= base <= bull`, all finite and positive.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct IntrinsicValue {
    bear: f64,
    base: f64,
    bull: f64,
}

impl IntrinsicValue {
    pub fn new(bear: f64, base: f64, bull: f64) -> Result<Self, StrategyError> {
        let err = |m: &str| Err(StrategyError::InvalidIntrinsicValue(m.to_string()));
        if ![bear, base, bull].iter().all(|v| v.is_finite() && *v > 0.0) {
            return err("values must be finite and positive");
        }
        if !(bear <= base && base <= bull) {
            return err("values must satisfy bear <= base <= bull");
        }
        Ok(Self { bear, base, bull })
    }

    pub fn bear(&self) -> f64 {
        self.bear
    }
    pub fn base(&self) -> f64 {
        self.base
    }
    pub fn bull(&self) -> f64 {
        self.bull
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LadderStep {
    pub price: f64,
    pub fraction: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PriceBands {
    pub margin_of_safety: f64,
    pub buy_below: f64,
    pub ladder: Vec<LadderStep>,
    pub trim_above: f64,
    pub sell_above: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BandZone {
    /// Price is at or below `tranches` ladder steps (1 = first tranche only).
    Buy {
        tranches: usize,
    },
    Hold,
    Trim,
    SellAbove,
}

/// Round half away from zero to whole cents, on the exact decimal value.
///
/// The product `x * 100` can land a few ulps off a true half-cent (e.g. 7522.499999...),
/// so it is snapped to 6 decimals before the final rounding.
fn round_cents(x: f64) -> f64 {
    let snapped = (x * 100.0 * 1e6).round() / 1e6;
    snapped.round() / 100.0
}

fn margin_of_safety(tier: QualityTier, cfg: &QualityValueConfig) -> f64 {
    match tier {
        QualityTier::A => cfg.mos_tier_a,
        QualityTier::B => cfg.mos_tier_b,
        QualityTier::C => cfg.mos_tier_c,
    }
}

/// Compute buy/ladder/trim/sell prices. Each ladder price is the unrounded
/// `base x (1 - mos) x multiple`, rounded once to cents.
///
/// Precondition: `cfg.validate()` is Ok (checked with `debug_assert!`).
pub fn price_bands(iv: &IntrinsicValue, tier: QualityTier, cfg: &QualityValueConfig) -> PriceBands {
    debug_assert!(
        cfg.validate().is_ok(),
        "price_bands needs a validated config"
    );
    let mos = margin_of_safety(tier, cfg);
    let raw_buy = iv.base() * (1.0 - mos);
    let buy_below = round_cents(raw_buy);
    let ladder = cfg
        .ladder
        .iter()
        .map(|r| LadderStep {
            price: round_cents(raw_buy * r.multiple),
            fraction: r.fraction,
        })
        .collect();
    let trim_above = round_cents(iv.base() * cfg.trim_above_mult);
    // Sell never sits below trim: a thin bull case collapses the trim zone instead.
    let sell_above = round_cents(iv.bull() * cfg.sell_above_mult).max(trim_above);
    PriceBands {
        margin_of_safety: mos,
        buy_below,
        ladder,
        trim_above,
        sell_above,
    }
}

/// Place `price` in a zone. Boundaries are inclusive for buy, trim and sell.
///
/// `price` must be positive and finite (the CLI validates this).
pub fn classify(price: f64, bands: &PriceBands) -> BandZone {
    if price >= bands.sell_above {
        return BandZone::SellAbove;
    }
    if price >= bands.trim_above {
        return BandZone::Trim;
    }
    let tranches = bands.ladder.iter().filter(|s| price <= s.price).count();
    if tranches > 0 {
        BandZone::Buy { tranches }
    } else {
        BandZone::Hold
    }
}
