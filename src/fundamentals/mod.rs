//! Concept normalizer: maps raw XBRL `companyfacts` onto a fixed set of standard line items.
//!
//! * [`LineItem`]: the 33 standard items (income, balance, cash flow).
//! * [`ConceptTable`]: per item, an ordered alias chain of `taxonomy:Concept` names, a unit and a sign
//!   convention. The built-in table is embedded from `concepts.toml`.
//! * [`normalize`]: fiscal years and quarters as known at `as_of`, each item resolved from the first
//!   alias that has a fact for that period, across all of the period's spans (via
//!   [`CompanyFacts::value_as_of_any`](crate::data::edgar::CompanyFacts::value_as_of_any), so the latest
//!   filing and amendments win and later filings are invisible), plus gap-only derivations.
//! * [`coverage`]: how many periods lack each item.
//!
//! Missing means absent from [`StandardPeriod::items`]; a genuine zero stays zero.

mod item;
mod normalize;
mod table;

pub use item::{ItemKind, LineItem, Sign, Statement};
pub use normalize::{
    coverage, normalize, Coverage, FiscalPeriod, Provenance, StandardPeriod, Value,
};
pub use table::{ConceptTable, ConceptTableError};
