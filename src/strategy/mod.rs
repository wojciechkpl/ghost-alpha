//! Sleeves that are not candle screeners (e.g. quality-value).
//!
//! A sleeve is scored, sized and benchmarked on its own; it is never blended
//! into the momentum composite score.

pub mod quality_value;

use std::fmt;
use std::str::FromStr;

use quality_value::QualityValueStrategy;

/// Errors raised by sleeve configuration and valuation inputs.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum StrategyError {
    #[error("{0}")]
    InvalidConfig(String),
    #[error("invalid intrinsic value: {0}")]
    InvalidIntrinsicValue(String),
    #[error("unknown sleeve id: {0:?}")]
    UnknownSleeve(String),
    #[error("unknown quality tier: {0:?} (expected A, B or C)")]
    UnknownTier(String),
}

/// Identifier of a strategy sleeve.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SleeveId {
    Momentum,
    QualityValue,
}

impl SleeveId {
    pub fn as_str(self) -> &'static str {
        match self {
            SleeveId::Momentum => "momentum",
            SleeveId::QualityValue => "quality_value",
        }
    }
}

impl fmt::Display for SleeveId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for SleeveId {
    type Err = StrategyError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s {
            "momentum" => Ok(SleeveId::Momentum),
            "quality_value" => Ok(SleeveId::QualityValue),
            other => Err(StrategyError::UnknownSleeve(other.to_string())),
        }
    }
}

/// A strategy sleeve with its own scoring, sizing and benchmarks.
pub trait Sleeve: Send + Sync {
    fn id(&self) -> SleeveId;
    fn description(&self) -> &str;
    fn benchmarks(&self) -> &[&'static str];
}

/// Registry of the available sleeves.
pub struct SleeveRegistry {
    sleeves: Vec<Box<dyn Sleeve>>,
}

impl SleeveRegistry {
    pub fn get(&self, id: SleeveId) -> Option<&dyn Sleeve> {
        self.sleeves
            .iter()
            .find(|s| s.id() == id)
            .map(|s| s.as_ref())
    }

    pub fn iter(&self) -> impl Iterator<Item = &dyn Sleeve> {
        self.sleeves.iter().map(|s| s.as_ref())
    }
}

impl Default for SleeveRegistry {
    fn default() -> Self {
        Self {
            sleeves: vec![Box::new(QualityValueStrategy::default())],
        }
    }
}
