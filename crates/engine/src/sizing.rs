// SPDX-License-Identifier: GPL-3.0-or-later
//! Off-grid sizing assistant: sweeps PV size, battery energy and (optionally) generator size of an
//! islanded project, simulates every candidate with the island dispatch and reports autonomy, loss
//! of load probability, generator runtime and lifetime cost. Deterministic: candidates are visited
//! in ascending order and ties are broken by that order.
use crate::{simulate_with_island_profiles, SimError};
use serde::{Deserialize, Serialize};
use solarcraft_model::demand::IslandPlan;
use solarcraft_model::workflow::SystemType;
use solarcraft_model::{DesignMode, Project};
use solarcraft_weather::Weather;

/// Candidate sizes. Every list is swept as a Cartesian product; an empty `generator_kva` keeps the
/// project's generator.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct OffgridSpec {
    /// Total PV size, kWp (scales the project's arrays proportionally).
    pub pv_kwp: Vec<f64>,
    /// Total battery energy, kWh (power ratings scale with the energy).
    pub battery_kwh: Vec<f64>,
    #[serde(default)]
    pub generator_kva: Vec<f64>,
    /// Largest acceptable loss of load probability (unserved energy / demand), e.g. 0.01.
    pub target_lolp: f64,
}

pub const MAX_CANDIDATES: usize = 400;

