// SPDX-License-Identifier: GPL-3.0-or-later
//! Economics terms beyond the basic cost model: taxes and depreciation, a
//! list of loans, incentives over time, export-price changes, tariff phases
//! and hourly price series. Every section is optional on disk so older
//! project files load with unchanged results.
use crate::plant::{Loan, Tariff};
use crate::validate::Severity;
use crate::Project;
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------- taxes

/// Depreciation of the net investment over the analysis period (years 1..).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "method", rename_all = "snake_case")]
pub enum Depreciation {
    /// Equal annual amounts over `years`.
    StraightLine { years: u32 },
    /// Each year `rate_pct` of the remaining book value, until that falls below the
    /// straight-line amount of the original base; the remaining balance is then
    /// written off in equal installments over the years that are left of `years`.
    DecliningBalance { rate_pct: f64, years: u32 },
}

impl Default for Depreciation {
    fn default() -> Self { Depreciation::StraightLine { years: 20 } }
}

impl Depreciation {
    pub fn years(&self) -> u32 { match *self { Depreciation::StraightLine { years } | Depreciation::DecliningBalance { years, .. } => years } }

    /// Annual write-offs for years 1..=`years` of a depreciable `base`.
    pub fn schedule(&self, base: f64) -> Vec<f64> {
        let years = self.years().max(1);
        match *self {
            Depreciation::StraightLine { .. } => vec![base / f64::from(years); years as usize],
            Depreciation::DecliningBalance { rate_pct, .. } => {
                let floor = base / f64::from(years);
                let (mut book, mut linear_from) = (base, None::<(f64, u32)>);
                (1..=years).map(|y| {
                    let amount = match linear_from {
                        Some((start, from)) => start / f64::from(years - from + 1),
                        None => {
                            let declining = book * rate_pct / 100.0;
                            if declining.abs() >= floor.abs() { declining } else {
                                linear_from = Some((book, y));
                                book / f64::from(years - y + 1)
                            }
                        }
                    };
                    book -= amount;
                    amount
                }).collect()
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum TaxLosses {
    /// A negative taxable result earns a refund at the marginal rate (other taxable income exists).
    #[default]
    Offset,
    /// A negative result is carried forward against later positive results.
    CarryForward,
}

/// A second marginal rate that applies from a given year on.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct LaterTaxRate { pub from_year: u32, pub rate_pct: f64 }

/// Value-added tax and marginal income tax. Disabled by default.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Taxes {
    pub enabled: bool,
    /// VAT rate on investment, operation and replacements, %.
    #[serde(default)]
    pub vat_pct: f64,
    /// Business use: VAT paid is refunded and is not a cost.
    #[serde(default)]
    pub vat_recoverable: bool,
    /// The entered costs already include VAT (gross prices).
    #[serde(default)]
    pub costs_include_vat: bool,
    /// Marginal income-tax rate on each year's taxable result, %.
    #[serde(default)]
    pub income_tax_pct: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub later_rate: Option<LaterTaxRate>,
    #[serde(default)]
    pub losses: TaxLosses,
    #[serde(default)]
    pub depreciation: Depreciation,
}

impl Taxes {
    pub fn is_default(&self) -> bool { *self == Taxes::default() }
    pub fn rate_pct(&self, year: u32) -> f64 {
        self.later_rate.filter(|later| later.from_year > 0 && year >= later.from_year).map_or(self.income_tax_pct, |later| later.rate_pct)
    }
}

// ---------------------------------------------------------------- loans

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Repayment {
    /// Constant payment (interest plus principal).
    #[default]
    Annuity,
    /// Equal principal installments; interest on the falling balance.
    EqualPrincipal,
    /// Interest only, the whole principal falls due at the end of the term.
    Bullet,
    /// Sculpted: each year's debt service is the year's CFADS (owner's operating cash flow before
    /// income tax and debt service) divided by `target_dscr`; the principal is what remains after
    /// interest. A nominal amount of zero sizes the loan to the debt the CFADS can carry over the
    /// repayment years. Annual payments; the last year repays any remaining balance.
    Sculpted { target_dscr: f64 },
}

fn full_payout() -> f64 { 100.0 }
fn annual() -> u32 { 1 }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LoanTerms {
    pub name: String,
    #[serde(default)]
    pub repayment: Repayment,
    /// Nominal principal; ignored when `investment_share_pct` is set.
    #[serde(default)]
    pub amount: f64,
    /// Principal as a share of the gross investment, %.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub investment_share_pct: Option<f64>,
    pub rate_pct: f64,
    /// Total term in years, including grace years.
    pub years: u32,
    /// Initial years with interest only.
    #[serde(default)]
    pub grace_years: u32,
    /// Share of the nominal principal that is paid out, %; the rest is withheld and booked as year-0 interest.
    #[serde(default = "full_payout")]
    pub payout_pct: f64,
    /// 1, 2, 4 or 12 payments per year.
    #[serde(default = "annual")]
    pub payments_per_year: u32,
}

impl From<&Loan> for LoanTerms {
    fn from(l: &Loan) -> Self {
        LoanTerms { name: "Loan".into(), repayment: Repayment::Annuity, amount: l.amount, investment_share_pct: None, rate_pct: l.rate_pct,
                    years: l.years, grace_years: 0, payout_pct: 100.0, payments_per_year: 1 }
    }
}

impl LoanTerms {
    pub fn valid(&self) -> bool {
        let ok = |v: f64, lo: f64, hi: f64| v.is_finite() && (lo..=hi).contains(&v);
        ok(self.amount, 0.0, 1e12) && ok(self.rate_pct, -50.0, 100.0) && ok(self.payout_pct, 0.0, 100.0)
            && self.investment_share_pct.is_none_or(|s| ok(s, 0.0, 1000.0))
            && (1..=100).contains(&self.years) && self.grace_years < self.years
            && matches!(self.payments_per_year, 1 | 2 | 4 | 12)
            && match self.repayment { Repayment::Sculpted { target_dscr } => target_dscr.is_finite() && (0.5..=100.0).contains(&target_dscr), _ => true }
    }
}

// ---------------------------------------------------------------- incentives

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Incentive {
    /// One-off payment in `year` (0 = at commissioning). A non-taxable grant at year 0 reduces the depreciable base.
    InvestmentGrant { name: String, amount: f64, year: u32, #[serde(default)] taxable: bool },
    /// Payment per kWh of PV production in years `from_year..=to_year` (taxable revenue).
    ProductionBonus { name: String, price_per_kwh: f64, from_year: u32, to_year: u32, #[serde(default)] escalation_pct: f64 },
}

impl Incentive {
    pub fn valid(&self) -> bool {
        match self {
            Incentive::InvestmentGrant { amount, .. } => amount.is_finite() && (0.0..=1e12).contains(amount),
            Incentive::ProductionBonus { price_per_kwh, from_year, to_year, escalation_pct, .. } =>
                price_per_kwh.is_finite() && (0.0..=1e6).contains(price_per_kwh) && (1..=*to_year).contains(from_year)
                    && escalation_pct.is_finite() && (-99.0..=100.0).contains(escalation_pct),
        }
    }
}

// ---------------------------------------------------------------- follow-up investments and component O&M

/// A dated investment or replacement. `amount` is stated in today's money and escalates
/// from year 0 to `year`. With a `life_years`, the share of life left at the end of the
/// analysis period is credited in the last year (straight-line residual value).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FollowUpInvestment {
    pub name: String,
    /// Project year of the payment, 1..=horizon.
    pub year: u32,
    pub amount: f64,
    #[serde(default)]
    pub escalation_pct: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub life_years: Option<u32>,
}

impl FollowUpInvestment {
    pub fn valid(&self) -> bool {
        self.year >= 1 && self.amount.is_finite() && (-1e12..=1e12).contains(&self.amount)
            && self.escalation_pct.is_finite() && (-99.0..=100.0).contains(&self.escalation_pct)
            && self.life_years.is_none_or(|l| (1..=200).contains(&l))
    }
    /// Escalated payment in its year.
    pub fn cost(&self) -> f64 { self.amount * (1.0 + self.escalation_pct / 100.0).powi(self.year as i32) }
    /// Share of the payment still unused at the end of year `horizon`, credited as residual value.
    pub fn residual_share(&self, horizon: u32) -> f64 {
        match self.life_years { Some(life) if self.year + life > horizon => f64::from(self.year + life - horizon).min(f64::from(life)) / f64::from(life), _ => 0.0 }
    }
}

/// Annual operation and maintenance by component (currency per year), escalating from year 1 at its own rate.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
pub struct ComponentOm {
    #[serde(default)]
    pub per_kwp: f64,
    #[serde(default)]
    pub per_battery_kwh: f64,
    #[serde(default)]
    pub fixed: f64,
    #[serde(default)]
    pub escalation_pct: f64,
}

impl ComponentOm {
    pub fn is_default(&self) -> bool { *self == ComponentOm::default() }
    pub fn valid(&self) -> bool {
        [self.per_kwp, self.per_battery_kwh, self.fixed].iter().all(|v| v.is_finite() && (0.0..=1e9).contains(v))
            && self.escalation_pct.is_finite() && (-99.0..=100.0).contains(&self.escalation_pct)
    }
    /// Cost in project year `year` (1 = first year, nominal amounts).
    pub fn cost(&self, year: u32, dc_kwp: f64, battery_kwh: f64) -> f64 {
        (self.per_kwp * dc_kwp + self.per_battery_kwh * battery_kwh + self.fixed) * (1.0 + self.escalation_pct / 100.0).powi(year as i32 - 1)
    }
}

// ---------------------------------------------------------------- tariff rules over time

/// From the year after `after_year` the fixed export price is `price` (for example when a
/// guaranteed feed-in term ends and the market value applies). It grows with
/// `escalation_pct` per year counted from the first year of the new price.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct ExportPriceChange {
    pub after_year: u32,
    pub price: f64,
    #[serde(default)]
    pub escalation_pct: f64,
}

/// A complete replacement tariff valid from `from_year` (2 or later). Its prices are stated for
/// that first year and escalate with the phase tariff's own escalation rates from there.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TariffPhase {
    pub from_year: u32,
    pub tariff: Box<Tariff>,
}

// ---------------------------------------------------------------- hourly prices

/// An hourly price series (currency per kWh, 8760 values in local standard time) stored as a project blob.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PriceSeriesRef { pub blob: String, pub name: String, pub values: usize }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct DynamicPrices {
    /// Replaces the import price of every hour (time-of-use and zone prices are ignored).
    #[serde(default)]
    pub import: Option<PriceSeriesRef>,
    /// Replaces the fixed export price per hour; negative values make export cost money.
    #[serde(default)]
    pub export: Option<PriceSeriesRef>,
}

/// Loaded hourly prices used while billing (not stored in the project).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SpotSeries { pub import: Option<Vec<f64>>, pub export: Option<Vec<f64>> }

// ---------------------------------------------------------------- validation

pub(crate) fn validate(p: &Project, push: &mut dyn FnMut(&'static str, Severity, String, String)) {
    let ec = &p.economics;
    let t = &p.tariff;
    let rate = |v: f64| v.is_finite() && (0.0..=100.0).contains(&v);
    if ec.tax.enabled {
        let tax = &ec.tax;
        let years = tax.depreciation.years();
        let bad_depreciation = !(1..=100).contains(&years) || match tax.depreciation {
            Depreciation::DecliningBalance { rate_pct, .. } => !rate(rate_pct) || rate_pct == 0.0,
            Depreciation::StraightLine { .. } => false,
        };
        if !rate(tax.vat_pct) || !rate(tax.income_tax_pct) || tax.later_rate.is_some_and(|l| !rate(l.rate_pct)) || bad_depreciation {
            push("ECON_TAX", Severity::Error, "/economics/tax".into(), "Use VAT and income-tax rates between 0 and 100 % and a depreciation period of 1–100 years (declining balance needs a rate above 0).".into());
        }
    }
    for (i, loan) in ec.loans.iter().enumerate() {
        if !loan.valid() {
            push("ECON_LOAN", Severity::Error, format!("/economics/loans/{i}"), "Check the loan amount, rate, term (grace years must be shorter), payout share and payments per year (1, 2, 4 or 12).".into());
        }
    }
    for (i, incentive) in ec.incentives.iter().enumerate() {
        if !incentive.valid() {
            push("ECON_INCENTIVE", Severity::Error, format!("/economics/incentives/{i}"), "Check the incentive amount or price, and that the bonus years lie within 1..to_year.".into());
        }
    }
    for (i, f) in ec.follow_ups.iter().enumerate() {
        if !f.valid() || f.year > ec.horizon_years {
            push("ECON_FOLLOW_UP", Severity::Error, format!("/economics/follow_ups/{i}"), "Follow-up investments need a year within the analysis period, a finite amount, escalation within -99..100 % and a life of 1-200 years.".into());
        }
    }
    if !ec.component_om.valid() {
        push("ECON_COMPONENT_OM", Severity::Error, "/economics/component_om".into(), "Component O&M needs nonnegative amounts and an escalation within -99..100 %.".into());
    }
    if let Some(h) = &t.holidays {
        if !h.valid() { push("TARIFF_HOLIDAYS", Severity::Error, "/tariff/holidays".into(), "Holiday dates must be real dates of the 365-day reference year (no 29 February).".into()); }
    }
    if let Some(c) = &t.capacity {
        if !c.valid() { push("TARIFF_CAPACITY", Severity::Error, "/tariff/capacity".into(), "Capacity prices and the contracted capacity must be nonnegative; a ratchet needs 0-100 % over 1-12 months.".into()); }
    }
    if ec.loan.is_some() && !ec.loans.is_empty() {
        push("ECON_LOAN_DUPLICATE", Severity::Info, "/economics/loan".into(), "The single legacy loan is financed in addition to the loans list.".into());
    }
    if t.export_changes.iter().any(|c| !c.price.is_finite() || !(-1e6..=1e6).contains(&c.price) || !c.escalation_pct.is_finite() || !(-99.0..=100.0).contains(&c.escalation_pct))
        || t.export_changes.windows(2).any(|w| w[0].after_year >= w[1].after_year) {
        push("TARIFF_EXPORT_CHANGES", Severity::Error, "/tariff/export_changes".into(), "Export price changes need finite prices and strictly increasing years.".into());
    }
    if !t.export_changes.is_empty() && !matches!(t.export, crate::plant::ExportCompensation::Fixed { .. }) {
        push("TARIFF_EXPORT_CHANGES_IGNORED", Severity::Warning, "/tariff/export_changes".into(), "Export price changes only apply to a fixed export price and are ignored for this export compensation.".into());
    }
    let mut last = 1;
    for (i, phase) in t.phases.iter().enumerate() {
        if phase.from_year <= last || !phase.tariff.phases.is_empty() || phase.tariff.dynamic.is_some() {
            push("TARIFF_PHASES", Severity::Error, format!("/tariff/phases/{i}"), "Tariff phases need strictly increasing start years from year 2, no nested phases and no hourly price series.".into());
        }
        last = phase.from_year;
    }
    if let Some(d) = &t.dynamic {
        if d.import.as_ref().into_iter().chain(&d.export).any(|s| s.values != 8760) {
            push("TARIFF_DYNAMIC", Severity::Error, "/tariff/dynamic".into(), "Hourly price series need exactly 8760 values.".into());
        }
        if d.export.is_some() && !matches!(t.export, crate::plant::ExportCompensation::Fixed { .. }) {
            push("TARIFF_DYNAMIC_EXPORT_IGNORED", Severity::Warning, "/tariff/dynamic/export".into(), "Hourly export prices only apply to a fixed export price and are ignored for this export compensation.".into());
        }
    }
    if t.demand_minimum.is_some() && matches!(t.export, crate::plant::ExportCompensation::NetMetering { .. }) {
        push("TARIFF_MINIMUM_IGNORED", Severity::Warning, "/tariff/demand_minimum".into(),
            "The ordinary annual minimum charge is not applied with net metering; set the minimum in the net-metering terms instead.".into());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plant::{DemandMinimum, ExportCompensation};

    fn codes(p: &Project) -> Vec<&'static str> { crate::validate::validate_active(p).into_iter().map(|i| i.code).collect() }

    #[test]
    fn declining_balance_switches_to_straight_line_on_the_remaining_balance() {
        let schedule = Depreciation::DecliningBalance { rate_pct: 40.0, years: 5 }.schedule(1000.0);
        // 40 % of the book value (400, 240) while it exceeds 1000 / 5 = 200, then equal installments of the rest.
        let expected = [400.0, 240.0, 120.0, 120.0, 120.0];
        assert_eq!(schedule.len(), 5);
        for (got, want) in schedule.iter().zip(expected) { assert!((got - want).abs() < 1e-9, "{schedule:?}"); }
        assert!((schedule.iter().sum::<f64>() - 1000.0).abs() < 1e-9);
        assert_eq!(Depreciation::StraightLine { years: 4 }.schedule(100.0), vec![25.0; 4]);
    }

    #[test]
    fn net_metering_with_an_ordinary_minimum_warns() {
        let mut p = Project::new("p", "Economics", 4.7, -74.0);
        p.tariff.demand_minimum = Some(DemandMinimum { annual_charge: 50.0, shared_contract: None });
        assert!(!codes(&p).contains(&"TARIFF_MINIMUM_IGNORED"));
        p.tariff.export = ExportCompensation::NetMetering { surplus_price: 0.0 };
        let issue = crate::validate::validate_active(&p).into_iter().find(|i| i.code == "TARIFF_MINIMUM_IGNORED").unwrap();
        assert_eq!(issue.severity, Severity::Warning);
        assert_eq!(issue.pointer, "/tariff/demand_minimum");
    }

    #[test]
    fn invalid_terms_are_rejected_and_old_files_load() {
        let mut p = Project::new("p", "Economics", 4.7, -74.0);
        let json = serde_json::to_value(&p).unwrap();
        assert!(json["economics"].get("tax").is_none() && json["economics"].get("loans").is_none());
        assert!(json["tariff"].get("phases").is_none() && json["tariff"].get("dynamic").is_none());
        p.economics.loans.push(LoanTerms { grace_years: 5, years: 5, ..LoanTerms::from(&Loan { amount: 1.0, rate_pct: 1.0, years: 5 }) });
        p.economics.tax = Taxes { enabled: true, vat_pct: 120.0, ..Default::default() };
        p.economics.incentives.push(Incentive::ProductionBonus { name: "b".into(), price_per_kwh: 0.1, from_year: 5, to_year: 2, escalation_pct: 0.0 });
        let found = codes(&p);
        for code in ["ECON_LOAN", "ECON_TAX", "ECON_INCENTIVE"] { assert!(found.contains(&code), "{code} in {found:?}"); }
    }

    #[test]
    fn a_tariff_phase_cannot_carry_hourly_prices_or_nested_phases() {
        let mut p = Project::new("p", "Phases", 4.7, -74.0);
        let phase = |tariff: Tariff| TariffPhase { from_year: 5, tariff: Box::new(tariff) };
        p.tariff.phases.push(phase(Tariff::default()));
        assert!(!codes(&p).contains(&"TARIFF_PHASES"));
        p.tariff.phases[0] = phase(Tariff { dynamic: Some(DynamicPrices::default()), ..Default::default() });
        assert!(codes(&p).contains(&"TARIFF_PHASES"));
        p.tariff.phases[0] = phase(Tariff { phases: vec![phase(Tariff::default())], ..Default::default() });
        assert!(codes(&p).contains(&"TARIFF_PHASES"));
    }
}
