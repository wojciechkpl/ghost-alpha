//! Shared helpers for the T1 market tests (`market_adjust`, `market_store`, `market_sql`).
//!
//! Included with `#[path = "market_support/mod.rs"] mod support;` (not `tests/common`, which every web test
//! crate compiles). The pure helpers need no feature; the store helpers are gated on `terminal`.
#![allow(dead_code)]

use chrono::{Days, NaiveDate};
use ghost_alpha::market::{ActionKind, AdjustedBar, CorporateAction, RawBar};

pub fn d(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

pub fn plus_days(date: NaiveDate, n: u64) -> NaiveDate {
    date.checked_add_days(Days::new(n)).unwrap()
}

/// A flat bar: open = high = low = close.
pub fn bar(date: &str, close: f64, volume: u64) -> RawBar {
    ohlc(date, close, close, close, close, volume)
}

pub fn ohlc(date: &str, open: f64, high: f64, low: f64, close: f64, volume: u64) -> RawBar {
    RawBar {
        date: d(date),
        open,
        high,
        low,
        close,
        volume,
    }
}

pub fn split(date: &str, ratio: f64) -> CorporateAction {
    CorporateAction {
        ex_date: d(date),
        kind: ActionKind::Split { ratio },
    }
}

pub fn dividend(date: &str, amount: f64) -> CorporateAction {
    CorporateAction {
        ex_date: d(date),
        kind: ActionKind::Dividend { amount },
    }
}

/// Relative closeness (1e-9) with a tiny absolute floor, for values hand-computed in comments.
pub fn near(a: f64, b: f64) -> bool {
    near_tol(a, b, 1e-9)
}

pub fn near_tol(a: f64, b: f64, rel: f64) -> bool {
    (a - b).abs() <= rel * a.abs().max(b.abs()) + 1e-12
}

#[track_caller]
pub fn assert_adj(
    got: &AdjustedBar,
    date: &str,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
) {
    assert_eq!(got.date, d(date), "date mismatch in {got:?}");
    for (name, g, w) in [
        ("open", got.open, open),
        ("high", got.high, high),
        ("low", got.low, low),
        ("close", got.close, close),
        ("volume", got.volume, volume),
    ] {
        assert!(near(g, w), "{date} {name}: got {g}, want {w} ({got:?})");
    }
}

/// Assert only the close (flat bars).
#[track_caller]
pub fn assert_close(got: &AdjustedBar, date: &str, close: f64) {
    assert_eq!(got.date, d(date), "date mismatch in {got:?}");
    assert!(
        near(got.close, close),
        "{date} close: got {}, want {close} ({got:?})",
        got.close
    );
}

pub fn finite(b: &AdjustedBar) -> bool {
    [b.open, b.high, b.low, b.close, b.volume]
        .iter()
        .all(|x| x.is_finite())
}

/// Deterministic splitmix64 generator for the hand-rolled property tests (no extra crates).
pub struct Rng(pub u64);

impl Rng {
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in [0, 1).
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    pub fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
    /// Uniform integer in [0, n).
    pub fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
    pub fn chance(&mut self, p: f64) -> bool {
        self.unit() < p
    }
    pub fn pick<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }
}

#[cfg(feature = "terminal")]
#[allow(unused_imports)]
pub use store_helpers::*;

#[cfg(feature = "terminal")]
mod store_helpers {
    use ghost_alpha::market::{
        CorporateAction, IngestStats, MarketStore, RawBar, Security, SecurityKind,
    };
    use tempfile::TempDir;

    pub fn stock(id: &str) -> Security {
        Security {
            security_id: id.to_string(),
            name: format!("{id} Corp"),
            kind: SecurityKind::Stock,
            exchange: Some("NASDAQ".to_string()),
            currency: "USD".to_string(),
            delisted: false,
            source: "test".to_string(),
        }
    }

    /// A fresh store in its own temp dir, with the given securities already upserted.
    pub fn store_with(ids: &[&str]) -> (TempDir, MarketStore) {
        let dir = TempDir::new().unwrap();
        let store = MarketStore::open(&dir.path().join("market.duckdb")).unwrap();
        for id in ids {
            store.upsert_security(&stock(id)).unwrap();
        }
        (dir, store)
    }

    #[track_caller]
    pub fn ingest(store: &MarketStore, id: &str, bars: &[RawBar], on: &str) -> IngestStats {
        store
            .ingest_bars(id, bars, "test", super::d(on))
            .expect("ingest_bars should succeed")
    }

    #[track_caller]
    pub fn ingest_act(
        store: &MarketStore,
        id: &str,
        actions: &[CorporateAction],
        on: &str,
    ) -> IngestStats {
        store
            .ingest_actions(id, actions, "test", super::d(on))
            .expect("ingest_actions should succeed")
    }
}
