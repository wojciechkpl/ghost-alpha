//! Synthetic `companyfacts` builder (no dependency on the new fundamentals module, so CLI tests compile).
//! Included by `mod.rs`, or directly via `#[path = "fundamentals_support/facts.rs"] mod support;`.
//!
//! Everything here is fictional and hermetic: no network, no personal data.
#![allow(dead_code)]

use chrono::NaiveDate;
use ghost_alpha::data::edgar::{parse_company_facts, CompanyFacts};
use serde_json::{json, Map, Value};

pub fn d(s: &str) -> NaiveDate {
    NaiveDate::parse_from_str(s, "%Y-%m-%d").unwrap()
}

/// One synthetic reported fact. `alias` is `"taxonomy:Concept"`.
#[derive(Clone)]
pub struct Fx {
    pub alias: String,
    pub unit: String,
    pub start: Option<String>,
    pub end: String,
    pub val: f64,
    pub form: String,
    pub filed: String,
    pub accn: String,
    pub fy: i32,
    pub fp: String,
}

impl Fx {
    /// Fiscal-year duration fact from a 10-K (`fp = FY`, `fy` defaults to the end year, unit USD).
    pub fn annual(alias: &str, start: &str, end: &str, val: f64, filed: &str, accn: &str) -> Fx {
        Fx {
            alias: alias.into(),
            unit: "USD".into(),
            start: Some(start.into()),
            end: end.into(),
            val,
            form: "10-K".into(),
            filed: filed.into(),
            accn: accn.into(),
            fy: end[..4].parse().unwrap(),
            fp: "FY".into(),
        }
    }

    /// Quarter duration fact from a 10-Q (`fp` is "Q1".."Q3").
    pub fn quarter(
        alias: &str,
        fp: &str,
        start: &str,
        end: &str,
        val: f64,
        filed: &str,
        accn: &str,
    ) -> Fx {
        Fx {
            form: "10-Q".into(),
            fp: fp.into(),
            ..Fx::annual(alias, start, end, val, filed, accn)
        }
    }

    /// Instant fact (no `start`), e.g. a balance-sheet item.
    pub fn instant(alias: &str, end: &str, val: f64, form: &str, filed: &str, accn: &str) -> Fx {
        Fx {
            start: None,
            form: form.into(),
            fp: if form.starts_with("10-K") { "FY" } else { "Q1" }.into(),
            ..Fx::annual(alias, "2000-01-01", end, val, filed, accn)
        }
    }

    pub fn unit(mut self, u: &str) -> Fx {
        self.unit = u.into();
        self
    }
    pub fn form(mut self, f: &str) -> Fx {
        self.form = f.into();
        self
    }
    pub fn fy(mut self, fy: i32) -> Fx {
        self.fy = fy;
        self
    }
    pub fn fp(mut self, fp: &str) -> Fx {
        self.fp = fp.into();
        self
    }
}

/// SEC-shaped `companyfacts` JSON (taxonomy -> concept -> units -> rows).
pub fn facts_json(rows: &[Fx]) -> String {
    let mut tax: Map<String, Value> = Map::new();
    for r in rows {
        let (t, c) = r.alias.split_once(':').expect("alias is taxonomy:Concept");
        let concepts = tax
            .entry(t.to_string())
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .unwrap();
        let concept = concepts
            .entry(c.to_string())
            .or_insert_with(|| json!({"label": c, "description": "synthetic", "units": {}}));
        let units = concept["units"].as_object_mut().unwrap();
        let list = units.entry(r.unit.clone()).or_insert_with(|| json!([]));
        let mut row = json!({
            "end": r.end, "val": r.val, "accn": r.accn,
            "fy": r.fy, "fp": r.fp, "form": r.form, "filed": r.filed,
        });
        if let Some(s) = &r.start {
            row["start"] = json!(s);
        }
        list.as_array_mut().unwrap().push(row);
    }
    json!({"cik": 999999, "entityName": "Synthetic Normalizer Co (fictional)", "facts": tax})
        .to_string()
}

pub fn facts(rows: &[Fx]) -> CompanyFacts {
    parse_company_facts(&facts_json(rows)).expect("synthetic facts parse")
}
