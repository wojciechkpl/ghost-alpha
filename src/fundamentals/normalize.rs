//! Period discovery, per-period alias resolution and derivations.
//!
//! Winner selection is delegated to [`CompanyFacts::value_as_of`] (latest filing wins, an amendment beats
//! the original on the same day, then the accession number); this module only decides WHICH exact
//! period and concept to ask for.
//!
//! Periods: fiscal years (10-K/10-K/A, 335..=395 days), 3-month quarters (10-K or 10-Q forms,
//! 61..=121 days) and, for derivations only, 10-Q year-to-date spans (6 and 9 months). Spans of one
//! class and end whose starts lie within 7 days form one group (one row); a quarter's number comes from
//! its position inside its fiscal year, not from `fp`. Subtractions (Q4, year-to-date quarters) use
//! raw values from ONE concept (the highest-priority alias that every input has) and apply the sign rule
//! afterwards; a derived value is dated by the latest filing among its inputs.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, Days, Months, NaiveDate};
use serde::Serialize;

use super::item::{ItemKind, LineItem, Sign};
use super::table::ConceptTable;
use crate::data::edgar::{CompanyFacts, Fact, Period};

/// Where a value came from. Derived values carry only `derived_from`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Provenance {
    /// `taxonomy:Concept` exactly as listed in the table.
    pub concept: Option<String>,
    /// Form of the winning filing.
    pub form: Option<String>,
    /// Filing date of the winning filing.
    pub filed: Option<NaiveDate>,
    /// Accession number of the winning filing.
    pub accn: Option<String>,
    /// Inputs of a derived value (empty for reported values).
    pub derived_from: Vec<LineItem>,
    /// Concepts summed or subtracted to build the value (debt fallbacks), in table order.
    pub components: Vec<String>,
}

/// A resolved value with its provenance.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Value {
    /// The value in the item's unit (outflow items are absolute).
    pub value: f64,
    /// Where it came from.
    pub provenance: Provenance,
}

/// Fiscal period kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub enum FiscalPeriod {
    /// Full fiscal year.
    FY,
    /// First quarter.
    Q1,
    /// Second quarter.
    Q2,
    /// Third quarter.
    Q3,
    /// Fourth quarter (always derived).
    Q4,
}

/// One normalized fiscal year or quarter.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct StandardPeriod {
    /// Fiscal year label.
    pub fiscal_year: i32,
    /// Which period of that year.
    pub fiscal_period: FiscalPeriod,
    /// First day (`None` only for a derived Q4 when unknown).
    pub start: Option<NaiveDate>,
    /// Last day.
    pub end: NaiveDate,
    /// Resolved items; a missing item is absent, never 0.
    pub items: BTreeMap<LineItem, Value>,
    /// The period exists but only facts in other units (e.g. EUR) were found, so nothing resolved.
    pub non_usd: bool,
}

/// Missing-item statistics over a set of periods.
#[derive(Debug, Clone, PartialEq)]
pub struct Coverage {
    /// Number of periods.
    pub periods: usize,
    /// Items missing in at least one period, with the number of periods missing them.
    pub missing: BTreeMap<LineItem, usize>,
    /// Any period flagged `non_usd`.
    pub non_usd: bool,
}

/// Count, per item, the periods without a value.
pub fn coverage(periods: &[StandardPeriod]) -> Coverage {
    let mut missing = BTreeMap::new();
    for item in LineItem::ALL {
        let n = periods
            .iter()
            .filter(|p| !p.items.contains_key(item))
            .count();
        if n > 0 {
            missing.insert(*item, n);
        }
    }
    Coverage {
        periods: periods.len(),
        missing,
        non_usd: periods.iter().any(|p| p.non_usd),
    }
}

// ─── Span discovery ──────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Class {
    Fy,
    Quarter,
    Ytd6,
    Ytd9,
}

fn classify(f: &Fact) -> Option<Class> {
    let days = (f.end - f.start?).num_days();
    let annual_form = matches!(f.form.as_str(), "10-K" | "10-K/A");
    let quarterly_form = matches!(f.form.as_str(), "10-Q" | "10-Q/A");
    match days {
        335..=395 if annual_form => Some(Class::Fy),
        61..=121 if annual_form || quarterly_form => Some(Class::Quarter),
        150..=215 if quarterly_form => Some(Class::Ytd6),
        240..=305 if quarterly_form => Some(Class::Ytd9),
        _ => None,
    }
}

#[derive(Debug, Default)]
struct Stat {
    count: usize,
    fps: BTreeMap<String, usize>,
}

/// (class, end, start) -> how many facts (any concept, any unit) have that exact span.
type SpanMap = BTreeMap<(Class, NaiveDate, NaiveDate), Stat>;

