//! Local daily market store (Terminal T1).
//!
//! The pure parts (`adjust`, `version`, `paths` and the shared types below) are always compiled and never
//! touch DuckDB, so the default `cargo test` covers the math. The DuckDB-backed [`MarketStore`] lives in
//! `store` and is only built with `--features terminal`.
//!
//! Prices and volumes are stored UNADJUSTED. Splits and dividends are separate rows and adjustment happens
//! on read, so a new split never rewrites history. Every stored bar or action carries a `known_from` date,
//! which makes reads reproducible "as of" any date (point in time).

pub mod adjust;
pub mod paths;
pub mod version;

#[cfg(feature = "terminal")]
mod sqlguard;
#[cfg(feature = "terminal")]
mod store;

pub use adjust::{adjust, unadjust_split_basis, AdjustIssue, AdjustedBar, Adjustment};
#[cfg(feature = "terminal")]
pub use store::{MarketStore, StoreOptions};

use chrono::NaiveDate;

/// One unadjusted daily bar as stored (or as a vendor delivers it).
#[derive(Debug, Clone, PartialEq)]
pub struct RawBar {
    pub date: NaiveDate,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: u64,
}

/// The payload of a corporate action.
#[derive(Debug, Clone, PartialEq)]
pub enum ActionKind {
    /// Split ratio = new shares per old: 2-for-1 is `2.0`, a 1-for-10 reverse split is `0.1`.
    Split { ratio: f64 },
    /// Cash dividend per share, quoted on the split basis at its ex-date.
    Dividend { amount: f64 },
}

/// The kind of an action without its value (the key part of an action).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum ActionTag {
    Split,
    Dividend,
}

impl ActionTag {
    /// The text stored in the `kind` column.
    pub fn as_str(self) -> &'static str {
        match self {
            ActionTag::Split => "split",
            ActionTag::Dividend => "dividend",
        }
    }
}

impl ActionKind {
    pub fn tag(&self) -> ActionTag {
        match self {
            ActionKind::Split { .. } => ActionTag::Split,
            ActionKind::Dividend { .. } => ActionTag::Dividend,
        }
    }

    /// The numeric value stored in the `value` column.
    pub fn value(&self) -> f64 {
        match *self {
            ActionKind::Split { ratio } => ratio,
            ActionKind::Dividend { amount } => amount,
        }
    }

    /// Rebuilds a kind from a stored tag and value.
    pub fn from_parts(tag: ActionTag, value: f64) -> Self {
        match tag {
            ActionTag::Split => ActionKind::Split { ratio: value },
            ActionTag::Dividend => ActionKind::Dividend { amount: value },
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CorporateAction {
    pub ex_date: NaiveDate,
    pub kind: ActionKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SecurityKind {
    Stock,
    Etf,
    Index,
    Fund,
}

impl SecurityKind {
    pub fn as_str(self) -> &'static str {
        match self {
            SecurityKind::Stock => "stock",
            SecurityKind::Etf => "etf",
            SecurityKind::Index => "index",
            SecurityKind::Fund => "fund",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "stock" => Some(SecurityKind::Stock),
            "etf" => Some(SecurityKind::Etf),
            "index" => Some(SecurityKind::Index),
            "fund" => Some(SecurityKind::Fund),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Security {
    /// Canonical ticker, for example `BRK.B`.
    pub security_id: String,
    pub name: String,
    pub kind: SecurityKind,
    pub exchange: Option<String>,
    pub currency: String,
    pub delisted: bool,
    pub source: String,
}

/// What an ingest call did, per input row.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct IngestStats {
    /// First version of a key.
    pub inserted: usize,
    /// A new version, or a same-day replacement of the latest version.
    pub revised: usize,
    /// Equal to the latest version: nothing written.
    pub unchanged: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoreStats {
    pub securities: usize,
    /// Distinct (security, date) keys.
    pub bars: usize,
    /// Stored bar rows, all versions.
    pub versions: usize,
    pub first_date: Option<NaiveDate>,
    pub last_date: Option<NaiveDate>,
    pub file_bytes: u64,
}

/// Result of the read-only SQL console: every cell is text, or `None` for SQL NULL.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryResult {
    pub columns: Vec<String>,
    pub rows: Vec<Vec<Option<String>>>,
    /// True iff more rows existed than the cap.
    pub truncated: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum MarketError {
    #[error("unknown security: {0}")]
    UnknownSecurity(String),
    #[error("invalid input: {0}")]
    Validation(String),
    /// A statement the SQL console refuses (not a single read-only SELECT).
    #[error("query rejected: {0}")]
    Rejected(String),
    /// A statement that passed the guard but failed while running (catalog error, interrupted, ...).
    #[error("query failed: {0}")]
    Query(String),
    #[error("query timed out after {0} s")]
    Timeout(u64),
    /// The path is already open in this process (one open per path keeps DuckDB's file lock meaningful).
    #[error("already open in this process: {0}")]
    AlreadyOpen(String),
    #[error("the store is open read-only")]
    ReadOnly,
    #[error("store schema version {found} is newer than this build supports ({supported})")]
    SchemaTooNew { found: i32, supported: i32 },
    #[error("database error: {0}")]
    Database(String),
    #[error("I/O error: {0}")]
    Io(String),
}

#[cfg(feature = "terminal")]
impl From<duckdb::Error> for MarketError {
    fn from(e: duckdb::Error) -> Self {
        MarketError::Database(e.to_string())
    }
}

impl From<std::io::Error> for MarketError {
    fn from(e: std::io::Error) -> Self {
        MarketError::Io(e.to_string())
    }
}
