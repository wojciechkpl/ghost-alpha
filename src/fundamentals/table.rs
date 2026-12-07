//! The concept table: alias chains, units and signs per line item.

use std::collections::{BTreeMap, HashSet};
use std::str::FromStr;

use serde::Deserialize;

use super::item::{LineItem, Sign};

const BUILTIN_TOML: &str = include_str!("concepts.toml");
const ALLOWED_UNITS: &[&str] = &["USD", "shares", "USD/shares"];

/// A concept table failed to parse or validate. The message names the offender.
#[derive(Debug, thiserror::Error)]
pub enum ConceptTableError {
    /// Not valid TOML, or a section has the wrong shape.
    #[error("invalid concept table TOML: {0}")]
    Toml(String),
    /// A section that is not a line item.
    #[error("unknown line item section [{0}]")]
    UnknownItem(String),
    /// A line item without a section.
    #[error("line item {0} is missing from the concept table")]
    MissingItem(&'static str),
    /// A section with an empty alias list.
    #[error("line item {0} has no aliases")]
    EmptyAliases(&'static str),
    /// An alias that is not `taxonomy:Concept`.
    #[error("alias {alias:?} of {item} must look like taxonomy:Concept")]
    BadAlias {
        /// Line item name.
        item: &'static str,
        /// The offending alias.
        alias: String,
    },
    /// The same alias listed twice (within or across items).
    #[error("alias {alias} appears more than once (second time under {item})")]
    DuplicateAlias {
        /// The duplicated alias.
        alias: String,
        /// Line item where the duplicate was found.
        item: &'static str,
    },
    /// A `components` list or slot that is present but empty.
    #[error("line item {0} has an empty components list or slot")]
    EmptyComponents(&'static str),
    /// A `difference` that is not exactly two concepts.
    #[error("difference of {0} must be exactly [minuend, subtrahend]")]
    BadDifference(&'static str),
    /// A unit other than USD, shares or USD/shares.
    #[error("unit {unit:?} of {item} is not one of USD, shares, USD/shares")]
    BadUnit {
        /// Line item name.
        item: &'static str,
        /// The offending unit.
        unit: String,
    },
    /// A sign other than as_reported or positive_outflow.
    #[error("sign {sign:?} of {item} is not as_reported or positive_outflow")]
    BadSign {
        /// Line item name.
        item: &'static str,
        /// The offending sign.
        sign: String,
    },
}

fn check_concept(item: &'static str, concept: &str) -> Result<(), ConceptTableError> {
    let well_formed = concept
        .split_once(':')
        .is_some_and(|(t, c)| !t.is_empty() && !c.is_empty() && !c.contains(':'));
    if well_formed {
        Ok(())
    } else {
        Err(ConceptTableError::BadAlias {
            item,
            alias: concept.to_string(),
        })
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    aliases: Vec<String>,
    unit: String,
    sign: Option<String>,
    components: Option<Vec<Vec<String>>>,
    difference: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
struct Entry {
    aliases: Vec<String>,
    unit: String,
    sign: Sign,
    components: Vec<Vec<String>>,
    difference: Option<(String, String)>,
}

/// Validated alias chains, units and signs for every [`LineItem`].
#[derive(Debug, Clone)]
pub struct ConceptTable {
    entries: BTreeMap<LineItem, Entry>,
}

impl FromStr for ConceptTable {
    type Err = ConceptTableError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let raw: BTreeMap<String, RawEntry> =
            toml::from_str(s).map_err(|e| ConceptTableError::Toml(e.to_string()))?;

        let mut parsed: BTreeMap<LineItem, RawEntry> = BTreeMap::new();
        for (name, entry) in raw {
            let item = LineItem::from_name(&name).ok_or(ConceptTableError::UnknownItem(name))?;
            parsed.insert(item, entry);
        }

        let mut seen: HashSet<String> = HashSet::new();
        let mut entries = BTreeMap::new();
        for item in LineItem::ALL {
            let name = item.as_str();
            let raw = parsed
                .remove(item)
                .ok_or(ConceptTableError::MissingItem(name))?;
            if raw.aliases.is_empty() {
                return Err(ConceptTableError::EmptyAliases(name));
            }
            for alias in &raw.aliases {
                let well_formed = alias
                    .split_once(':')
                    .is_some_and(|(t, c)| !t.is_empty() && !c.is_empty() && !c.contains(':'));
                if !well_formed {
                    return Err(ConceptTableError::BadAlias {
                        item: name,
                        alias: alias.clone(),
                    });
                }
                if !seen.insert(alias.clone()) {
                    return Err(ConceptTableError::DuplicateAlias {
                        alias: alias.clone(),
                        item: name,
                    });
                }
            }
            let components = match raw.components {
                None => Vec::new(),
                Some(slots) if slots.is_empty() || slots.iter().any(Vec::is_empty) => {
                    return Err(ConceptTableError::EmptyComponents(name))
                }
                Some(slots) => slots,
            };
            for concept in components.iter().flatten() {
                check_concept(name, concept)?;
                if !seen.insert(concept.clone()) {
                    return Err(ConceptTableError::DuplicateAlias {
                        alias: concept.clone(),
                        item: name,
                    });
                }
            }
            let difference = match raw.difference {
                None => None,
                Some(list) => match <[String; 2]>::try_from(list) {
                    Ok([minuend, subtrahend]) => {
                        check_concept(name, &minuend)?;
                        check_concept(name, &subtrahend)?;
                        if minuend == subtrahend {
                            return Err(ConceptTableError::DuplicateAlias {
                                alias: minuend,
                                item: name,
                            });
                        }
                        Some((minuend, subtrahend))
                    }
                    Err(_) => return Err(ConceptTableError::BadDifference(name)),
                },
            };
            if !ALLOWED_UNITS.contains(&raw.unit.as_str()) {
                return Err(ConceptTableError::BadUnit {
                    item: name,
                    unit: raw.unit,
                });
            }
            let sign = match raw.sign.as_deref() {
                None | Some("as_reported") => Sign::AsReported,
                Some("positive_outflow") => Sign::PositiveOutflow,
                Some(other) => {
                    return Err(ConceptTableError::BadSign {
                        item: name,
                        sign: other.to_string(),
                    })
                }
            };
            entries.insert(
                *item,
                Entry {
                    aliases: raw.aliases,
                    unit: raw.unit,
                    sign,
                    components,
                    difference,
                },
            );
        }
        Ok(ConceptTable { entries })
    }
}

impl ConceptTable {
    /// The table embedded from `concepts.toml`.
    pub fn builtin() -> ConceptTable {
        // The embedded file is validated by the unit tests (and every test that loads it), so a
        // failure here is a build-time mistake, not a runtime condition.
        match BUILTIN_TOML.parse() {
            Ok(t) => t,
            Err(e) => panic!("embedded concepts.toml is invalid: {e}"),
        }
    }

    fn entry(&self, item: LineItem) -> &Entry {
        // Validation guarantees every item has an entry.
        &self.entries[&item]
    }

    /// `taxonomy:Concept` aliases in priority order.
    pub fn aliases(&self, item: LineItem) -> &[String] {
        &self.entry(item).aliases
    }

    /// Fallback slots summed when no alias resolves for the exact period (empty when absent). Each slot
    /// is a first-wins chain of concepts; the item is the sum of the slots that resolve.
    pub fn components(&self, item: LineItem) -> &[Vec<String>] {
        &self.entry(item).components
    }

    /// `(minuend, subtrahend)`: used only when neither an alias nor the slots resolve, with both values
    /// taken from the same filing.
    pub fn difference(&self, item: LineItem) -> Option<(&str, &str)> {
        self.entry(item)
            .difference
            .as_ref()
            .map(|(a, b)| (a.as_str(), b.as_str()))
    }

    /// Unit the item's facts are read in: `USD`, `shares` or `USD/shares`.
    pub fn unit(&self, item: LineItem) -> &str {
        &self.entry(item).unit
    }

    /// Sign convention of the item.
    pub fn sign(&self, item: LineItem) -> Sign {
        self.entry(item).sign
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_table_is_valid() {
        let t = ConceptTable::builtin();
        assert!(!t.aliases(LineItem::Revenue).is_empty());
    }
}
