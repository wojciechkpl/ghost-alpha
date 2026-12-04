//! `ghost-alpha qv ...`: quality-value sleeve commands (offline, no API keys).

use std::path::Path;

use anyhow::{bail, Context, Result};
use clap::{Subcommand, ValueEnum};
use serde::Deserialize;
use serde_json::json;

use crate::strategy::quality_value::{
    classify, price_bands, BandZone, IntrinsicValue, PriceBands, QualityTier, QualityValueConfig,
};

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum QvFormat {
    Table,
    Json,
}

#[derive(Subcommand, Debug)]
pub enum QvCommand {
    /// Price bands (buy-below, ladder, trim-above, sell-above) from intrinsic values
    Bands {
        /// Bear-case intrinsic value per share
        #[arg(long, allow_negative_numbers = true)]
        iv_bear: f64,
        /// Base-case intrinsic value per share
        #[arg(long, allow_negative_numbers = true)]
        iv_base: f64,
        /// Bull-case intrinsic value per share
        #[arg(long, allow_negative_numbers = true)]
        iv_bull: f64,
        /// Quality tier: A, B or C (sets the margin of safety)
        #[arg(long)]
        tier: QualityTier,
        /// Optional current price to classify into a zone
        #[arg(long, allow_negative_numbers = true)]
        price: Option<f64>,
        /// Output format
        #[arg(long, value_enum, default_value = "table")]
        format: QvFormat,
    },
}

#[derive(Deserialize)]
struct QvOnly {
    #[serde(default)]
    quality_value: QualityValueConfig,
}

/// Read `[quality_value]` from `path` if the file exists; otherwise defaults.
pub fn load_config(path: &str) -> Result<QualityValueConfig> {
    let text = match std::fs::read_to_string(Path::new(path)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(QualityValueConfig::default());
        }
        Err(e) => return Err(e).with_context(|| format!("cannot read config {path}")),
    };
    let parsed: QvOnly =
        toml::from_str(&text).with_context(|| format!("cannot parse config {path}"))?;
    Ok(parsed.quality_value)
}

fn zone_name(z: BandZone) -> String {
    match z {
        BandZone::Buy { tranches } => format!("buy_{tranches}"),
        BandZone::Hold => "hold".to_string(),
        BandZone::Trim => "trim".to_string(),
        BandZone::SellAbove => "sell_above".to_string(),
    }
}

fn render_json(
    iv: &IntrinsicValue,
    tier: QualityTier,
    b: &PriceBands,
    price: Option<f64>,
) -> serde_json::Value {
    json!({
        "tier": tier.as_str(),
        "margin_of_safety": b.margin_of_safety,
        "iv": { "bear": iv.bear(), "base": iv.base(), "bull": iv.bull() },
        "buy_below": b.buy_below,
        "ladder": b.ladder.iter()
            .map(|s| json!({ "price": s.price, "fraction": s.fraction }))
            .collect::<Vec<_>>(),
        "trim_above": b.trim_above,
        "sell_above": b.sell_above,
        "price": price,
        "zone": price.map(|p| zone_name(classify(p, b))),
    })
}

fn render_table(
    iv: &IntrinsicValue,
    tier: QualityTier,
    b: &PriceBands,
    price: Option<f64>,
) -> String {
    let mut out = format!(
        "Tier {tier}  margin of safety {:.1}%\nIntrinsic value: bear {:.2}  base {:.2}  bull {:.2}\n\n",
        b.margin_of_safety * 100.0,
        iv.bear(),
        iv.base(),
        iv.bull()
    );
    for (i, s) in b.ladder.iter().enumerate() {
        let label = if i == 0 { "Buy below" } else { "Ladder" };
        out.push_str(&format!(
            "{label} {}: {:>10.2}  ({:.0}% of target)\n",
            i + 1,
            s.price,
            s.fraction * 100.0
        ));
    }
    out.push_str(&format!("Trim above:   {:>10.2}\n", b.trim_above));
    out.push_str(&format!("Sell above:   {:>10.2}\n", b.sell_above));
    if let Some(p) = price {
        out.push_str(&format!(
            "\nPrice {p:.2} -> {}\n",
            zone_name(classify(p, b))
        ));
    }
    out
}

/// Minimum unrounded price of the lowest ladder rung, in dollars.
const MIN_LADDER_PRICE: f64 = 0.50;

/// Reject bands that are not usable prices (tiny or huge intrinsic values).
fn check_bands(b: &PriceBands, iv: &IntrinsicValue, cfg: &QualityValueConfig) -> Result<()> {
    let finite = [b.buy_below, b.trim_above, b.sell_above]
        .iter()
        .copied()
        .chain(b.ladder.iter().map(|s| s.price))
        .all(f64::is_finite);
    if !finite {
        bail!("intrinsic values produce non-finite bands");
    }
    if b.ladder.last().is_none_or(|s| s.price <= 0.0) {
        bail!("intrinsic values are too small: the lowest ladder price rounds to zero");
    }
    if !b.ladder.windows(2).all(|w| w[0].price > w[1].price) {
        bail!("intrinsic values are too small: ladder prices collapse after rounding");
    }
    let last_multiple = cfg.ladder.last().map_or(1.0, |r| r.multiple);
    let lowest_rung = iv.base() * (1.0 - b.margin_of_safety) * last_multiple;
    if lowest_rung < MIN_LADDER_PRICE {
        bail!(
            "lowest ladder price {lowest_rung:.4} is below the ${MIN_LADDER_PRICE:.2} floor: \
             cent rounding makes the bands unreliable"
        );
    }
    if b.buy_below >= b.trim_above {
        bail!("buy-below is not under trim-above for these inputs");
    }
    Ok(())
}

/// Run a `qv` subcommand; `config_path` is the global `-c` file (optional on disk).
pub fn run(cmd: QvCommand, config_path: &str) -> Result<()> {
    let QvCommand::Bands {
        iv_bear,
        iv_base,
        iv_bull,
        tier,
        price,
        format,
    } = cmd;
    let cfg = load_config(config_path)?;
    cfg.validate().context("invalid [quality_value] config")?;
    let iv = IntrinsicValue::new(iv_bear, iv_base, iv_bull)?;
    if let Some(p) = price {
        if !p.is_finite() || p <= 0.0 {
            bail!("--price must be a positive number, got {p}");
        }
    }
    let bands = price_bands(&iv, tier, &cfg);
    check_bands(&bands, &iv, &cfg)?;
    match format {
        QvFormat::Json => println!("{}", render_json(&iv, tier, &bands, price)),
        QvFormat::Table => print!("{}", render_table(&iv, tier, &bands, price)),
    }
    Ok(())
}