fn split_alias(alias: &str) -> Option<(&str, &str)> {
    alias.split_once(':')
}

fn table_concepts(table: &ConceptTable) -> BTreeSet<(&str, &str)> {
    let mut out = BTreeSet::new();
    for item in LineItem::ALL {
        let all = table
            .aliases(*item)
            .iter()
            .chain(table.components(*item).iter().flatten())
            .map(String::as_str)
            .chain(
                table
                    .difference(*item)
                    .into_iter()
                    .flat_map(|(a, b)| [a, b]),
            );
        out.extend(all.filter_map(split_alias));
    }
    out
}

fn collect_spans(facts: &CompanyFacts, table: &ConceptTable, as_of: NaiveDate) -> SpanMap {
    let mut spans = SpanMap::new();
    for (tax, concept) in table_concepts(table) {
        for unit in facts.units(tax, concept) {
            for f in facts.facts(tax, concept, unit) {
                if f.filed > as_of {
                    continue;
                }
                let (Some(start), Some(class)) = (f.start, classify(f)) else {
                    continue;
                };
                let stat = spans.entry((class, f.end, start)).or_default();
                stat.count += 1;
                if let Some(fp) = &f.fp {
                    *stat.fps.entry(fp.clone()).or_default() += 1;
                }
            }
        }
    }
    spans
}

/// One reporting period of one class: every (start, end) span reported for it, with fact counts.
/// Ends within 7 days of each other and starts within 7 days of each other are one period.
#[derive(Debug, Clone, Default)]
struct Group {
    spans: BTreeSet<(NaiveDate, NaiveDate)>,
    ends: BTreeMap<NaiveDate, usize>,
    starts: BTreeMap<NaiveDate, usize>,
    fps: BTreeMap<String, usize>,
}

const TOLERANCE_DAYS: i64 = 7;
/// How far a quarter end may sit from an even quarter boundary (16/12/12/12 and 12/12/12/16 calendars),
/// and how close the ends of two groups of one (fiscal year, quarter) must be to merge.
const QUARTER_MERGE_DAYS: i64 = 35;
const POSITION_TOLERANCE_DAYS: f64 = QUARTER_MERGE_DAYS as f64;

impl Group {
    fn add(&mut self, start: NaiveDate, end: NaiveDate, stat: &Stat) {
        self.spans.insert((start, end));
        *self.ends.entry(end).or_default() += stat.count;
        *self.starts.entry(start).or_default() += stat.count;
        for (fp, n) in &stat.fps {
            *self.fps.entry(fp.clone()).or_default() += n;
        }
    }

    fn merge(&mut self, other: Group) {
        self.spans.extend(other.spans);
        for (k, n) in other.ends {
            *self.ends.entry(k).or_default() += n;
        }
        for (k, n) in other.starts {
            *self.starts.entry(k).or_default() += n;
        }
        for (k, n) in other.fps {
            *self.fps.entry(k).or_default() += n;
        }
    }

    /// The end with most facts, then the later one.
    fn end(&self) -> NaiveDate {
        let mut best: Option<(&NaiveDate, &usize)> = None;
        for e in &self.ends {
            if best.is_none_or(|b| e.1 >= b.1) {
                best = Some(e);
            }
        }
        best.map_or(NaiveDate::MIN, |(d, _)| *d)
    }

    /// The start with most facts, then the earliest.
    fn start(&self) -> NaiveDate {
        let mut best: Option<(&NaiveDate, &usize)> = None;
        for s in &self.starts {
            if best.is_none_or(|b| s.1 > b.1) {
                best = Some(s);
            }
        }
        best.map_or(NaiveDate::MIN, |(d, _)| *d)
    }

    fn facts(&self) -> usize {
        self.ends.values().sum()
    }

    /// Spans, the canonical start and end first (so ties between equal filings go to them).
    fn spans_list(&self) -> Vec<(NaiveDate, NaiveDate)> {
        let (cs, ce) = (self.start(), self.end());
        let mut v: Vec<_> = self.spans.iter().copied().collect();
        v.sort_by_key(|(s, e)| (*s != cs, *e != ce, *s, *e));
        v
    }

    fn fp(&self) -> Option<&str> {
        self.fps
            .iter()
            .max_by_key(|(_, n)| **n)
            .map(|(fp, _)| fp.as_str())
    }

    /// Canonical end first, then the others.
    fn ends_list(&self) -> Vec<NaiveDate> {
        let c = self.end();
        let mut v = vec![c];
        v.extend(self.ends.keys().copied().filter(|e| *e != c));
        v
    }
}