impl OffgridSpec {
    pub fn validate(&self) -> Result<(), String> {
        let sizes_ok = |v: &[f64]| v.iter().all(|x| x.is_finite() && *x > 0.0 && *x < 1e7);
        if self.pv_kwp.is_empty() || self.battery_kwh.is_empty() || !sizes_ok(&self.pv_kwp) || !sizes_ok(&self.battery_kwh) || !sizes_ok(&self.generator_kva) {
            return Err("Give at least one positive PV size (kWp) and battery size (kWh); generator sizes (kVA) must be positive.".into());
        }
        if !(0.0..=1.0).contains(&self.target_lolp) || !self.target_lolp.is_finite() {
            return Err("The target loss of load probability must be a fraction between 0 and 1.".into());
        }
        let total = self.pv_kwp.len() * self.battery_kwh.len() * self.generator_kva.len().max(1);
        if total > MAX_CANDIDATES { return Err(format!("{total} candidates exceed the limit of {MAX_CANDIDATES}; use fewer sizes.")); }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SizingCandidate {
    pub pv_kwp: f64,
    pub battery_kwh: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub generator_kva: Option<f64>,
    /// Share of hours in which the whole demand was served, %.
    pub autonomy_pct: f64,
    /// Unserved energy divided by demand.
    pub lolp: f64,
    pub unserved_kwh: f64,
    pub load_kwh: f64,
    pub generator_hours: u32,
    pub generator_kwh: f64,
    pub generator_fuel: f64,
    /// Investment and discounted lifetime cost from the off-grid economics.
    pub investment: f64,
    pub lifetime_cost: f64,
    pub cost_per_served_kwh: Option<f64>,
    pub meets_target: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OffgridSizing {
    pub target_lolp: f64,
    pub currency: String,
    /// All candidates in sweep order (PV, then battery, then generator, each ascending).
    pub candidates: Vec<SizingCandidate>,
    /// Smallest candidate (lowest investment, ties in sweep order) that meets the target.
    pub recommended: Option<usize>,
    /// Candidate with the lowest discounted lifetime cost among those meeting the target.
    pub cheapest_lifetime: Option<usize>,
    pub notes: Vec<String>,
}

fn sorted(values: &[f64]) -> Vec<f64> {
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    v.dedup();
    v
}

fn candidate_project(base: &Project, pv_kwp: f64, battery_kwh: f64, generator_kva: Option<f64>) -> Result<Project, String> {
    let mut p = base.clone();
    let total: f64 = p.arrays.iter().map(|a| a.target_kwp.value).sum();
    if total <= 0.0 { return Err("The project needs PV arrays with a positive target kWp.".into()); }
    for i in 0..p.arrays.len() {
        let kwp = p.arrays[i].target_kwp.value * pv_kwp / total;
        p.set_by_pointer(&format!("/arrays/{i}/target_kwp"), serde_json::json!(kwp))?;
    }
    let storage = p.storage.as_mut().ok_or("Off-grid sizing needs a battery in the storage section.")?;
    let spec = base.library.battery(&storage.battery_id).ok_or("The project's battery is missing from the library.")?;
    let factor = battery_kwh / (spec.capacity_kwh * f64::from(storage.units.max(1)));
    let mut scaled = spec.clone();
    scaled.id = format!("{}-sweep", spec.id);
    scaled.capacity_kwh *= factor;
    scaled.p_charge_max_kw *= factor;
    scaled.p_discharge_max_kw *= factor;
    if let Some(c) = &mut scaled.converter {
        c.p_rated_w *= factor; c.p_charge_max_w *= factor; c.p_discharge_max_w *= factor; c.standby_w *= factor;
    }
    storage.battery_id = scaled.id.clone();
    p.library.batteries.push(scaled);
    if let Some(kva) = generator_kva {
        let storage = p.storage.as_mut().ok_or("storage missing")?;
        let id = storage.generator_id.clone().ok_or("Generator sizes need an off-grid system with a generator.")?;
        let g = base.library.generator(&id).ok_or("The project's generator is missing from the library.")?;
        let r = kva / g.rated_va;
        let mut scaled = g.clone();
        scaled.id = format!("{id}-sweep");
        scaled.rated_va = kva;
        scaled.max_va *= r;
        // The same absolute load burns the same fuel; the no-load share grows with the size.
        for knot in &mut scaled.fuel_curve { knot[1] *= r; }
        storage.generator_id = Some(scaled.id.clone());
        p.library.generators.push(scaled);
        if let Some(plan) = &mut p.island_plan { plan.generator_investment *= r; plan.generator_replacement_cost *= r; }
    }
    Ok(p)
}

fn default_plan() -> IslandPlan {
    IslandPlan { minimum_generator_pct: 0.0, minimum_run_hours: 0, charge_battery: false, start_soc_pct: 0.0, stop_soc_pct: 0.0, fuel_price: 0.0,
        fuel_escalation_pct: 0.0, generator_investment: 0.0, generator_replacement_year: 0, generator_replacement_cost: 0.0,
        estimate_replacements: false, reference_fuel_per_kwh: None, extras: None }
}

/// Sweep the candidates. `progress(fraction) -> continue?`.
pub fn offgrid_sizing(p: &Project, w: &Weather, weather_hash: &str, load_series: Option<&[f64]>, island_series: &[Option<Vec<f64>>],
    spec: &OffgridSpec, mut progress: impl FnMut(f64) -> bool) -> Result<OffgridSizing, SimError> {
    spec.validate().map_err(SimError)?;
    let mut base = solarcraft_model::workflow::Workflow::active(p).into_owned();
    if !base.workflow.system.islanded() {
        return Err(SimError("Off-grid sizing needs an off-grid workflow (off_grid or off_grid_generator).".into()));
    }
    if !base.island_clusters.is_empty() {
        return Err(SimError("Off-grid sizing supports a single island battery; remove the island clusters first.".into()));
    }
    if base.mode == DesignMode::Detailed {
        return Err(SimError("Off-grid sizing needs the easy design mode: the PV size comes from the target kWp.".into()));
    }
    let mut notes = vec![];
    if base.island_plan.is_none() {
        base.island_plan = Some(default_plan());
        notes.push("No island plan is set: fuel cost and generator investment are not included in the lifetime cost.".into());
    }
    let generators: Vec<Option<f64>> = if spec.generator_kva.is_empty() { vec![None] } else { sorted(&spec.generator_kva).into_iter().map(Some).collect() };
    if generators.iter().any(Option::is_some) && base.workflow.system != SystemType::OffGridGenerator {
        return Err(SimError("Generator sizes need the off_grid_generator workflow.".into()));
    }
    let (pvs, batteries) = (sorted(&spec.pv_kwp), sorted(&spec.battery_kwh));
    let total = pvs.len() * batteries.len() * generators.len();
    let mut candidates = Vec::with_capacity(total);
    let mut currency = String::new();
    for &pv in &pvs {
        for &kwh in &batteries {
            for &gen in &generators {
                if !progress(candidates.len() as f64 / total as f64) { return Err(SimError("cancelled".into())); }
                let design = candidate_project(&base, pv, kwh, gen).map_err(SimError)?;
                let r = simulate_with_island_profiles(&design, w, weather_hash, load_series, island_series, |_| true)?;
                let b = &r.balance;
                let hours = r.flows.unserved.len().max(1);
                let short = r.flows.unserved.iter().filter(|&&wh| wh > 0.5).count();
                let lolp = if b.load_kwh > 0.0 { (b.unserved_kwh / b.load_kwh).clamp(0.0, 1.0) } else { 0.0 };
                let finance = r.island_finance.as_ref();
                if let Some(f) = finance { currency.clone_from(&f.currency); }
                candidates.push(SizingCandidate {
                    pv_kwp: pv, battery_kwh: kwh, generator_kva: gen,
                    autonomy_pct: 100.0 * (hours - short) as f64 / hours as f64, lolp, unserved_kwh: b.unserved_kwh, load_kwh: b.load_kwh,
                    generator_hours: b.generator_hours, generator_kwh: b.generator_kwh, generator_fuel: b.generator_fuel,
                    investment: finance.map_or(0.0, |f| f.investment), lifetime_cost: finance.map_or(0.0, |f| f.discounted_cost),
                    cost_per_served_kwh: finance.and_then(|f| f.cost_per_served_kwh), meets_target: lolp <= spec.target_lolp + 1e-12,
                });
            }
        }
    }
    progress(1.0);
    let best = |key: &dyn Fn(&SizingCandidate) -> f64| -> Option<usize> {
        let mut pick: Option<usize> = None;
        for (i, c) in candidates.iter().enumerate().filter(|(_, c)| c.meets_target) {
            if pick.is_none_or(|j| key(c) < key(&candidates[j]) - 1e-9) { pick = Some(i); }
        }
        pick
    };
    let recommended = best(&|c| c.investment);
    let cheapest_lifetime = best(&|c| c.lifetime_cost);
    if recommended.is_none() { notes.push("No candidate meets the target; extend the size ranges or relax the target.".into()); }
    Ok(OffgridSizing { target_lolp: spec.target_lolp, currency, candidates, recommended, cheapest_lifetime, notes })
}
