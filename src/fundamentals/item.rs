//! The standard line items.

use serde::{Deserialize, Serialize};

/// Whether an item is a point-in-time balance or a flow over a period.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ItemKind {
    /// Balance-sheet item, taken at the period end.
    Instant,
    /// Income-statement or cash-flow item, taken over the exact period.
    Duration,
}

/// Financial statement an item belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Statement {
    /// Income statement.
    Income,
    /// Balance sheet.
    Balance,
    /// Cash-flow statement.
    CashFlow,
}

/// How a concept's reported sign maps onto the stored value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sign {
    /// Stored exactly as reported (losses stay negative).
    AsReported,
    /// Cash paid out, stored as an absolute (positive) amount.
    PositiveOutflow,
}

/// A standard line item. Serialized as stable snake_case names; the declaration order is the `Ord` order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineItem {
    Revenue,
    CostOfRevenue,
    GrossProfit,
    ResearchDevelopment,
    Sga,
    OperatingIncome,
    InterestExpense,
    PretaxIncome,
    IncomeTax,
    NetIncome,
    EpsDiluted,
    SharesDilutedWeighted,
    DepreciationAmortization,
    StockBasedCompensation,
    Cash,
    ShortTermInvestments,
    Receivables,
    Inventory,
    CurrentAssets,
    TotalAssets,
    Goodwill,
    Intangibles,
    CurrentLiabilities,
    ShortTermDebt,
    LongTermDebt,
    TotalLiabilities,
    TotalEquity,
    SharesOutstanding,
    Cfo,
    Capex,
    DividendsPaid,
    Buybacks,
    Acquisitions,
}

impl LineItem {
    /// Every item exactly once, in declaration order.
    pub const ALL: &'static [LineItem] = &[
        LineItem::Revenue,
        LineItem::CostOfRevenue,
        LineItem::GrossProfit,
        LineItem::ResearchDevelopment,
        LineItem::Sga,
        LineItem::OperatingIncome,
        LineItem::InterestExpense,
        LineItem::PretaxIncome,
        LineItem::IncomeTax,
        LineItem::NetIncome,
        LineItem::EpsDiluted,
        LineItem::SharesDilutedWeighted,
        LineItem::DepreciationAmortization,
        LineItem::StockBasedCompensation,
        LineItem::Cash,
        LineItem::ShortTermInvestments,
        LineItem::Receivables,
        LineItem::Inventory,
        LineItem::CurrentAssets,
        LineItem::TotalAssets,
        LineItem::Goodwill,
        LineItem::Intangibles,
        LineItem::CurrentLiabilities,
        LineItem::ShortTermDebt,
        LineItem::LongTermDebt,
        LineItem::TotalLiabilities,
        LineItem::TotalEquity,
        LineItem::SharesOutstanding,
        LineItem::Cfo,
        LineItem::Capex,
        LineItem::DividendsPaid,
        LineItem::Buybacks,
        LineItem::Acquisitions,
    ];

    /// The stable snake_case name (the serde name and the TOML section name).
    pub fn as_str(self) -> &'static str {
        match self {
            LineItem::Revenue => "revenue",
            LineItem::CostOfRevenue => "cost_of_revenue",
            LineItem::GrossProfit => "gross_profit",
            LineItem::ResearchDevelopment => "research_development",
            LineItem::Sga => "sga",
            LineItem::OperatingIncome => "operating_income",
            LineItem::InterestExpense => "interest_expense",
            LineItem::PretaxIncome => "pretax_income",
            LineItem::IncomeTax => "income_tax",
            LineItem::NetIncome => "net_income",
            LineItem::EpsDiluted => "eps_diluted",
            LineItem::SharesDilutedWeighted => "shares_diluted_weighted",
            LineItem::DepreciationAmortization => "depreciation_amortization",
            LineItem::StockBasedCompensation => "stock_based_compensation",
            LineItem::Cash => "cash",
            LineItem::ShortTermInvestments => "short_term_investments",
            LineItem::Receivables => "receivables",
            LineItem::Inventory => "inventory",
            LineItem::CurrentAssets => "current_assets",
            LineItem::TotalAssets => "total_assets",
            LineItem::Goodwill => "goodwill",
            LineItem::Intangibles => "intangibles",
            LineItem::CurrentLiabilities => "current_liabilities",
            LineItem::ShortTermDebt => "short_term_debt",
            LineItem::LongTermDebt => "long_term_debt",
            LineItem::TotalLiabilities => "total_liabilities",
            LineItem::TotalEquity => "total_equity",
            LineItem::SharesOutstanding => "shares_outstanding",
            LineItem::Cfo => "cfo",
            LineItem::Capex => "capex",
            LineItem::DividendsPaid => "dividends_paid",
            LineItem::Buybacks => "buybacks",
            LineItem::Acquisitions => "acquisitions",
        }
    }

    /// Item for a snake_case name.
    pub fn from_name(name: &str) -> Option<LineItem> {
        LineItem::ALL.iter().copied().find(|i| i.as_str() == name)
    }

    /// Instant (balance sheet) or duration (income and cash flow).
    pub fn kind(self) -> ItemKind {
        match self.statement() {
            Statement::Balance => ItemKind::Instant,
            Statement::Income | Statement::CashFlow => ItemKind::Duration,
        }
    }

    /// The statement the item belongs to.
    pub fn statement(self) -> Statement {
        use LineItem::*;
        match self {
            Revenue
            | CostOfRevenue
            | GrossProfit
            | ResearchDevelopment
            | Sga
            | OperatingIncome
            | InterestExpense
            | PretaxIncome
            | IncomeTax
            | NetIncome
            | EpsDiluted
            | SharesDilutedWeighted
            | DepreciationAmortization
            | StockBasedCompensation => Statement::Income,
            Cash | ShortTermInvestments | Receivables | Inventory | CurrentAssets | TotalAssets
            | Goodwill | Intangibles | CurrentLiabilities | ShortTermDebt | LongTermDebt
            | TotalLiabilities | TotalEquity | SharesOutstanding => Statement::Balance,
            Cfo | Capex | DividendsPaid | Buybacks | Acquisitions => Statement::CashFlow,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn as_str_matches_serde_name() {
        for item in LineItem::ALL {
            let json = serde_json::to_string(item).expect("serialize");
            assert_eq!(json, format!("\"{}\"", item.as_str()));
            assert_eq!(LineItem::from_name(item.as_str()), Some(*item));
        }
    }
}
