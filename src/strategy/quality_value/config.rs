//! `[quality_value]` configuration.

use serde::Deserialize;

use crate::strategy::StrategyError;

/// One rung of the buy ladder: price = base IV x (1 - MoS) x `multiple`, rounded once to
/// cents (not the rounded buy-below times `multiple`; the two can differ by a cent), sized `fraction`.
#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LadderRung {
    pub multiple: f64,
    pub fraction: f64,
}

#[derive(Debug, Clone, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct QualityValueConfig {
    pub enabled: bool,
    pub universe: String,
    pub lookback_years: u32,
    pub lookback_mode: String,
    pub min_years_history: u32,
    pub roe_min: f64,
    pub roic_min: f64,
    pub gross_margin_min: f64,
    pub sector_relative: bool,
    pub gm_stdev_max: f64,
    pub debt_to_fcf_max: f64,
    pub owner_earnings_to_ni_min: f64,
    pub share_count_cagr_max: f64,
    pub sbc_to_revenue_max: f64,
    pub exclude_sectors: Vec<String>,
    pub max_names: u32,
    pub max_weight: f64,
    pub discount_rate_floor: f64,
    pub equity_premium_over_10y: f64,
    pub mos_tier_a: f64,
    pub mos_tier_b: f64,
    pub mos_tier_c: f64,
    pub trim_above_mult: f64,
    pub sell_above_mult: f64,
    pub ladder: Vec<LadderRung>,
}

impl Default for QualityValueConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            universe: "sp500-pit".to_string(),
            lookback_years: 5,
            lookback_mode: "fixed".to_string(),
            min_years_history: 5,
            roe_min: 0.15,
            roic_min: 0.12,
            gross_margin_min: 0.40,
            sector_relative: true,
            gm_stdev_max: 0.03,
            debt_to_fcf_max: 4.0,
            owner_earnings_to_ni_min: 0.8,
            share_count_cagr_max: 0.0,
            sbc_to_revenue_max: 0.05,
            exclude_sectors: vec!["Financials".to_string(), "Real Estate".to_string()],
            max_names: 20,
            max_weight: 0.10,
            discount_rate_floor: 0.09,
            equity_premium_over_10y: 0.04,
            mos_tier_a: 0.15,
            mos_tier_b: 0.25,
            mos_tier_c: 0.35,
            trim_above_mult: 1.25,
            sell_above_mult: 1.10,
            ladder: vec![
                LadderRung {
                    multiple: 1.0,
                    fraction: 0.40,
                },
                LadderRung {
                    multiple: 0.90,
                    fraction: 0.30,
                },
                LadderRung {
                    multiple: 0.80,
                    fraction: 0.30,
                },
            ],
        }
    }
}

const FRACTION_TOLERANCE: f64 = 1e-9;

fn invalid(msg: String) -> StrategyError {
    StrategyError::InvalidConfig(msg)
}

fn check_open_unit(name: &str, v: f64) -> Result<(), StrategyError> {
    if v > 0.0 && v < 1.0 {
        Ok(())
    } else {
        Err(invalid(format!("{name} must be in (0, 1), got {v}")))
    }
}

fn check_above_one(name: &str, v: f64) -> Result<(), StrategyError> {
    if v > 1.0 && v.is_finite() {
        Ok(())
    } else {
        Err(invalid(format!("{name} must be greater than 1, got {v}")))
    }
}

fn is_positive(v: f64) -> bool {
    v > 0.0
}

fn check_ladder(ladder: &[LadderRung]) -> Result<(), StrategyError> {
    let first = ladder
        .first()
        .ok_or_else(|| invalid("ladder must not be empty".to_string()))?;
    if (first.multiple - 1.0).abs() > FRACTION_TOLERANCE {
        return Err(invalid(format!(
            "first ladder multiple must be 1.0, got {}",
            first.multiple
        )));
    }
    if !ladder.windows(2).all(|w| w[1].multiple < w[0].multiple) {
        return Err(invalid(
            "ladder multiples must be strictly descending".to_string(),
        ));
    }
    if ladder
        .iter()
        .any(|r| !is_positive(r.multiple) || !is_positive(r.fraction))
    {
        return Err(invalid(
            "ladder multiples and fractions must be positive".to_string(),
        ));
    }
    let sum: f64 = ladder.iter().map(|r| r.fraction).sum();
    if (sum - 1.0).abs() > FRACTION_TOLERANCE {
        return Err(invalid(format!(
            "ladder fractions must sum to 1, got {sum}"
        )));
    }
    Ok(())
}

impl QualityValueConfig {
    /// Check cross-field invariants. Does not touch the network or disk.
    pub fn validate(&self) -> Result<(), StrategyError> {
        check_open_unit("mos_tier_a", self.mos_tier_a)?;
        check_open_unit("mos_tier_b", self.mos_tier_b)?;
        check_open_unit("mos_tier_c", self.mos_tier_c)?;
        check_above_one("trim_above_mult", self.trim_above_mult)?;
        check_above_one("sell_above_mult", self.sell_above_mult)?;
        check_ladder(&self.ladder)?;
        if !(self.max_weight > 0.0 && self.max_weight <= 1.0) {
            return Err(invalid(format!(
                "max_weight must be in (0, 1], got {}",
                self.max_weight
            )));
        }
        if self.lookback_years < self.min_years_history {
            return Err(invalid(format!(
                "lookback_years ({}) must be >= min_years_history ({})",
                self.lookback_years, self.min_years_history
            )));
        }
        if !matches!(self.lookback_mode.as_str(), "fixed" | "progressive") {
            return Err(invalid(format!(
                "lookback_mode must be \"fixed\" or \"progressive\", got {:?}",
                self.lookback_mode
            )));
        }
        Ok(())
    }
}