fn cluster_by<T: Clone>(items: Vec<(NaiveDate, T)>) -> Vec<Vec<(NaiveDate, T)>> {
    let mut clusters: Vec<Vec<(NaiveDate, T)>> = Vec::new();
    for item in items {
        match clusters.last_mut() {
            Some(c)
                if c.last()
                    .is_some_and(|(d, _)| (item.0 - *d).num_days() <= TOLERANCE_DAYS) =>
            {
                c.push(item)
            }
            _ => clusters.push(vec![item]),
        }
    }
    clusters
}

/// (start, (start, end, stat)): a span entry keyed by its start for clustering.
type SpanEntry<'s> = (NaiveDate, (NaiveDate, NaiveDate, &'s Stat));

/// Groups of one class, ascending by canonical end.
fn groups_of(spans: &SpanMap, class: Class) -> Vec<Group> {
    let entries: Vec<(NaiveDate, (NaiveDate, &Stat))> = spans
        .iter()
        .filter(|((c, _, _), _)| *c == class)
        .map(|((_, end, start), stat)| (*end, (*start, stat)))
        .collect();
    let mut out = Vec::new();
    for end_cluster in cluster_by(entries) {
        // Within the end cluster, keep the start cluster with the most facts (earliest on a tie).
        let mut by_start: Vec<SpanEntry<'_>> = end_cluster
            .iter()
            .map(|(end, (start, stat))| (*start, (*start, *end, *stat)))
            .collect();
        by_start.sort_by_key(|(s, (_, e, _))| (*s, *e));
        let mut best: Option<Vec<SpanEntry<'_>>> = None;
        let weight = |c: &Vec<SpanEntry<'_>>| c.iter().map(|(_, (_, _, s))| s.count).sum::<usize>();
        for c in cluster_by(by_start) {
            if best.as_ref().is_none_or(|b| weight(&c) > weight(b)) {
                best = Some(c);
            }
        }
        let mut g = Group::default();
        for (_, (start, end, stat)) in best.into_iter().flatten() {
            g.add(start, end, stat);
        }
        if !g.spans.is_empty() {
            out.push(g);
        }
    }
    out.sort_by_key(Group::end);
    out
}

/// A fiscal year span (known from a filed 10-K, or virtual: extrapolated from the nearest known one).
#[derive(Debug, Clone, Copy)]
struct FyCtx {
    label: i32,
    start: NaiveDate,
    end: NaiveDate,
    virt: bool,
}

/// Fiscal-year label of a year ending on `end`: the end year, except a year ending in the first 7 days
/// of January (52/53-week calendars) belongs to the previous year.
fn fy_label(end: NaiveDate) -> i32 {
    if end.month() == 1 && end.day() <= 7 {
        end.year() - 1
    } else {
        end.year()
    }
}

fn plus_days(d: NaiveDate, n: i64) -> NaiveDate {
    if n >= 0 {
        d.checked_add_days(Days::new(n as u64)).unwrap_or(d)
    } else {
        d.checked_sub_days(Days::new(n.unsigned_abs())).unwrap_or(d)
    }
}

/// The fiscal year containing `end`: a known one, else extrapolated forward from the latest known year
/// ending before it (FY + 12 months, repeatedly), else backward from the earliest known year.
fn ctx_for(fys: &[FyCtx], end: NaiveDate) -> Option<FyCtx> {
    if let Some(c) = fys
        .iter()
        .find(|c| c.start <= end && end <= plus_days(c.end, TOLERANCE_DAYS))
    {
        return Some(*c);
    }
    if let Some(last) = fys.iter().filter(|c| c.end < end).max_by_key(|c| c.end) {
        for k in 1..=20u32 {
            let vend = last.end.checked_add_months(Months::new(12 * k))?;
            if end <= vend {
                let vstart = plus_days(last.end.checked_add_months(Months::new(12 * (k - 1)))?, 1);
                return Some(FyCtx {
                    label: last.label + k as i32,
                    start: vstart,
                    end: vend,
                    virt: true,
                });
            }
        }
        return None;
    }
    let first = fys.iter().min_by_key(|c| c.start)?;
    for k in 1..=20u32 {
        let vstart = first.start.checked_sub_months(Months::new(12 * k))?;
        if end >= vstart {
            let vend = plus_days(
                first.start.checked_sub_months(Months::new(12 * (k - 1)))?,
                -1,
            );
            return Some(FyCtx {
                label: first.label - k as i32,
                start: vstart,
                end: vend,
                virt: true,
            });
        }
    }
    None
}

/// 1..=4: which quarter-end of the fiscal year `end` is (`None` when it is not near a quarter boundary).
fn position(ctx: &FyCtx, end: NaiveDate) -> Option<u8> {
    let len = (ctx.end - ctx.start).num_days() + 1;
    let off = (end - ctx.start).num_days() + 1;
    let q = len as f64 / 4.0;
    let n = (off as f64 / q).round() as i64;
    if !(1..=4).contains(&n) || (off as f64 - n as f64 * q).abs() > POSITION_TOLERANCE_DAYS {
        return None;
    }
    Some(n as u8)
}

