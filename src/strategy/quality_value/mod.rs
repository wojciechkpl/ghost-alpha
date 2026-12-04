//! Quality-value sleeve: config, intrinsic-value price bands and zones.

pub mod bands;
pub mod config;

pub use bands::{
    classify, price_bands, BandZone, IntrinsicValue, LadderStep, PriceBands, QualityTier,
};
pub use config::{LadderRung, QualityValueConfig};

use super::{Sleeve, SleeveId};

const BENCHMARKS: [&str; 5] = ["SPY", "RSP", "QUAL", "MOAT", "BRK-B"];

/// The quality-value sleeve.
#[derive(Debug, Clone, Default)]
pub struct QualityValueStrategy {
    pub config: QualityValueConfig,
}

impl QualityValueStrategy {
    pub fn new(config: QualityValueConfig) -> Self {
        Self { config }
    }
}

impl Sleeve for QualityValueStrategy {
    fn id(&self) -> SleeveId {
        SleeveId::QualityValue
    }

    fn description(&self) -> &str {
        "Quality-value: durable high-return businesses bought below intrinsic value"
    }

    fn benchmarks(&self) -> &[&'static str] {
        &BENCHMARKS
    }
}
