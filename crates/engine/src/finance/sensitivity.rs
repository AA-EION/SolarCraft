// SPDX-License-Identifier: GPL-3.0-or-later
//! One-at-a-time sensitivity of the cash flow (tornado data).
//!
//! The simulation is not repeated. The stored annual bills and plant sizes of a
//! result are changed and `cash_flow_phased` runs again:
//! - electricity price: energy, demand and (net metering) credit amounts of every bill scale;
//! - feed-in price: export credits (fixed export compensation) and later export prices scale;
//! - yield: the plant's contribution scales proportionally. The with-plant bill moves from the
//!   without-plant bill by `1 + x` times its first-year difference, exports and PV energy
//!   scale with `1 + x`. The self-consumption share is held constant, exactly as the cash flow
//!   already does for degradation, so large yield changes overstate the savings of surplus hours;
//! - investment, O&M, interest rate (percentage points on every loan), escalation (percentage
//!   points on the import and export price escalation) and discount rate work on the inputs.
//!   Variables without effect on the project (for example the interest rate without loans) give a flat curve.
use super::{bankability::CashFlowInputs, Bill, Finance, Plant, PhaseBills};
use serde::{Deserialize, Serialize};
use solarcraft_model::plant::ExportCompensation;
use solarcraft_model::Project;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Variable { Investment, ElectricityPrice, FeedInPrice, Yield, InterestRate, Escalation, Om, DiscountRate }