// ─── Rows ────────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct Row {
    fp: FiscalPeriod,
    label: i32,
    /// 0 for FY, 1..=4 for quarters.
    n: u8,
    start: Option<NaiveDate>,
    end: NaiveDate,
    /// The FY or 3-month spans facts are looked up under; empty for derived-only rows.
    spans: Vec<(NaiveDate, NaiveDate)>,
    /// Instant dates (canonical end first).
    ends: Vec<NaiveDate>,
    items: BTreeMap<LineItem, Value>,
    non_usd: bool,
    /// Backed by reported spans (not created for a derivation).
    real: bool,
}

/// Where to look facts up for one period: its spans (durations) and its end dates (instants).
#[derive(Debug, Clone, Default)]
struct Scope {
    spans: Vec<(NaiveDate, NaiveDate)>,
    ends: Vec<NaiveDate>,
}

impl Scope {
    fn of(g: &Group) -> Scope {
        Scope {
            spans: g.spans_list(),
            ends: g.ends_list(),
        }
    }

    fn periods(&self, kind: ItemKind) -> Vec<Period> {
        match kind {
            ItemKind::Instant => self.ends.iter().map(|e| Period::Instant(*e)).collect(),
            ItemKind::Duration => self
                .spans
                .iter()
                .map(|(s, e)| Period::Duration { start: *s, end: *e })
                .collect(),
        }
    }
}

fn quarter_fp(n: u8) -> FiscalPeriod {
    match n {
        1 => FiscalPeriod::Q1,
        2 => FiscalPeriod::Q2,
        3 => FiscalPeriod::Q3,
        _ => FiscalPeriod::Q4,
    }
}

fn q4_excluded(item: LineItem) -> bool {
    matches!(item, LineItem::EpsDiluted | LineItem::SharesDilutedWeighted)
}

fn derivable(item: LineItem) -> bool {
    item.kind() == ItemKind::Duration && !q4_excluded(item)
}

// ─── Resolution ──────────────────────────────────────────────────────────────

struct Engine<'a> {
    facts: &'a CompanyFacts,
    table: &'a ConceptTable,
    as_of: NaiveDate,
}

fn reported(alias: &str, f: &Fact) -> Provenance {
    Provenance {
        concept: Some(alias.to_string()),
        form: Some(f.form.clone()),
        filed: Some(f.filed),
        accn: Some(f.accn.clone()),
        derived_from: Vec::new(),
        components: Vec::new(),
    }
}

fn built_from(filed: Option<NaiveDate>, components: Vec<String>) -> Provenance {
    Provenance {
        concept: None,
        form: None,
        filed,
        accn: None,
        derived_from: Vec::new(),
        components,
    }
}

