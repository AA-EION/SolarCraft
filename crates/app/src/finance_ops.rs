// SPDX-License-Identifier: GPL-3.0-or-later
//! Sensitivity analysis and debt sizing on the stored cash flow of the latest simulation.
use crate::{current_results, e, open, AppError, Result};
use serde_json::Value;
use solarcraft_engine::finance::{self, CashFlowInputs, Plant, SensitivitySpec};
use solarcraft_model::economics::{LoanTerms, Repayment};
use std::path::Path;

fn bad(m: impl std::fmt::Display) -> AppError { e("INVALID_ARGUMENT", m) }

fn inputs(path: &Path) -> Result<(CashFlowInputs, String)> {
    let (s, p) = open(path)?;
    let r = current_results(&s, &p)?.ok_or_else(|| e("NO_RESULTS", "No results yet; run the simulation first."))?;
    let f = r.finance.as_ref().ok_or_else(|| e("NO_FINANCE", "The simulation has no grid-tariff cash flow (off-grid systems have none)."))?;
    let battery_kwh = p.storage_banks().filter_map(|b| p.library.battery(&b.battery_id).map(|x| x.capacity_kwh * f64::from(b.units))).sum();
    let plant = Plant { dc_kwp: r.annual.dc_kwp, ac_kw: r.annual.ac_kw, battery_kwh, pv_ac_kwh: r.balance.pv_generation_kwh };
    Ok((finance::reconstruct(&p, f, plant).map_err(|m| e("SENSITIVITY_STALE", m))?, f.currency.clone()))
}

/// One-at-a-time sensitivity. Parameters: `variables?` (investment, electricity_price, feed_in_price,
/// yield, interest_rate, escalation, om, discount_rate; default all), `steps?` (percent, or
/// percentage points for rates; default -20, -10, 10, 20) and `resimulate?` (default false: the
/// yield curve then re-runs the simulation with the irradiance scaled by each step instead of
/// scaling the stored bills; results are not stored).
pub fn sensitivity(path: &Path, params: &Value, progress: &mut dyn FnMut(f64) -> bool) -> Result<Value> {
    let mut spec = SensitivitySpec::default();
    if let Some(v) = params.get("variables").filter(|v| !v.is_null()) { spec.variables = serde_json::from_value(v.clone()).map_err(|x| bad(format!("variables: {x}")))?; }
    if let Some(v) = params.get("steps").filter(|v| !v.is_null()) { spec.steps = serde_json::from_value(v.clone()).map_err(|x| bad(format!("steps: {x}")))?; }
    if spec.steps.len() > 40 || spec.steps.iter().any(|s| !s.is_finite() || *s <= -100.0) { return Err(bad("steps must be at most 40 finite values above -100")); }
    let resimulate = params.get("resimulate").and_then(Value::as_bool).unwrap_or(false);
    let (i, currency) = inputs(path)?;
    let mut result = finance::sensitivity(&i, &currency, &spec);
    if resimulate && spec.variables.contains(&finance::Variable::Yield) {
        let (s, p) = open(path)?;
        let (weather, hash) = crate::load_weather(&s, &p)?;
        let series = crate::plant_ops::load_series(&s, &solarcraft_model::workflow::Workflow::active(&p))?;
        let prices = crate::plant_ops::load_prices(&s, &p)?;
        let mut steps: Vec<f64> = spec.steps.iter().copied().filter(|s| *s != 0.0).collect();
        steps.sort_by(f64::total_cmp);
        steps.dedup();
        let mut runs = vec![];
        for (k, &step) in steps.iter().enumerate() {
            let mut scaled = weather.clone();
            let factor = 1.0 + step / 100.0;
            for h in &mut scaled.hours { h.ghi *= factor; h.dni *= factor; h.dhi *= factor; }
            let total = steps.len() as f64;
            let r = solarcraft_engine::simulate_with_prices(&p, &scaled, &hash, series.base.as_deref(), &series.islands, &series.consumers, prices.clone(),
                |f| progress((k as f64 + f) / total)).map_err(|x| if x.0 == "cancelled" { e("CANCELLED", x) } else { e("SIMULATION", x) })?;
            let f = r.finance.as_ref().ok_or_else(|| e("NO_FINANCE", "The re-simulated run has no grid-tariff cash flow."))?;
            runs.push((step, finance::SensitivityPoint::of(step, f)));
        }
        result.set_resimulated_yield(&runs);
    }
    serde_json::to_value(result).map_err(|x| e("RESULT_ENCODE", x))
}

/// Largest loan meeting a minimum DSCR. Parameters: `target_dscr`, `rate_pct`, `years`, and optional
/// `repayment` (annuity, equal_principal, bullet), `grace_years`, `payout_pct`, `payments_per_year`.
pub fn size_debt(path: &Path, params: &Value) -> Result<Value> {
    let num = |k: &str| params.get(k).and_then(Value::as_f64).ok_or_else(|| bad(format!("'{k}' must be a number")));
    let target = num("target_dscr")?;
    if !target.is_finite() || target <= 0.0 { return Err(bad("target_dscr must be positive")); }
    let repayment: Repayment = match params.get("repayment") { None | Some(Value::Null) => Repayment::Annuity, Some(v) => serde_json::from_value(v.clone()).map_err(|x| bad(format!("repayment: {x}")))? };
    let uint = |k: &str, d: u32| params.get(k).and_then(Value::as_u64).map_or(d, |v| v as u32);
    let terms = LoanTerms { name: "Sized loan".into(), repayment, amount: 0.0, investment_share_pct: None, rate_pct: num("rate_pct")?, years: uint("years", 0),
        grace_years: uint("grace_years", 0), payout_pct: params.get("payout_pct").and_then(Value::as_f64).unwrap_or(100.0), payments_per_year: uint("payments_per_year", 1) };
    if !terms.valid() { return Err(bad("Check the rate, term (grace years must be shorter), payout share and payments per year (1, 2, 4 or 12).")); }
    let (i, _) = inputs(path)?;
    serde_json::to_value(finance::size_debt(&i, &terms, target)).map_err(|x| e("RESULT_ENCODE", x))
}