impl Variable {
    pub const ALL: [Variable; 8] = [Variable::Investment, Variable::ElectricityPrice, Variable::FeedInPrice, Variable::Yield,
        Variable::InterestRate, Variable::Escalation, Variable::Om, Variable::DiscountRate];
    /// Steps are percent changes of the input, or percentage points for rates.
    pub fn unit(self) -> &'static str { match self { Variable::InterestRate | Variable::Escalation | Variable::DiscountRate => "pp", _ => "pct" } }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SensitivitySpec {
    #[serde(default = "all_variables")]
    pub variables: Vec<Variable>,
    /// Step sizes (percent, or percentage points for rates), for example -20, -10, 10, 20; zero is the base case.
    #[serde(default = "default_steps")]
    pub steps: Vec<f64>,
}
fn all_variables() -> Vec<Variable> { Variable::ALL.to_vec() }
fn default_steps() -> Vec<f64> { vec![-20.0, -10.0, 10.0, 20.0] }
impl Default for SensitivitySpec { fn default() -> Self { SensitivitySpec { variables: all_variables(), steps: default_steps() } } }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SensitivityPoint {
    pub step: f64,
    pub npv: f64,
    pub irr_pct: Option<f64>,
    pub payback_years: Option<f64>,
    pub lcoe_per_kwh: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SensitivityCurve {
    pub variable: Variable,
    pub unit: String,
    pub points: Vec<SensitivityPoint>,
    pub npv_low: f64,
    pub npv_high: f64,
    /// `npv_high - npv_low`, the bar length of a tornado chart.
    pub npv_swing: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Sensitivity {
    pub currency: String,
    pub base: SensitivityPoint,
    /// Sorted by decreasing NPV swing.
    pub curves: Vec<SensitivityCurve>,
    pub notes: Vec<String>,
}

impl SensitivityPoint {
    /// The point of a cash flow computed for `step`.
    pub fn of(step: f64, f: &Finance) -> Self { point(step, f) }
}

fn point(step: f64, f: &Finance) -> SensitivityPoint { SensitivityPoint { step, npv: f.npv, irr_pct: f.irr_pct, payback_years: f.payback_years, lcoe_per_kwh: f.lcoe_per_kwh } }

fn retotal(b: &mut Bill) { b.total = b.energy + b.demand + b.fixed + b.minimum_charge + b.capacity - b.export_credit; }

/// Apply `f(without, with)` to every pair of bills of the inputs.
fn each_pair(i: &mut CashFlowInputs, f: &mut dyn FnMut(&mut Bill, &mut Bill)) {
    f(&mut i.without, &mut i.with);
    for c in &mut i.consumers { f(&mut c.bill_without, &mut c.bill_with); }
    for p in &mut i.later {
        f(&mut p.without, &mut p.with);
        for c in &mut p.consumers { f(&mut c.bill_without, &mut c.bill_with); }
    }
}

fn scale_price(b: &mut Bill, k: f64, credit: bool) {
    b.energy *= k; b.demand *= k;
    if credit { b.export_credit *= k; }
    if let Some(m) = &mut b.metering { if let Some(months) = &mut m.monthly_flat_cost { for x in months.iter_mut() { *x *= k; } } }
    retotal(b);
}

fn apply(base: &CashFlowInputs, v: Variable, step: f64) -> CashFlowInputs {
    let mut i = base.clone();
    let k = 1.0 + step / 100.0;
    let ec = &mut i.economics;
    match v {
        Variable::Investment => { ec.cost_fixed *= k; ec.cost_per_kwp *= k; ec.cost_per_battery_kwh *= k; }
        Variable::Om => { ec.om_pct_of_investment *= k; ec.component_om.per_kwp *= k; ec.component_om.per_battery_kwh *= k; ec.component_om.fixed *= k; }
        Variable::InterestRate => {
            if let Some(l) = &mut ec.loan { l.rate_pct += step; }
            for l in &mut ec.loans { l.rate_pct += step; }
        }
        Variable::DiscountRate => ec.discount_rate_pct += step,
        Variable::Escalation => {
            i.tariff.import_escalation_pct += step; i.tariff.export_escalation_pct += step;
            for p in &mut i.later { p.tariff.import_escalation_pct += step; p.tariff.export_escalation_pct += step; }
        }
        Variable::ElectricityPrice => {
            let net = |t: &solarcraft_model::plant::Tariff| matches!(t.export, ExportCompensation::NetMetering { .. });
            let (site_net, phase_net): (bool, Vec<bool>) = (net(&i.tariff), i.later.iter().map(|p| net(&p.tariff)).collect());
            scale_price(&mut i.without, k, site_net); scale_price(&mut i.with, k, site_net);
            for c in &mut i.consumers { scale_price(&mut c.bill_without, k, site_net); scale_price(&mut c.bill_with, k, site_net); }
            for (p, net) in i.later.iter_mut().zip(phase_net) {
                scale_price(&mut p.without, k, net); scale_price(&mut p.with, k, net);
                for c in &mut p.consumers { scale_price(&mut c.bill_without, k, net); scale_price(&mut c.bill_with, k, net); }
            }
        }
        Variable::FeedInPrice => {
            let fixed = |t: &solarcraft_model::plant::Tariff| matches!(t.export, ExportCompensation::Fixed { .. });
            let (site_fixed, phase_fixed): (bool, Vec<bool>) = (fixed(&i.tariff), i.later.iter().map(|p| fixed(&p.tariff)).collect());
            let scale = |b: &mut Bill, on: bool| if on { b.export_credit *= k; retotal(b); };
            scale(&mut i.with, site_fixed);
            for c in &mut i.consumers { scale(&mut c.bill_with, site_fixed); }
            for c in &mut i.tariff.export_changes { c.price *= k; }
            for (p, on) in i.later.iter_mut().zip(phase_fixed) {
                scale(&mut p.with, on);
                for c in &mut p.consumers { scale(&mut c.bill_with, on); }
                for c in &mut p.tariff.export_changes { c.price *= k; }
            }
        }
        Variable::Yield => {
            i.plant.pv_ac_kwh *= k;
            each_pair(&mut i, &mut |without, with| {
                let mix = |without: f64, with: f64| without - k * (without - with);
                with.energy = mix(without.energy, with.energy);
                with.demand = mix(without.demand, with.demand);
                with.minimum_charge = mix(without.minimum_charge, with.minimum_charge);
                with.capacity = mix(without.capacity, with.capacity);
                with.import_kwh = mix(without.import_kwh, with.import_kwh);
                with.export_credit *= k; with.export_kwh *= k;
                retotal(with);
            });
        }
    }
    i
}

/// Rebuild the cash-flow inputs of a stored result. Fails when the rebuilt base case does not
/// reproduce the stored net present value (for example for tariff phases with separate meters).
pub fn reconstruct(p: &Project, f: &Finance, plant: Plant) -> Result<CashFlowInputs, String> {
    let mut tariff = p.tariff.clone();
    tariff.phases.clear(); tariff.spot = None;
    let mut later = vec![];
    for phase in p.tariff.phases.iter().filter(|ph| ph.from_year > 1) {
        let Some(r) = f.phases.iter().find(|r| r.from_year == phase.from_year) else { return Err("tariff phases changed since the simulation; run it again".into()) };
        let mut t = (*phase.tariff).clone();
        t.phases.clear(); t.spot = None;
        later.push(PhaseBills { from_year: phase.from_year, tariff: t, without: r.bill_without.clone(), with: r.bill_with.clone(), consumers: vec![] });
    }
    let inputs = CashFlowInputs { tariff, economics: p.economics.clone(), plant, without: f.bill_without.clone(), with: f.bill_with.clone(), consumers: f.consumers.clone(), later };
    let again = inputs.run(&inputs.economics);
    if (again.npv - f.npv).abs() > 1e-6 * f.npv.abs().max(1.0) {
        return Err("the stored simulation results no longer match the economics; run the simulation again".into());
    }
    Ok(inputs)
}

impl Sensitivity {
    /// Replace the yield curve by points from full re-simulations (`resimulate: true`): each
    /// `(step, finance)` is the cash flow of a run with the yield changed by `step` percent.
    /// The base point is kept at step zero.
    pub fn set_resimulated_yield(&mut self, runs: &[(f64, SensitivityPoint)]) {
        self.curves.retain(|c| c.variable != Variable::Yield);
        let mut points: Vec<SensitivityPoint> = runs.iter().filter(|(s, _)| *s != 0.0).map(|(_, p)| p.clone()).collect();
        points.push(self.base.clone());
        points.sort_by(|a, b| a.step.total_cmp(&b.step));
        let (low, high) = points.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), p| (l.min(p.npv), h.max(p.npv)));
        self.curves.push(SensitivityCurve { variable: Variable::Yield, unit: Variable::Yield.unit().into(), npv_low: low, npv_high: high, npv_swing: high - low, points });
        self.curves.sort_by(|a, b| b.npv_swing.total_cmp(&a.npv_swing));
        self.notes.push("The yield curve re-runs the simulation with the irradiance scaled by the step, so dispatch, clipping, battery use and self-consumption respond; the other curves rescale the stored bills.".into());
    }
}