impl<'a> Engine<'a> {
    /// The highest-precedence fact of a concept across all of the scope's spans or ends.
    fn best_in(
        &self,
        tax: &str,
        concept: &str,
        unit: &str,
        kind: ItemKind,
        scope: &Scope,
    ) -> Option<&'a Fact> {
        self.facts
            .value_as_of_any(tax, concept, unit, &scope.periods(kind), self.as_of)
    }

    fn fact_under(&self, alias: &str, item: LineItem, scope: &Scope) -> Option<&'a Fact> {
        let (tax, concept) = split_alias(alias)?;
        self.best_in(tax, concept, self.table.unit(item), item.kind(), scope)
    }

    /// Apply the item's sign rule to a reported raw value.
    fn signed(&self, item: LineItem, raw: f64) -> f64 {
        match self.table.sign(item) {
            Sign::AsReported => raw,
            Sign::PositiveOutflow => raw.abs(),
        }
    }

    fn value(&self, item: LineItem, raw: f64, provenance: Provenance) -> Value {
        Value {
            value: self.signed(item, raw),
            provenance,
        }
    }

    /// A subtraction result `vals[0] - vals[1..]` from raw inputs (total first).
    ///
    /// Outflow items need care because filings disagree on the sign convention. When every non-zero
    /// subtrahend has the opposite sign to the total, the inputs are made absolute first and the result is
    /// stored as is. Otherwise the raw difference is kept, negated when the total is negative, so that the
    /// stored quarters still sum to the stored year.
    fn derived(
        &self,
        item: LineItem,
        vals: &[f64],
        filed: NaiveDate,
        components: Vec<String>,
    ) -> Value {
        let total = vals[0];
        let subs = &vals[1..];
        let raw = total - subs.iter().sum::<f64>();
        let value = match self.table.sign(item) {
            Sign::AsReported => raw,
            Sign::PositiveOutflow => {
                let mut nonzero = subs.iter().filter(|v| **v != 0.0).peekable();
                let opposed = total != 0.0
                    && nonzero.peek().is_some()
                    && nonzero.all(|v| v.signum() != total.signum());
                if opposed {
                    total.abs() - subs.iter().map(|v| v.abs()).sum::<f64>()
                } else if total < 0.0 {
                    -raw
                } else {
                    raw
                }
            }
        };
        Value {
            value,
            provenance: Provenance {
                derived_from: vec![item],
                ..built_from(Some(filed), components)
            },
        }
    }

    /// Reported value: first alias with a fact; else the sum of the table's component slots; else the
    /// table's `difference` (each operand resolved independently, latest filing wins, so debt items
    /// that share a concept share the fact).
    fn resolve_item(&self, item: LineItem, scope: &Scope) -> Option<Value> {
        for alias in self.table.aliases(item) {
            if let Some(f) = self.fact_under(alias, item, scope) {
                return Some(self.value(item, f.val, reported(alias, f)));
            }
        }
        let mut sum = 0.0;
        let mut used = Vec::new();
        let mut filed: Option<NaiveDate> = None;
        for slot in self.table.components(item) {
            let hit = slot
                .iter()
                .find_map(|c| self.fact_under(c, item, scope).map(|f| (c, f)));
            if let Some((concept, f)) = hit {
                sum += f.val;
                used.push(concept.clone());
                filed = Some(filed.map_or(f.filed, |d| d.max(f.filed)));
            }
        }
        if !used.is_empty() {
            return Some(self.value(item, sum, built_from(filed, used)));
        }
        let (minuend, subtrahend) = self.table.difference(item)?;
        let m = self.fact_under(minuend, item, scope)?;
        let sub = self.fact_under(subtrahend, item, scope)?;
        Some(self.value(
            item,
            m.val - sub.val,
            built_from(
                Some(m.filed.max(sub.filed)),
                vec![minuend.to_string(), subtrahend.to_string()],
            ),
        ))
    }

    /// A USD item with no value but an alias or component fact for the exact span in another unit.
    fn has_foreign_unit_fact(&self, item: LineItem, scope: &Scope) -> bool {
        let own = self.table.unit(item);
        if own != "USD" {
            return false;
        }
        let kind = item.kind();
        self.table
            .aliases(item)
            .iter()
            .chain(self.table.components(item).iter().flatten())
            .filter_map(|a| split_alias(a))
            .any(|(tax, concept)| {
                self.facts
                    .units(tax, concept)
                    .into_iter()
                    .filter(|u| *u != own)
                    .any(|u| self.best_in(tax, concept, u, kind, scope).is_some())
            })
    }

    fn resolve_row(&self, row: &mut Row) {
        let scope = Scope {
            spans: row.spans.clone(),
            ends: row.ends.clone(),
        };
        let mut non_usd = false;
        for item in LineItem::ALL {
            if row.items.contains_key(item) {
                continue;
            }
            match self.resolve_item(*item, &scope) {
                Some(v) => {
                    row.items.insert(*item, v);
                }
                None => {
                    if self.has_foreign_unit_fact(*item, &scope) {
                        non_usd = true;
                    }
                }
            }
        }
        row.non_usd = non_usd;
    }

    /// Raw facts, one per position (the total first), all under the SAME concept: the highest-priority
    /// alias for which every position has a fact (the best across that position's spans) and the
    /// containment guard holds, so a subtraction never mixes fiscal years.
    fn common(
        &self,
        item: LineItem,
        positions: &[&Scope],
        guard: Guard,
    ) -> Option<(String, Vec<&'a Fact>)> {
        'alias: for alias in self.table.aliases(item) {
            let mut out: Vec<&'a Fact> = Vec::with_capacity(positions.len());
            for scope in positions {
                if scope.spans.is_empty() {
                    continue 'alias;
                }
                match self.fact_under(alias, item, scope) {
                    Some(f) => out.push(f),
                    None => continue 'alias,
                }
            }
            if !guard.holds(&out) {
                continue;
            }
            return Some((alias.clone(), out));
        }
        None
    }
}

/// Which subtrahends must sit inside the minuend (`facts[0]`).
#[derive(Debug, Clone, Copy)]
enum Guard {
    /// Every subtrahend starts within 7 days of the minuend's start and ends before the minuend's end
    /// (6M - Q1, 9M - 6M, FY - 9M).
    Chain,
    /// FY - (Q1 + Q2 + Q3): Q1 starts with the year, the others lie inside it.
    Quarters,
}

