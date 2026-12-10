// SPDX-License-Identifier: GPL-3.0-or-later
//! Lender-oriented metrics of the cash flow and the debt sizing helper.
//!
//! CFADS (cash flow available for debt service) of a year is the owner's cash
//! flow before the loan payments (savings, export revenue, incentives minus
//! operation, replacements, follow-up investments and income tax). DSCR is
//! CFADS divided by that year's debt service. LLCR is the present value of
//! CFADS over the remaining loan life divided by the debt at commissioning,
//! PLCR the same over the whole analysis period; both discount at the
//! principal-weighted loan interest rate.
use super::{Year, Bill, ConsumerBill, Plant, PhaseBills, Tariff, Economics, cash_flow_phased};
use serde::{Deserialize, Serialize};
use solarcraft_model::economics::LoanTerms;

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct DscrYear { pub year: u32, pub cfads: f64, pub debt_service: f64, pub dscr: f64 }

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct Bankability {
    /// Nominal debt at commissioning (all loans).
    pub debt: f64,
    /// Principal-weighted loan interest rate used for LLCR and PLCR, %.
    pub discount_pct: f64,
    /// Years with debt service.
    pub dscr: Vec<DscrYear>,
    pub min_dscr: f64,
    pub avg_dscr: f64,
    pub llcr: f64,
    pub plcr: f64,
    pub loan_life_years: u32,
}

/// Metrics for `debt` repaid with the loans' schedule rows; `None` without debt service.
pub(super) fn compute(years: &[Year], debt: f64, rate_pct: f64) -> Option<Bankability> {
    if debt <= 0.0 { return None; }
    let rows: Vec<DscrYear> = years.iter().filter(|y| y.year >= 1 && y.loan > 1e-9)
        .map(|y| { let cfads = y.cash_flow + y.loan; DscrYear { year: y.year, cfads, debt_service: y.loan, dscr: cfads / y.loan } }).collect();
    if rows.is_empty() { return None; }
    let r = rate_pct / 100.0;
    let pv = |upto: u32| years.iter().filter(|y| (1..=upto).contains(&y.year)).map(|y| (y.cash_flow + y.loan) / (1.0 + r).powi(y.year as i32)).sum::<f64>();
    let life = rows.iter().map(|d| d.year).max().unwrap_or(0);
    let horizon = years.iter().map(|y| y.year).max().unwrap_or(0);
    Some(Bankability {
        debt, discount_pct: rate_pct,
        min_dscr: rows.iter().map(|d| d.dscr).fold(f64::INFINITY, f64::min),
        avg_dscr: rows.iter().map(|d| d.dscr).sum::<f64>() / rows.len() as f64,
        llcr: pv(life) / debt, plcr: pv(horizon) / debt, loan_life_years: life, dscr: rows,
    })
}

/// Result of `size_debt`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DebtSizing {
    pub target_dscr: f64,
    /// Largest nominal loan amount that keeps the minimum DSCR at or above the target.
    pub amount: f64,
    /// Share of the gross investment, %.
    pub gearing_pct: f64,
    /// The loan is limited by the gross investment, not by the target.
    pub capped_by_investment: bool,
    /// Even a vanishing loan misses the target (amount 0).
    pub infeasible: bool,
    pub bankability: Option<Bankability>,
    pub npv: f64,
    pub iterations: u32,
}

/// Everything needed to re-run the cash flow: the economics and tariff as run, the billed
/// results and the plant sizes.
#[derive(Clone)]
pub struct CashFlowInputs {
    pub(crate) tariff: Tariff,
    pub economics: Economics,
    pub(crate) plant: Plant,
    pub(crate) without: Bill,
    pub(crate) with: Bill,
    pub(crate) consumers: Vec<ConsumerBill>,
    pub(crate) later: Vec<PhaseBills>,
}

impl CashFlowInputs {
    /// Cash flow of the stored inputs with `economics` in place of their own.
    pub fn run(&self, economics: &Economics) -> super::Finance {
        cash_flow_phased(&self.tariff, economics, &self.plant, self.without.clone(), self.with.clone(), self.consumers.clone(), self.later.clone())
    }
}