/// Sensitivity curves of the stored cash flow.
pub fn sensitivity(inputs: &CashFlowInputs, currency: &str, spec: &SensitivitySpec) -> Sensitivity {
    let base = inputs.run(&inputs.economics);
    let mut steps: Vec<f64> = spec.steps.iter().copied().filter(|s| s.is_finite() && *s > -100.0).collect();
    steps.sort_by(f64::total_cmp);
    steps.dedup();
    let mut curves: Vec<SensitivityCurve> = vec![];
    for &variable in &spec.variables {
        if curves.iter().any(|c| c.variable == variable) { continue; }
        let mut points: Vec<SensitivityPoint> = steps.iter().filter(|&&s| s != 0.0).map(|&s| {
            let changed = apply(inputs, variable, s);
            point(s, &changed.run(&changed.economics))
        }).collect();
        points.push(point(0.0, &base));
        points.sort_by(|a, b| a.step.total_cmp(&b.step));
        let (low, high) = points.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), p| (l.min(p.npv), h.max(p.npv)));
        curves.push(SensitivityCurve { variable, unit: variable.unit().into(), npv_low: low, npv_high: high, npv_swing: high - low, points });
    }
    curves.sort_by(|a, b| b.npv_swing.total_cmp(&a.npv_swing));
    let mut notes = vec!["The simulation is not repeated: stored annual bills are rescaled and the cash flow is recomputed. Yield changes scale the plant's bill reduction, exports and PV energy proportionally and keep the self-consumption share constant; rates change in percentage points.".to_string()];
    if inputs.economics.loan.is_none() && inputs.economics.loans.is_empty() { notes.push("The project has no loan, so the interest rate has no effect.".into()); }
    Sensitivity { currency: currency.into(), base: point(0.0, &base), curves, notes }
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::{cash_flow, Bill};
    use solarcraft_model::plant::{Economics, Loan, Tariff};

    fn project() -> Project {
        let mut p = Project::new("p", "Sensitivity", 4.0, -74.0);
        p.tariff = Tariff { import_escalation_pct: 0.0, export_escalation_pct: 0.0, ..Default::default() };
        p.economics = Economics { horizon_years: 10, degradation_pct_per_year: 0.0, discount_rate_pct: 5.0, cost_fixed: 2000.0, cost_per_kwp: 0.0, cost_per_battery_kwh: 0.0,
            om_pct_of_investment: 1.0, om_escalation_pct: 0.0, inverter_replacement_year: 0, inverter_replacement_cost: 1.0, battery_replacement_year: 0,
            loan: Some(Loan { amount: 1000.0, rate_pct: 5.0, years: 5 }), ..Default::default() };
        p
    }
    fn stored(p: &Project) -> (Finance, Plant) {
        let plant = Plant { dc_kwp: 1.0, ac_kw: 1.0, battery_kwh: 0.0, pv_ac_kwh: 1000.0 };
        let without = Bill { energy: 600.0, fixed: 50.0, total: 650.0, import_kwh: 2000.0, ..Default::default() };
        let with = Bill { energy: 200.0, fixed: 50.0, export_credit: 80.0, total: 170.0, import_kwh: 700.0, export_kwh: 1000.0, ..Default::default() };
        (cash_flow(&p.tariff, &p.economics, &plant, without, with), plant)
    }

    #[test]
    fn price_sensitivity_matches_a_finite_difference_and_the_base_case_is_unchanged() {
        let p = project();
        let (f, plant) = stored(&p);
        let inputs = reconstruct(&p, &f, plant).unwrap();
        let s = sensitivity(&inputs, "EUR", &SensitivitySpec { variables: vec![Variable::ElectricityPrice, Variable::FeedInPrice, Variable::Yield], steps: vec![-10.0, 10.0, 0.0] });
        assert_eq!(s.base.npv, f.npv);
        let curve = |v| s.curves.iter().find(|c| c.variable == v).unwrap();
        let npv_at = |v, step: f64| curve(v).points.iter().find(|q| q.step == step).unwrap().npv;
        // Annual savings change by 10 % of the energy bill difference (400): 40 a year, discounted at 5 % over 10 years.
        let annuity: f64 = (1..=10).map(|y| 1.05_f64.powi(-y)).sum();
        assert!((npv_at(Variable::ElectricityPrice, 10.0) - f.npv - 40.0 * annuity).abs() < 1e-6);
        assert!((f.npv - npv_at(Variable::ElectricityPrice, -10.0) - 40.0 * annuity).abs() < 1e-6);
        // Export credit 80 → 8 per 10 %.
        assert!((npv_at(Variable::FeedInPrice, 10.0) - f.npv - 8.0 * annuity).abs() < 1e-6);
        // Yield +10 %: savings 400 → 440 and export 80 → 88: 48 a year.
        assert!((npv_at(Variable::Yield, 10.0) - f.npv - 48.0 * annuity).abs() < 1e-6);
        // Curves are ordered by swing; the points are ordered by step.
        assert!(s.curves.windows(2).all(|w| w[0].npv_swing >= w[1].npv_swing));
        assert!(curve(Variable::Yield).points.windows(2).all(|w| w[0].step < w[1].step));
    }

    #[test]
    fn investment_om_and_rates_move_the_result_in_the_expected_direction() {
        let p = project();
        let (f, plant) = stored(&p);
        let inputs = reconstruct(&p, &f, plant).unwrap();
        let s = sensitivity(&inputs, "EUR", &SensitivitySpec { variables: vec![Variable::Investment, Variable::Om, Variable::InterestRate, Variable::DiscountRate, Variable::Escalation], steps: vec![-1.0, 1.0] });
        let npv = |v: Variable, step: f64| s.curves.iter().find(|c| c.variable == v).unwrap().points.iter().find(|q| q.step == step).unwrap().npv;
        assert!(npv(Variable::Investment, 1.0) < f.npv && npv(Variable::Investment, -1.0) > f.npv);
        assert!(npv(Variable::Om, 1.0) < f.npv);
        assert!(npv(Variable::InterestRate, 1.0) < f.npv);
        assert!(npv(Variable::DiscountRate, 1.0) < f.npv);
        assert!(npv(Variable::Escalation, 1.0) > f.npv);
        // Exactly 1 % of 2000 investment and 1 % of the 20 O&M.
        assert!((npv(Variable::Om, 1.0) - (f.npv - 0.01 * 20.0 * (1..=10).map(|y| 1.05_f64.powi(-y)).sum::<f64>())).abs() < 1e-6);
    }

    #[test]
    fn a_stale_result_is_rejected_and_without_loans_the_interest_rate_is_flat() {
        let mut p = project();
        let (f, plant) = stored(&p);
        p.economics.cost_fixed = 5000.0;
        assert!(reconstruct(&p, &f, plant).is_err());
        p.economics.cost_fixed = 2000.0;
        p.economics.loan = None;
        let plant = Plant { ..plant };
        let (f, _) = stored(&p);
        let inputs = reconstruct(&p, &f, plant).unwrap();
        let s = sensitivity(&inputs, "EUR", &SensitivitySpec { variables: vec![Variable::InterestRate], steps: vec![2.0] });
        assert_eq!(s.curves[0].npv_swing, 0.0);
        assert_eq!(s.notes.len(), 2);
    }
}