impl Guard {
    fn holds(self, facts: &[&Fact]) -> bool {
        let Some((total, subs)) = facts.split_first() else {
            return true;
        };
        let Some(t_start) = total.start else {
            return false;
        };
        subs.iter().enumerate().all(|(i, f)| {
            let Some(start) = f.start else { return false };
            let shift = (start - t_start).num_days();
            let start_ok = match self {
                Guard::Chain => shift.abs() <= TOLERANCE_DAYS,
                Guard::Quarters if i == 0 => shift.abs() <= TOLERANCE_DAYS,
                Guard::Quarters => shift >= -TOLERANCE_DAYS,
            };
            start_ok && f.end < total.end
        })
    }
}

fn max_filed(facts: &[&Fact]) -> NaiveDate {
    facts
        .iter()
        .map(|f| f.filed)
        .max()
        .unwrap_or(NaiveDate::MIN)
}

/// Fill gaps only: gross profit and total liabilities, dated by the later input.
fn fill_gaps(eng: &Engine<'_>, p: &mut Row) {
    let pairs = [
        (
            LineItem::GrossProfit,
            LineItem::Revenue,
            LineItem::CostOfRevenue,
        ),
        (
            LineItem::TotalLiabilities,
            LineItem::TotalAssets,
            LineItem::TotalEquity,
        ),
    ];
    for (target, a, b) in pairs {
        if p.items.contains_key(&target) {
            continue;
        }
        if let (Some(x), Some(y)) = (p.items.get(&a), p.items.get(&b)) {
            let filed = x
                .provenance
                .filed
                .max(y.provenance.filed)
                .unwrap_or(NaiveDate::MIN);
            let mut v = eng.derived(target, &[x.value, y.value], filed, Vec::new());
            v.provenance.derived_from = vec![a, b];
            p.items.insert(target, v);
        }
    }
}

fn sort_rank(fp: FiscalPeriod) -> u8 {
    match fp {
        FiscalPeriod::Q1 => 0,
        FiscalPeriod::Q2 => 1,
        FiscalPeriod::Q3 => 2,
        FiscalPeriod::Q4 => 3,
        FiscalPeriod::FY => 4,
    }
}

fn row_of(label: i32, n: u8, g: &Group, real: bool) -> Row {
    Row {
        fp: if n == 0 {
            FiscalPeriod::FY
        } else {
            quarter_fp(n)
        },
        label,
        n,
        start: Some(g.start()),
        end: g.end(),
        spans: g.spans_list(),
        ends: g.ends_list(),
        items: BTreeMap::new(),
        non_usd: false,
        real,
    }
}

/// Merge groups that land on the same (fiscal year, quarter) when their ends are within 35 days. When
/// distant groups compete for one key (a fiscal-year-end change leaves a transition period next to the real
/// quarter) the one inside a FILED fiscal year wins, else the one with more facts; the others are dropped.
fn merge_by_key(placed: Vec<((i32, u8), Group, bool)>) -> BTreeMap<(i32, u8), (Group, bool)> {
    let mut by_key: BTreeMap<(i32, u8), Vec<(Group, bool)>> = BTreeMap::new();
    for (key, g, virt) in placed {
        by_key.entry(key).or_default().push((g, virt));
    }
    let mut out = BTreeMap::new();
    for (key, mut groups) in by_key {
        groups.sort_by_key(|(g, _)| g.end());
        let mut clusters: Vec<(Group, bool)> = Vec::new();
        let mut last_end: Option<NaiveDate> = None;
        for (g, virt) in groups {
            let end = g.end();
            match clusters.last_mut() {
                Some((c, v))
                    if last_end.is_some_and(|l| (end - l).num_days() <= QUARTER_MERGE_DAYS) =>
                {
                    c.merge(g);
                    *v = *v && virt;
                }
                _ => clusters.push((g, virt)),
            }
            last_end = Some(end);
        }
        let any_filed = clusters.iter().any(|(_, v)| !*v);
        let best = clusters
            .into_iter()
            .filter(|(_, v)| !any_filed || !*v)
            .max_by_key(|(g, _)| g.facts());
        if let Some(b) = best {
            out.insert(key, b);
        }
    }
    out
}