/// Largest loan of the given terms (the `amount` field is ignored) whose minimum DSCR is at least
/// `target_dscr`, by 60 bisection steps on the amount between 0 and the gross investment. Existing
/// loans of the economics are replaced by the sized loan. The minimum DSCR falls as the amount
/// grows, so bisection is deterministic; `terms.repayment` may be any loan type.
pub fn size_debt(inputs: &CashFlowInputs, terms: &LoanTerms, target_dscr: f64) -> DebtSizing {
    let investment = inputs.economics.cost_fixed + inputs.economics.cost_per_kwp * inputs.plant.dc_kwp + inputs.economics.cost_per_battery_kwh * inputs.plant.battery_kwh;
    let with_amount = |amount: f64| {
        let loan = LoanTerms { amount, investment_share_pct: None, ..terms.clone() };
        let economics = Economics { loan: None, loans: vec![loan], ..inputs.economics.clone() };
        inputs.run(&economics)
    };
    let min_dscr = |f: &super::Finance| f.bankability.as_ref().map_or(f64::INFINITY, |b| b.min_dscr);
    let hi0 = investment.max(0.0);
    let mut iterations = 0;
    let (amount, capped, infeasible) = if hi0 <= 0.0 { (0.0, false, true) }
    else if min_dscr(&with_amount(hi0)) >= target_dscr { (hi0, true, false) }
    else if min_dscr(&with_amount(hi0 * 1e-9)) < target_dscr { (0.0, false, true) }
    else {
        let (mut lo, mut hi) = (0.0, hi0);
        for _ in 0..60 { iterations += 1; let mid = 0.5 * (lo + hi); if min_dscr(&with_amount(mid)) >= target_dscr { lo = mid } else { hi = mid } }
        (lo, false, false)
    };
    let result = with_amount(amount);
    DebtSizing { target_dscr, amount, gearing_pct: if investment > 0.0 { amount / investment * 100.0 } else { 0.0 }, capped_by_investment: capped, infeasible,
        bankability: result.bankability.clone(), npv: result.npv, iterations }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finance::{cash_flow, reconstruct};
    use solarcraft_model::economics::Repayment;
    use solarcraft_model::plant::Tariff;
    use solarcraft_model::Project;

    fn inputs() -> CashFlowInputs {
        let mut p = Project::new("p", "Debt", 4.0, -74.0);
        p.tariff = Tariff { import_escalation_pct: 0.0, export_escalation_pct: 0.0, ..Default::default() };
        p.economics = Economics { horizon_years: 10, degradation_pct_per_year: 0.0, discount_rate_pct: 5.0, cost_fixed: 2000.0, cost_per_kwp: 0.0, cost_per_battery_kwh: 0.0,
            om_pct_of_investment: 1.0, om_escalation_pct: 0.0, inverter_replacement_year: 0, inverter_replacement_cost: 1.0, battery_replacement_year: 0, ..Default::default() };
        let plant = Plant { dc_kwp: 1.0, ac_kw: 1.0, battery_kwh: 0.0, pv_ac_kwh: 1000.0 };
        let without = Bill { energy: 600.0, total: 600.0, import_kwh: 2000.0, ..Default::default() };
        let with = Bill { energy: 200.0, export_credit: 80.0, total: 120.0, import_kwh: 700.0, export_kwh: 1000.0, ..Default::default() };
        let f = cash_flow(&p.tariff, &p.economics, &plant, without, with);
        reconstruct(&p, &f, plant).unwrap()
    }
    fn terms(repayment: Repayment, rate_pct: f64) -> LoanTerms {
        LoanTerms { name: "bank".into(), repayment, amount: 0.0, investment_share_pct: None, rate_pct, years: 5, grace_years: 0, payout_pct: 100.0, payments_per_year: 1 }
    }

    #[test]
    fn debt_sizing_finds_the_largest_loan_that_meets_the_target_dscr() {
        let inputs = inputs();
        // CFADS = 400 + 80 - 20 = 460; an interest-free 5-year annuity pays amount / 5 → DSCR = 2300 / amount.
        let sized = size_debt(&inputs, &terms(Repayment::Annuity, 0.0), 1.5);
        assert!((sized.amount - 2300.0 / 1.5).abs() < 1e-6, "{}", sized.amount);
        assert!(!sized.capped_by_investment && !sized.infeasible);
        assert!((sized.bankability.as_ref().unwrap().min_dscr - 1.5).abs() < 1e-6);
        assert!((sized.gearing_pct - sized.amount / 20.0).abs() < 1e-9);
        // Deterministic.
        assert_eq!(size_debt(&inputs, &terms(Repayment::Annuity, 0.0), 1.5).amount, sized.amount);
        // A lax target is limited by the investment; an impossible one by the cash flow.
        let lax = size_debt(&inputs, &terms(Repayment::Annuity, 0.0), 1.0);
        assert!(lax.capped_by_investment && lax.amount == 2000.0);
        let none = size_debt(&inputs, &terms(Repayment::Annuity, 0.0), 1e12);
        assert!(none.infeasible && none.amount == 0.0 && none.bankability.is_none());
        // Bullet loans are limited by the final repayment: DSCR in year 5 = 460 / (amount * 1.1).
        let bullet = size_debt(&inputs, &terms(Repayment::Bullet, 10.0), 2.0);
        assert!((bullet.amount - 460.0 / 2.0 / 1.1).abs() < 1e-6, "{}", bullet.amount);
        // Higher interest, smaller loan.
        assert!(size_debt(&inputs, &terms(Repayment::Annuity, 8.0), 1.5).amount < sized.amount);
    }
}