/// Normalize the facts known on `as_of` into fiscal years and quarters, ascending by end date
/// (a derived Q4 sorts before the FY it closes).
///
/// Quarters are one row per (fiscal year, quarter) and FY rows one per fiscal year, with one exception: a
/// fiscal-year-end change can leave two filed FY rows with one label (F2 keys on `end`). Conflicting
/// transition periods are not emitted. The FY label can flip on fact counts when ends straddle Jan 7/8.
pub fn normalize(
    facts: &CompanyFacts,
    table: &ConceptTable,
    as_of: NaiveDate,
) -> Vec<StandardPeriod> {
    let eng = Engine {
        facts,
        table,
        as_of,
    };
    let spans = collect_spans(facts, table, as_of);

    // Fiscal years. Canonical start = previous FY end + 1 day when some fact starts there.
    let mut fy_groups = groups_of(&spans, Class::Fy);
    for i in 1..fy_groups.len() {
        let cand = plus_days(fy_groups[i - 1].end(), 1);
        if fy_groups[i].starts.contains_key(&cand) {
            // Make the candidate canonical: it wins the "most facts" pick.
            let top = fy_groups[i].starts.values().copied().max().unwrap_or(0) + 1;
            fy_groups[i].starts.insert(cand, top);
        }
    }
    let fys: Vec<FyCtx> = fy_groups
        .iter()
        .map(|g| FyCtx {
            label: fy_label(g.end()),
            start: g.start(),
            end: g.end(),
            virt: false,
        })
        .collect();
    let mut rows: Vec<Row> = fy_groups
        .iter()
        .map(|g| row_of(fy_label(g.end()), 0, g, true))
        .collect();

    // Year-to-date groups come first: where no filed fiscal year covers one, its start defines a
    // provisional fiscal year [start, start + 12 months).
    let ytd_raw: Vec<(u8, Group)> = [(Class::Ytd6, 2u8), (Class::Ytd9, 3u8)]
        .into_iter()
        .flat_map(|(class, want)| groups_of(&spans, class).into_iter().map(move |g| (want, g)))
        .collect();
    let mut ctxs = fys.clone();
    for (_, g) in &ytd_raw {
        let end = g.end();
        let covered = fys
            .iter()
            .any(|c| c.start <= end && end <= plus_days(c.end, TOLERANCE_DAYS));
        let start = g.start();
        if covered
            || ctxs
                .iter()
                .any(|c| c.virt && (c.start - start).num_days().abs() <= TOLERANCE_DAYS)
        {
            continue;
        }
        if let Some(next) = start.checked_add_months(Months::new(12)) {
            let last = plus_days(next, -1);
            ctxs.push(FyCtx {
                label: fy_label(last),
                start,
                end: last,
                virt: true,
            });
        }
    }

    // 3-month quarters, placed by position inside their fiscal year (filed, provisional or extrapolated).
    let mut placed = Vec::new();
    for g in groups_of(&spans, Class::Quarter) {
        let end = g.end();
        let (key, virt) = if ctxs.is_empty() {
            // Nothing to anchor on at all: trust fp and the end date.
            let n = match g.fp() {
                Some("Q1") => 1,
                Some("Q2") => 2,
                Some("Q3") => 3,
                _ => continue,
            };
            // Label by the implied fiscal-year end (the year's remaining quarters follow this one).
            let fy_end = end
                .checked_add_months(Months::new(3 * (4 - u32::from(n))))
                .unwrap_or(end);
            ((fy_label(fy_end), n), true)
        } else {
            let Some(ctx) = ctx_for(&ctxs, end) else {
                continue;
            };
            let Some(n) = position(&ctx, end) else {
                continue;
            };
            // A Q4 only exists next to its (filed) fiscal year end.
            if n == 4 && (ctx.virt || (end - ctx.end).num_days().abs() > TOLERANCE_DAYS) {
                continue;
            }
            ((ctx.label, n), ctx.virt)
        };
        placed.push((key, g, virt));
    }
    for ((label, n), (g, _)) in merge_by_key(placed) {
        rows.push(row_of(label, n, &g, true));
    }

    // Year-to-date spans (derivation inputs only, never rows).
    let mut ytd: BTreeMap<(i32, u8), Scope> = BTreeMap::new();
    let mut ytd_groups: BTreeMap<(i32, u8), Group> = BTreeMap::new();
    {
        let mut placed = Vec::new();
        for (want, g) in ytd_raw {
            let Some(ctx) = ctx_for(&ctxs, g.end()) else {
                continue;
            };
            if position(&ctx, g.end()) == Some(want) {
                placed.push(((ctx.label, want), g, ctx.virt));
            }
        }
        for (key, (g, _)) in merge_by_key(placed) {
            ytd.insert(key, Scope::of(&g));
            ytd_groups.insert(key, g);
        }
        // A quarter with only a year-to-date span gets a row of its own (kept only if something derives).
        for ((label, n), g) in &ytd_groups {
            if !rows.iter().any(|r| r.label == *label && r.n == *n) {
                let mut row = row_of(*label, *n, g, false);
                row.spans.clear();
                row.start = rows
                    .iter()
                    .filter(|r| r.label == *label && r.n == n - 1)
                    .map(|r| r.end)
                    .max()
                    .map(|e| plus_days(e, 1));
                rows.push(row);
            }
        }
    }

    for row in &mut rows {
        eng.resolve_row(row);
    }

    let scope_of = |rows: &[Row], label: i32, n: u8| -> Scope {
        rows.iter()
            .find(|r| r.label == label && r.n == n)
            .map(|r| Scope {
                spans: r.spans.clone(),
                ends: r.ends.clone(),
            })
            .unwrap_or_default()
    };

    // Year-to-date quarters: Q2 = 6M - Q1, Q3 = 9M - 6M (same concept; 3-month facts win).
    let mut additions: Vec<(usize, LineItem, Value)> = Vec::new();
    for (idx, row) in rows.iter().enumerate() {
        if !(row.n == 2 || row.n == 3) {
            continue;
        }
        let Some(total) = ytd.get(&(row.label, row.n)) else {
            continue;
        };
        // The year-to-date span must end with this row (a conflicting transition span does not).
        if total
            .ends
            .first()
            .is_some_and(|e| (*e - row.end).num_days().abs() > TOLERANCE_DAYS)
        {
            continue;
        }
        let prior = if row.n == 2 {
            scope_of(&rows, row.label, 1)
        } else {
            ytd.get(&(row.label, 2)).cloned().unwrap_or_default()
        };
        for item in LineItem::ALL.iter().copied().filter(|i| derivable(*i)) {
            if row.items.contains_key(&item) {
                continue;
            }
            if let Some((alias, f)) = eng.common(item, &[total, &prior], Guard::Chain) {
                let v = eng.derived(item, &[f[0].val, f[1].val], max_filed(&f), vec![alias]);
                additions.push((idx, item, v));
            }
        }
    }
    for (idx, item, v) in additions {
        rows[idx].items.insert(item, v);
    }

    // Q4 = FY - (Q1 + Q2 + Q3), else FY - 9M, per item; a reported 3-month Q4 fact is never replaced.
    let fy_idx: Vec<usize> = rows
        .iter()
        .enumerate()
        .filter(|(_, r)| r.n == 0)
        .map(|(i, _)| i)
        .collect();
    for fi in fy_idx {
        let label = rows[fi].label;
        let fy_end = rows[fi].end;
        let fy_scope = Scope {
            spans: rows[fi].spans.clone(),
            ends: rows[fi].ends.clone(),
        };
        let quarters: Vec<Scope> = (1..=3).map(|n| scope_of(&rows, label, n)).collect();
        let nine = ytd.get(&(label, 3)).cloned().unwrap_or_default();
        let existing = rows.iter().position(|r| r.label == label && r.n == 4);
        // A Q4 row that does not end with this fiscal year is a different period: leave it alone.
        if existing.is_some_and(|q| (rows[q].end - fy_end).num_days().abs() > TOLERANCE_DAYS) {
            continue;
        }
        let mut found: Vec<(LineItem, Value)> = Vec::new();
        for item in LineItem::ALL.iter().copied().filter(|i| derivable(*i)) {
            if existing.is_some_and(|q| rows[q].items.contains_key(&item)) {
                continue;
            }
            let sum_path = eng.common(
                item,
                &[&fy_scope, &quarters[0], &quarters[1], &quarters[2]],
                Guard::Quarters,
            );
            if let Some((alias, f)) = sum_path {
                let vals: Vec<f64> = f.iter().map(|x| x.val).collect();
                found.push((item, eng.derived(item, &vals, max_filed(&f), vec![alias])));
            } else if let Some((alias, f)) = eng.common(item, &[&fy_scope, &nine], Guard::Chain) {
                found.push((
                    item,
                    eng.derived(item, &[f[0].val, f[1].val], max_filed(&f), vec![alias]),
                ));
            }
        }
        if found.is_empty() {
            continue;
        }
        let qi = match existing {
            Some(q) => q,
            None => {
                let mut row = Row {
                    fp: FiscalPeriod::Q4,
                    label,
                    n: 4,
                    start: rows
                        .iter()
                        .filter(|r| r.label == label && r.n == 3)
                        .map(|r| r.end)
                        .max()
                        .map(|e| plus_days(e, 1)),
                    end: fy_end,
                    spans: Vec::new(),
                    ends: fy_scope.ends.clone(),
                    items: BTreeMap::new(),
                    non_usd: false,
                    real: false,
                };
                eng.resolve_row(&mut row);
                rows.push(row);
                rows.len() - 1
            }
        };
        for (item, v) in found {
            rows[qi].items.insert(item, v);
        }
    }

    rows.retain(|r| r.real || r.items.keys().any(|i| i.kind() == ItemKind::Duration));
    for r in &mut rows {
        fill_gaps(&eng, r);
    }
    rows.sort_by_key(|r| (r.end, sort_rank(r.fp), r.start));
    rows.into_iter()
        .map(|r| StandardPeriod {
            fiscal_year: r.label,
            fiscal_period: r.fp,
            start: r.start,
            end: r.end,
            items: r.items,
            non_usd: r.non_usd,
        })
        .collect()
}
