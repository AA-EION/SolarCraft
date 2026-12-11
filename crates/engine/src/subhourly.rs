// SPDX-License-Identifier: GPL-3.0-or-later
//! Sub-hourly self-consumption check (SIM-011, SITE-009). Off by default.
//!
//! The annual simulation stays hourly. With `simulation.sub_hourly` set, the hourly PV AC output
//! and the hourly consumption are also run through a *simplified* self-consumption balance
//! (PV to load, surplus to the battery, battery to load, remainder to or from the grid) twice:
//! once at the hourly step and once at `step_min` minutes, using irradiance synthesised from the
//! hourly values (`solarcraft_pv::minute`, hourly means preserved exactly). Both runs share every
//! simplification, so their difference isolates the effect of the time resolution.
//!
//! With `full_ledger` the complete grid-connected energy ledger of the engine (`energy::dispatch_bus`:
//! delayed and maintenance charging, peak shaving, grid charging, backup reserve, DC-coupled and
//! multi-group stages, transformer, inverter conversion and clipping) is also run at the sub-hourly
//! step and aggregated back to hours (see [`full_ledger`]).
//!
//! What the simplified check does not do: storage strategies (delayed or maintenance charging, optimised
//! dispatch, peak shaving, grid charging, backup reserve), DC-coupled conversion stages and
//! EV/heating control run only in the hourly engine (or in the full ledger). Batteries are one aggregate of the banks with
//! the cells' round-trip efficiency, the SOC window, the cell power limits and the AC converter limit.
//! Minute PV is the hourly AC output scaled by the minute-to-hour irradiance ratio and clipped at the
//! plant AC rating; hours without sun are repeated. Loads are repeated or interpolated (hourly
//! energy preserved).
use serde::{Deserialize, Serialize};
use crate::energy::{self, EnergyResult, UnitInput};
use crate::wiring::{Delivery, Routed};
use solarcraft_model::equipment::BatterySpec;
use solarcraft_model::plant::{Coupling, FeedIn};
use solarcraft_model::simmodels::SubHourly;
use solarcraft_model::Project;
use solarcraft_pv::minute;
use solarcraft_weather::Weather;

/// Annual totals of one run of the simplified balance.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct SimpleBalance {
    pub steps: usize,
    pub pv_kwh: f64,
    pub load_kwh: f64,
    pub direct_kwh: f64,
    pub battery_charge_kwh: f64,
    pub battery_discharge_kwh: f64,
    pub import_kwh: f64,
    pub export_kwh: f64,
    pub curtailed_kwh: f64,
    pub self_consumption_rate: f64,
    pub autarky: f64,
    pub battery_full_cycles: f64,
    /// PV energy used on site (direct plus from the battery) by month, kWh.
    pub monthly_self_consumed_kwh: [f64; 12],
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SubHourlyResult {
    pub step_min: u32,
    pub seed: u64,
    pub interpolate_load: bool,
    /// Whether a battery entered the balance.
    pub battery: bool,
    /// The simplified balance at the hourly step.
    pub hourly: SimpleBalance,
    /// The simplified balance at the sub-hourly step.
    pub sub_hourly: SimpleBalance,
    /// Sub-hourly minus hourly, percentage points.
    pub delta_self_consumption_pts: f64,
    pub delta_autarky_pts: f64,
    /// PV energy lost to minute-level clipping at the plant AC rating beyond the hourly engine, kWh.
    pub extra_clipping_kwh: f64,
    /// Self-consumption rate and autarky of the full hourly engine, for reference (it applies the project's storage strategies).
    pub engine_self_consumption_rate: f64,
    pub engine_autarky: f64,
    pub notes: Vec<String>,
    /// Full storage ledger at the sub-hourly step against the hourly engine (`full_ledger`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ledger: Option<LedgerComparison>,
}

struct Battery { capacity_wh: f64, min_wh: f64, max_wh: f64, p_charge_w: f64, p_discharge_w: f64, eta_c: f64, eta_d: f64, start_wh: f64 }

fn battery(p: &Project) -> Option<Battery> {
    let (mut cap, mut min, mut max, mut start, mut pc, mut pd, mut rt_weight) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for bank in p.storage_banks() {
        let Some(spec) = p.library.battery(&bank.battery_id) else { continue };
        let units = f64::from(bank.units.max(1));
        let capacity = spec.capacity_kwh * 1000.0 * units;
        let (mut charge, mut discharge) = (spec.p_charge_max_kw * 1000.0 * units, spec.p_discharge_max_kw * 1000.0 * units);
        match &bank.coupling {
            Coupling::AcCoupled { battery_inverter_id } => if let Some(inverter) = p.library.battery_inverter(battery_inverter_id) {
                charge = charge.min(inverter.p_ac_max_w); discharge = discharge.min(inverter.p_ac_max_w);
            },
            Coupling::Integrated => if let Some(converter) = &spec.converter {
                charge = charge.min(converter.p_charge_max_w * units); discharge = discharge.min(converter.p_discharge_max_w * units);
            },
            Coupling::DcHybrid { .. } => {}
        }
        cap += capacity;
        min += capacity * bank.soc_min_pct / 100.0;
        max += capacity * bank.soc_max_pct / 100.0;
        start += capacity * bank.initial_soc_pct / 100.0;
        pc += charge; pd += discharge;
        rt_weight += capacity * spec.roundtrip_efficiency.clamp(0.5, 1.0);
    }
    if cap <= 0.0 { return None; }
    let eta = (rt_weight / cap).sqrt();
    Some(Battery { capacity_wh: cap, min_wh: min, max_wh: max.max(min), p_charge_w: pc, p_discharge_w: pd, eta_c: eta, eta_d: eta, start_wh: start.clamp(min, max.max(min)) })
}

/// One pass of the simplified balance. `pv_w` and `load_w` are mean powers per step of `step_h` hours;
/// `month[i]` is the month of step `i`.
fn balance(pv_w: &[f64], load_w: &[f64], month: &[u8], step_h: f64, battery: Option<&Battery>, export_limit_w: Option<f64>) -> SimpleBalance {
    let mut out = SimpleBalance { steps: pv_w.len(), ..Default::default() };
    let mut stored = battery.map_or(0.0, |b| b.start_wh);
    let mut throughput = 0.0;
    for i in 0..pv_w.len() {
        let (mut pv, mut load) = (pv_w[i], load_w[i]);
        if pv < 0.0 { load -= pv; pv = 0.0; }
        let direct = pv.min(load);
        let (surplus, deficit) = (pv - direct, load - direct);
        let (mut charged, mut discharged) = (0.0, 0.0);
        if let Some(b) = battery {
            if surplus > 0.0 {
                let room_wh = (b.max_wh - stored).max(0.0);
                let w = surplus.min(b.p_charge_w).min(room_wh / (b.eta_c * step_h));
                stored += w * step_h * b.eta_c;
                charged = w;
                throughput += w * step_h * b.eta_c;
            } else if deficit > 0.0 {
                let avail_wh = (stored - b.min_wh).max(0.0);
                let w = deficit.min(b.p_discharge_w).min(avail_wh * b.eta_d / step_h);
                stored -= w * step_h / b.eta_d;
                discharged = w;
            }
        }
        let rest = surplus - charged;
        let exported = export_limit_w.map_or(rest, |limit| rest.min(limit));
        let wh = step_h;
        out.pv_kwh += pv * wh / 1000.0;
        out.load_kwh += load * wh / 1000.0;
        out.direct_kwh += direct * wh / 1000.0;
        out.battery_charge_kwh += charged * wh / 1000.0;
        out.battery_discharge_kwh += discharged * wh / 1000.0;
        out.import_kwh += (deficit - discharged) * wh / 1000.0;
        out.export_kwh += exported * wh / 1000.0;
        out.curtailed_kwh += (rest - exported) * wh / 1000.0;
        out.monthly_self_consumed_kwh[usize::from(month[i])] += (direct + discharged) * wh / 1000.0;
    }
    let on_site = out.direct_kwh + out.battery_discharge_kwh;
    // Energy that left the PV system toward the load or the battery's discharge side; losses stay inside the battery.
    out.self_consumption_rate = if out.pv_kwh > 0.0 { (out.pv_kwh - out.export_kwh - out.curtailed_kwh) / out.pv_kwh } else { 0.0 };
    out.autarky = if out.load_kwh > 0.0 { on_site / out.load_kwh } else { 0.0 };
    out.battery_full_cycles = battery.map_or(0.0, |b| throughput / b.capacity_wh);
    out
}

/// Minute values of hour `k` of the load (W), repeated or linearly interpolated between hour centres
/// with the hourly mean restored exactly.
fn load_minutes(load_w: &[f64], k: usize, interpolate: bool) -> [f64; 60] {
    let cur = load_w[k];
    if !interpolate { return [cur; 60]; }
    let prev = if k > 0 { load_w[k - 1] } else { cur };
    let next = load_w.get(k + 1).copied().unwrap_or(cur);
    let mut out = [0.0; 60];
    for (j, v) in out.iter_mut().enumerate() {
        let x = (j as f64 + 0.5) / 60.0;
        *v = if x < 0.5 { cur * (0.5 + x) + prev * (0.5 - x) } else { cur * (1.5 - x) + next * (x - 0.5) };
    }
    let mean = out.iter().sum::<f64>() / 60.0;
    if mean > 0.0 { for v in &mut out { *v *= cur / mean; } } else { out = [cur; 60]; }
    out
}

/// Run the check. `pv_ac_w[k]` is the plant AC output of hour `k` (negative at night for standby),
/// `load_w[k]` the consumption; `month_of[k]` the month index; `ac_kw` the plant AC rating.
#[allow(clippy::too_many_arguments)]
pub(crate) fn run(p: &Project, w: &Weather, cfg: &SubHourly, pv_ac_w: &[f32], load_w: &[f64], month_of: &[usize], ac_kw: f64,
    engine: (f64, f64)) -> Option<SubHourlyResult> {
    let n = w.hours.len();
    if p.workflow.system.islanded() || pv_ac_w.len() != n || load_w.len() != n { return None; }
    // Full feed-in: all output goes to the grid and the load is bought, so no load meets PV here.
    let full_feed_in = p.grid.feed_in == FeedIn::Full;
    let zero = vec![0.0; n];
    let load_w = if full_feed_in { &zero[..] } else { load_w };
    let batt = battery(p);
    let export_limit = p.grid.export_limit_kw.map(|k| k * 1000.0);
    let starts: Vec<i64> = w.hours.iter().map(|h| w.interval_start(h)).collect();
    let ghi: Vec<f64> = w.hours.iter().map(|h| h.ghi.max(0.0)).collect();
    let minutes = minute::synthesize(p.site.latitude.value, p.site.longitude.value, &starts, &ghi, cfg.dwell_min, cfg.seed);
    let cap_w = ac_kw * 1000.0;
    let per_step = cfg.step_min as usize;
    let steps_per_hour = 60 / per_step;
    let mut pv_steps = Vec::with_capacity(n * steps_per_hour);
    let mut load_steps = Vec::with_capacity(n * steps_per_hour);
    let mut month_steps = Vec::with_capacity(n * steps_per_hour);
    let (mut hourly_pv, mut hourly_load, mut hourly_month) = (Vec::with_capacity(n), Vec::with_capacity(n), Vec::with_capacity(n));
    let mut extra_clipping_wh = 0.0;
    for k in 0..n {
        let ac = f64::from(pv_ac_w[k]);
        let loads = load_minutes(load_w, k, cfg.interpolate_load);
        let mut pv_min = [ac; 60];
        if ac > 0.0 && ghi[k] > 0.0 {
            for j in 0..60 {
                let raw = ac * minutes[60 * k + j] / ghi[k];
                pv_min[j] = if cap_w > 0.0 { raw.min(cap_w) } else { raw };
            }
        }
        extra_clipping_wh += (ac * 60.0 - pv_min.iter().sum::<f64>()).max(0.0) / 60.0;
        for g in 0..steps_per_hour {
            let r = g * per_step..(g + 1) * per_step;
            pv_steps.push(pv_min[r.clone()].iter().sum::<f64>() / per_step as f64);
            load_steps.push(loads[r].iter().sum::<f64>() / per_step as f64);
            month_steps.push(month_of[k] as u8);
        }
        hourly_pv.push(ac);
        hourly_load.push(load_w[k]);
        hourly_month.push(month_of[k] as u8);
    }
    let hourly = balance(&hourly_pv, &hourly_load, &hourly_month, 1.0, batt.as_ref(), export_limit);
    let sub = balance(&pv_steps, &load_steps, &month_steps, per_step as f64 / 60.0, batt.as_ref(), export_limit);
    let mut notes = vec![
        "Simplified greedy self-consumption balance (PV to load, surplus to battery, battery to load); storage strategies, grid charging, backup reserve and DC conversion stages are not applied. Both columns share these simplifications.".to_string(),
        "Minute irradiance is synthesised from the hourly values with a seeded Markov model; its hourly means equal the weather file exactly, but it has not been compared with measured minute data.".to_string(),
    ];
    if full_feed_in { notes.push("Full feed-in: the whole output is exported and the load is bought, so only clipping and export change with the step.".into()); }
    else if batt.is_none() { notes.push("The project has no battery; the difference shows the effect of time resolution on direct self-consumption and clipping.".into()); }
    Some(SubHourlyResult {
        step_min: cfg.step_min, seed: cfg.seed, interpolate_load: cfg.interpolate_load, battery: batt.is_some(),
        delta_self_consumption_pts: (sub.self_consumption_rate - hourly.self_consumption_rate) * 100.0,
        delta_autarky_pts: (sub.autarky - hourly.autarky) * 100.0,
        hourly, sub_hourly: sub, extra_clipping_kwh: extra_clipping_wh / 1000.0,
        engine_self_consumption_rate: engine.0, engine_autarky: engine.1, notes, ledger: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat_month(n: usize) -> Vec<u8> { vec![0; n] }

    #[test]
    fn without_a_battery_the_rate_depends_only_on_pv_and_load_overlap() {
        // 1 kW PV against a 0.5 kW load: half is exported at any step.
        let pv = vec![1000.0; 4];
        let load = vec![500.0; 4];
        let b = balance(&pv, &load, &flat_month(4), 1.0, None, None);
        assert!((b.self_consumption_rate - 0.5).abs() < 1e-12 && (b.autarky - 1.0).abs() < 1e-12);
        assert!((b.export_kwh - 2.0).abs() < 1e-12 && b.import_kwh == 0.0);
        // Variable PV with the same hourly mean self-consumes less when load is steady.
        let fine_pv = [1500.0, 500.0, 1500.0, 500.0];
        let fine = balance(&fine_pv, &[1000.0; 4], &flat_month(4), 0.25, None, None);
        let coarse = balance(&[1000.0], &[1000.0], &flat_month(1), 1.0, None, None);
        assert!(fine.self_consumption_rate < coarse.self_consumption_rate);
        assert!((fine.pv_kwh - coarse.pv_kwh).abs() < 1e-12 && (fine.load_kwh - coarse.load_kwh).abs() < 1e-12);
    }

    #[test]
    fn the_battery_respects_its_power_and_energy_limits_and_the_balance_closes() {
        let battery = Battery { capacity_wh: 2000.0, min_wh: 200.0, max_wh: 2000.0, p_charge_w: 500.0, p_discharge_w: 400.0, eta_c: 0.95, eta_d: 0.95, start_wh: 200.0 };
        // Three steps of 1 h: 2 kW surplus, then 1 kW deficit twice.
        let pv = [3000.0, 0.0, 0.0];
        let load = [1000.0, 1000.0, 1000.0];
        let b = balance(&pv, &load, &flat_month(3), 1.0, Some(&battery), None);
        assert!((b.battery_charge_kwh - 0.5).abs() < 1e-12, "charge limited to 500 W");
        // 475 Wh stored above the floor: 400 W for the first hour, then what is left (475 - 400 / 0.95) * 0.95 = 51.25 Wh.
        assert!((b.battery_discharge_kwh - 0.45125).abs() < 1e-12, "{}", b.battery_discharge_kwh);
        // Energy closes at the battery terminals: pv + import = load + export + curtailed + charge - discharge.
        let lhs = b.pv_kwh + b.import_kwh;
        let rhs = b.load_kwh + b.export_kwh + b.curtailed_kwh + (b.battery_charge_kwh - b.battery_discharge_kwh);
        assert!((lhs - rhs).abs() < 1e-9, "{lhs} vs {rhs}");
        let capped = balance(&pv, &load, &flat_month(3), 1.0, Some(&battery), Some(1000.0));
        assert!((capped.curtailed_kwh - 0.5).abs() < 1e-12, "{}", capped.curtailed_kwh);
    }

    #[test]
    fn a_dilated_run_over_constant_hours_reproduces_the_hourly_ledger() {
        use solarcraft_model::equipment::{BatteryInverterSpec, InverterSpec};
        use solarcraft_model::plant::{BatteryModel, EnergyUse, GridService, Storage};
        let mut p = Project::new("d", "D", 47.0, 8.0);
        let mut battery = BatterySpec::generic_lfp(6.0);
        battery.self_discharge_pct_per_month = 3.0;
        battery.p_charge_max_kw = 2.0;
        battery.p_discharge_max_kw = 2.0;
        let id = battery.id.clone();
        p.library.batteries.push(battery);
        let mut bi = BatteryInverterSpec::generic(4.0);
        bi.id = "ac".into();
        p.library.battery_inverters.push(bi);
        p.storage = Some(Storage {
            battery_id: id, units: 1, coupling: Coupling::AcCoupled { battery_inverter_id: "ac".into() }, model: BatteryModel::Simple,
            soc_min_pct: 10.0, soc_max_pct: 100.0, initial_soc_pct: 40.0, backup_reserve_pct: 0.0, grid_services_pct: 0.0,
            charge_priority: vec![EnergyUse::Backup, EnergyUse::SelfConsumption, EnergyUse::GridServices],
            grid_charge_backup: false, grid_service: GridService::None, outages: vec![], generator_id: None,
            timed_charge: None, timed_discharge: None, strategy: Default::default(),
        });
        let inv = InverterSpec::generic(3.0);
        let pv = [4000.0, 3500.0, 600.0, 0.0, 0.0, 2500.0, 3000.0, 0.0];
        let load = [700.0, 900.0, 1200.0, 1500.0, 800.0, 600.0, 500.0, 1800.0];
        let hours: Vec<u32> = (0..8).collect();
        let unit = |dc: Vec<f64>| UnitInput { id: "pv", spec: &inv, v_dc: dc.iter().map(|w| if *w > 0.0 { 350.0 } else { 0.0 }).collect(), dc_w: dc , ac_cap_w: vec![] };
        let hourly = energy::dispatch(&p, &[unit(pv.to_vec())], &load, &hours, 1.0).unwrap();
        // Two half-hour steps per hour with the same power.
        let twice = |v: &[f64]| -> Vec<f64> { v.iter().flat_map(|x| [*x, *x]).collect() };
        let mut dilated = p.clone();
        for b in &mut dilated.library.batteries { dilate(b, 0.5); }
        let steps_hours: Vec<u32> = hours.iter().flat_map(|h| [*h, *h]).collect();
        let ac = Delivery { fixed_pct: 0.0, hourly_pct: None, availability: 1.0 };
        let vehicles = energy::VehiclePower { step_h: 0.5, ..Default::default() };
        let sub = energy::dispatch_bus(&dilated, &[unit(twice(&pv))], &twice(&load), &steps_hours, ac, vehicles, &Routed::default()).unwrap();
        let total = |v: &[f32], scale: f64| v.iter().map(|x| f64::from(*x)).sum::<f64>() * scale;
        for (name, a, b) in [("import", &hourly.flows.import, &sub.flows.import), ("export", &hourly.flows.export, &sub.flows.export),
            ("charge", &hourly.flows.batt_charge, &sub.flows.batt_charge), ("discharge", &hourly.flows.batt_discharge, &sub.flows.batt_discharge)] {
            let (x, y) = (total(a, 1.0), total(b, 0.5));
            assert!((x - y).abs() < 1e-3 * x.max(1.0), "{name}: {x} vs {y}");
        }
        // State of charge at the end of each hour agrees too.
        for k in 0..8 { assert!((hourly.flows.soc_pct[k] - sub.flows.soc_pct[2 * k + 1]).abs() < 1e-2, "hour {k}: {} vs {} (half {})", hourly.flows.soc_pct[k], sub.flows.soc_pct[2 * k + 1], sub.flows.soc_pct[2 * k]); }
    }

    #[test]
    fn interpolated_load_keeps_the_hourly_energy() {
        let load = [100.0, 400.0, 250.0, 900.0];
        for k in 0..4 {
            let m = load_minutes(&load, k, true);
            assert!((m.iter().sum::<f64>() / 60.0 - load[k]).abs() < 1e-9);
        }
        assert_eq!(load_minutes(&load, 1, false), [400.0; 60]);
        let m = load_minutes(&load, 1, true);
        assert!(m[0] < m[30] && m[0] > 100.0);
    }
}

// ------------------------------------------------------------------ full ledger (SIM-011)

/// Annual totals of one full-ledger run.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq)]
pub struct LedgerTotals {
    pub pv_kwh: f64,
    pub load_kwh: f64,
    pub import_kwh: f64,
    pub export_kwh: f64,
    pub curtailed_kwh: f64,
    pub clipped_kwh: f64,
    pub inverter_loss_kwh: f64,
    pub battery_charge_kwh: f64,
    pub battery_discharge_kwh: f64,
    pub battery_conversion_loss_kwh: f64,
    pub transformer_loss_kwh: f64,
    pub self_consumption_rate: f64,
    pub autarky: f64,
    pub battery_full_cycles: f64,
    /// Highest mean grid import power over one step of this run, kW.
    pub peak_import_kw: f64,
    /// Largest energy-balance residual of any step, Wh.
    pub max_residual_wh: f64,
}

/// Sub-hourly results summed back to the hours of the year (Wh per hour, state of charge at the end of the hour).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LedgerHours {
    pub import_wh: Vec<f32>,
    pub export_wh: Vec<f32>,
    pub clipped_wh: Vec<f32>,
    pub battery_charge_wh: Vec<f32>,
    pub battery_discharge_wh: Vec<f32>,
    pub soc_pct: Vec<f32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LedgerComparison {
    pub step_min: u32,
    /// The hourly engine's totals.
    pub hourly: LedgerTotals,
    /// The same ledger run at `step_min` minutes, aggregated to the year.
    pub sub_hourly: LedgerTotals,
    pub delta_import_kwh: f64,
    pub delta_export_kwh: f64,
    pub delta_clipped_kwh: f64,
    pub delta_self_consumption_pts: f64,
    pub delta_autarky_pts: f64,
    pub delta_peak_import_kw: f64,
    /// Sub-hourly results aggregated back to hours.
    pub aggregated: LedgerHours,
    pub notes: Vec<String>,
}

/// Inputs of the hourly engine that the full ledger repeats at a finer step.
pub(crate) struct LedgerInputs<'a, 'b> {
    pub units: &'a [UnitInput<'b>],
    pub load_w: &'a [f64],
    pub local_hour: &'a [u32],
    pub ac: Delivery,
    pub routed: &'a Routed,
    pub ev_site: &'a [f32],
    pub ev_grid: &'a [f32],
    pub ambient_c: &'a [f32],
}

/// Express a battery for a step of `d` hours: the engine's ledger works in energy per step, so the
/// energy capacity (and every rate-times-time quantity of the cell models) is divided by `d` while
/// powers stay in W. The time constants that are really per hour (KiBaM rate constant, Peukert
/// rated hours, C-rates, cell Ah) are rescaled with it.
fn dilate(spec: &mut BatterySpec, d: f64) {
    use solarcraft_model::cellmodel::{CellModel, RateModel};
    spec.capacity_kwh /= d;
    match spec.cell_model.as_mut() {
        Some(CellModel::Ecm(e)) => { e.cell_capacity_ah /= d; e.max_charge_c *= d; e.max_discharge_c *= d; }
        Some(CellModel::LeadAcid(l)) => match &mut l.rate {
            RateModel::Peukert { rated_hours, .. } => *rated_hours /= d,
            RateModel::Kibam { k_per_h, .. } => *k_per_h *= d,
        },
        None => {}
    }
}

fn totals(b: &energy::Balance, scale: f64, peak_w: f64, residual_wh: f64) -> LedgerTotals {
    LedgerTotals {
        pv_kwh: b.pv_generation_kwh * scale, load_kwh: b.load_kwh * scale, import_kwh: b.import_kwh * scale, export_kwh: b.export_kwh * scale,
        curtailed_kwh: b.curtailed_kwh * scale, clipped_kwh: b.clipped_kwh * scale, inverter_loss_kwh: b.inverter_loss_kwh * scale,
        battery_charge_kwh: b.batt_charge_kwh * scale, battery_discharge_kwh: b.batt_discharge_kwh * scale,
        battery_conversion_loss_kwh: b.batt_conversion_loss_kwh * scale, transformer_loss_kwh: (b.transformer_loss_kwh + b.transformer_no_load_kwh) * scale,
        self_consumption_rate: b.self_consumption_rate, autarky: b.autarky, battery_full_cycles: b.battery_full_cycles,
        peak_import_kw: peak_w / 1000.0, max_residual_wh: residual_wh,
    }
}

/// Adaptive step: the hours whose synthesised irradiance or load varies within the hour by more
/// than the tolerance run at the fine step; every other hour keeps its hourly result. Without
/// state between steps the year's totals are the hourly totals minus the flagged hours at the
/// hourly step plus the same hours at the fine step.
#[allow(clippy::too_many_arguments)]
fn adaptive_ledger(p: &Project, cfg: &SubHourly, inp: &LedgerInputs, hourly: &EnergyResult, fine_units: &[UnitInput], load: &[f64], ratio: &[f64], m: usize) -> Result<LedgerComparison, String> {
    let n = inp.load_w.len();
    let d = 1.0 / m as f64;
    let tol = cfg.adaptive_tolerance_pct / 100.0;
    let flagged: Vec<usize> = (0..n).filter(|&k| {
        let scale = inp.load_w[k].abs().max(1.0);
        ratio[k * m..(k + 1) * m].iter().any(|r| (r - 1.0).abs() > tol)
            || load[k * m..(k + 1) * m].iter().any(|l| (l - inp.load_w[k]).abs() > tol * scale)
    }).collect();
    let steps = |v: &[f64]| -> Vec<f64> { flagged.iter().flat_map(|&k| v[k * m..(k + 1) * m].iter().copied()).collect() };
    let hours = |v: &[f64]| -> Vec<f64> { flagged.iter().map(|&k| v.get(k).copied().unwrap_or(0.0)).collect() };
    let fine: Vec<UnitInput> = fine_units.iter().map(|u| UnitInput { id: u.id, spec: u.spec, dc_w: steps(&u.dc_w), v_dc: steps(&u.v_dc),
        ac_cap_w: if u.ac_cap_w.is_empty() { vec![] } else { steps(&u.ac_cap_w) } }).collect();
    let coarse: Vec<UnitInput> = inp.units.iter().map(|u| UnitInput { id: u.id, spec: u.spec, dc_w: hours(&u.dc_w), v_dc: hours(&u.v_dc),
        ac_cap_w: if u.ac_cap_w.is_empty() { vec![] } else { hours(&u.ac_cap_w) } }).collect();
    let fine_local: Vec<u32> = flagged.iter().flat_map(|&k| std::iter::repeat_n(inp.local_hour[k], m)).collect();
    let coarse_local: Vec<u32> = flagged.iter().map(|&k| inp.local_hour[k]).collect();
    let ambient = |times: usize| -> Vec<f32> { if inp.ambient_c.is_empty() { vec![] } else { flagged.iter().flat_map(|&k| std::iter::repeat_n(inp.ambient_c[k], times)).collect() } };
    let (fine_ambient, coarse_ambient) = (ambient(m), ambient(1));
    let none: Vec<f32> = vec![];
    let peak = |f: &[f32]| f.iter().fold(0.0f64, |a, v| a.max(f64::from(*v)));
    let hourly_totals = totals(&hourly.balance, 1.0, peak(&hourly.flows.import), hourly.balance.max_abs_residual_wh);
    let mut sub = hourly_totals.clone();
    let mut aggregated = LedgerHours {
        import_wh: hourly.flows.import.clone(), export_wh: hourly.flows.export.clone(), clipped_wh: hourly.flows.clipped.clone(),
        battery_charge_wh: vec![0.0; n], battery_discharge_wh: vec![0.0; n], soc_pct: vec![0.0; n],
    };
    if !flagged.is_empty() {
        let vehicles = |ambient_c| energy::VehiclePower { site: &none, grid: &none, prices: None, ambient_c, step_h: 0.0 };
        let coarse_run = energy::dispatch_bus(p, &coarse, &hours(inp.load_w), &coarse_local, inp.ac, vehicles(&coarse_ambient), inp.routed)?;
        let fine_run = energy::dispatch_bus(p, &fine, &steps(load), &fine_local, inp.ac, energy::VehiclePower { step_h: d, ..vehicles(&fine_ambient) }, inp.routed)?;
        let (c, f) = (totals(&coarse_run.balance, 1.0, 0.0, 0.0), totals(&fine_run.balance, d, 0.0, 0.0));
        for (s, (c, f)) in [(&mut sub.pv_kwh, (c.pv_kwh, f.pv_kwh)), (&mut sub.load_kwh, (c.load_kwh, f.load_kwh)), (&mut sub.import_kwh, (c.import_kwh, f.import_kwh)),
            (&mut sub.export_kwh, (c.export_kwh, f.export_kwh)), (&mut sub.curtailed_kwh, (c.curtailed_kwh, f.curtailed_kwh)), (&mut sub.clipped_kwh, (c.clipped_kwh, f.clipped_kwh)),
            (&mut sub.inverter_loss_kwh, (c.inverter_loss_kwh, f.inverter_loss_kwh)), (&mut sub.transformer_loss_kwh, (c.transformer_loss_kwh, f.transformer_loss_kwh))] {
            *s += f - c;
        }
        // Without batteries every PV kWh is used on site, exported or curtailed.
        sub.self_consumption_rate = if sub.pv_kwh > 0.0 { ((sub.pv_kwh - sub.export_kwh - sub.curtailed_kwh).max(0.0) / sub.pv_kwh).min(1.0) } else { 0.0 };
        let combine = |pick: fn(&energy::Balance) -> f64| pick(&hourly.balance) - pick(&coarse_run.balance) + pick(&fine_run.balance) * d;
        let served_from_site = combine(|b| b.load_served_kwh) - combine(|b| b.grid_to_load_kwh);
        sub.autarky = if sub.load_kwh > 0.0 { (served_from_site / sub.load_kwh).clamp(0.0, 1.0) } else { 0.0 };
        let fine_hour = |series: &[f32], i: usize| (series[i * m..(i + 1) * m].iter().map(|v| f64::from(*v)).sum::<f64>() * d) as f32;
        let mut peak_w = 0.0f64;
        let flagged_set: std::collections::HashSet<usize> = flagged.iter().copied().collect();
        for k in (0..n).filter(|k| !flagged_set.contains(k)) { peak_w = peak_w.max(f64::from(hourly.flows.import[k])); }
        peak_w = peak_w.max(peak(&fine_run.flows.import));
        for (i, &k) in flagged.iter().enumerate() {
            aggregated.import_wh[k] = fine_hour(&fine_run.flows.import, i);
            aggregated.export_wh[k] = fine_hour(&fine_run.flows.export, i);
            aggregated.clipped_wh[k] = fine_hour(&fine_run.flows.clipped, i);
        }
        sub.peak_import_kw = peak_w / 1000.0;
        sub.max_residual_wh = hourly_totals.max_residual_wh.max(coarse_run.balance.max_abs_residual_wh).max(fine_run.balance.max_abs_residual_wh * d);
    }
    let notes = vec![
        format!("Adaptive step: {} of {} hours varied by more than {} % within the hour and ran at {} min steps; the other hours keep the hourly result.",
            flagged.len(), n, cfg.adaptive_tolerance_pct, cfg.step_min),
        "Minute irradiance is synthesised from the hourly values (seeded Markov model, hourly means preserved).".into(),
    ];
    Ok(LedgerComparison {
        step_min: cfg.step_min,
        delta_import_kwh: sub.import_kwh - hourly_totals.import_kwh,
        delta_export_kwh: sub.export_kwh - hourly_totals.export_kwh,
        delta_clipped_kwh: sub.clipped_kwh - hourly_totals.clipped_kwh,
        delta_self_consumption_pts: (sub.self_consumption_rate - hourly_totals.self_consumption_rate) * 100.0,
        delta_autarky_pts: (sub.autarky - hourly_totals.autarky) * 100.0,
        delta_peak_import_kw: sub.peak_import_kw - hourly_totals.peak_import_kw,
        hourly: hourly_totals, sub_hourly: sub, aggregated, notes,
    })
}

/// Run the engine's full grid-connected ledger at the sub-hourly step of `cfg` and compare it with
/// the hourly run `hourly`. PV DC power of every inverter input is the hourly value scaled by the
/// synthesised minute irradiance (hourly means preserved), loads are repeated or interpolated; the
/// storage strategies, converter stages and inverter model are those of the project, evaluated per step.
///
/// Time is handled by expressing each sub-step as one engine step: powers stay in W, battery energy
/// capacities are divided by the step length (see [`dilate`]) and the explicit time models (self-discharge,
/// battery thermal node, calendar ageing, RC element) get the real step length.
/// Not supported (an explanatory error is returned): off-grid and full feed-in systems, optimised
/// (price-driven) dispatch and generator control, whose hold times count hours.
pub(crate) fn full_ledger(p: &Project, w: &Weather, cfg: &SubHourly, inp: &LedgerInputs, hourly: &EnergyResult) -> Result<LedgerComparison, String> {
    let n = w.hours.len();
    if p.workflow.system.islanded() {
        return Err("The sub-hourly ledger is not available for off-grid systems.".into());
    }
    if p.storage_banks().any(|s| s.strategy.optimized.is_some()) {
        return Err("The sub-hourly ledger does not support optimised (price-driven) dispatch; use the hourly engine.".into());
    }
    if p.storage_banks().any(|s| s.generator_id.is_some()) {
        return Err("The sub-hourly ledger does not support generator control (hold times count hours).".into());
    }
    if inp.load_w.len() != n || inp.local_hour.len() != n || inp.units.iter().any(|u| u.dc_w.len() != n) {
        return Err("The sub-hourly ledger needs the hourly series of the full year.".into());
    }
    let per_step = cfg.step_min as usize;
    let m = 60 / per_step;
    let d = per_step as f64 / 60.0;
    let mut dilated = p.clone();
    for battery in &mut dilated.library.batteries { dilate(battery, d); }
    for bank in dilated.storage.iter_mut().chain(dilated.additional_storage.iter_mut()) {
        if let Some(maintenance) = bank.strategy.maintenance.as_mut() { maintenance.hold_hours = (f64::from(maintenance.hold_hours) / d).round() as u32; }
    }
    let starts: Vec<i64> = w.hours.iter().map(|h| w.interval_start(h)).collect();
    let ghi: Vec<f64> = w.hours.iter().map(|h| h.ghi.max(0.0)).collect();
    let minutes = minute::synthesize(p.site.latitude.value, p.site.longitude.value, &starts, &ghi, cfg.dwell_min, cfg.seed);
    let steps = n * m;
    let mut ratio = vec![1.0f64; steps];
    for k in 0..n {
        if ghi[k] <= 0.0 { continue; }
        for g in 0..m {
            let r = 60 * k + g * per_step..60 * k + (g + 1) * per_step;
            ratio[k * m + g] = minutes[r].iter().sum::<f64>() / per_step as f64 / ghi[k];
        }
    }
    let units: Vec<UnitInput> = inp.units.iter().map(|u| UnitInput {
        id: u.id, spec: u.spec,
        dc_w: (0..steps).map(|i| u.dc_w[i / m].max(0.0) * ratio[i]).collect(),
        v_dc: (0..steps).map(|i| u.v_dc.get(i / m).copied().unwrap_or(0.0)).collect(),
        ac_cap_w: if u.ac_cap_w.is_empty() { vec![] } else { (0..steps).map(|i| u.ac_cap_w[i / m]).collect() },
    }).collect();
    let mut load = Vec::with_capacity(steps);
    for k in 0..n {
        let per_minute = load_minutes(inp.load_w, k, cfg.interpolate_load);
        for g in 0..m { load.push(per_minute[g * per_step..(g + 1) * per_step].iter().sum::<f64>() / per_step as f64); }
    }
    let stateless = p.storage_banks().next().is_none() && inp.ev_site.iter().chain(inp.ev_grid).all(|v| *v == 0.0);
    let mut adaptive_note = None;
    if cfg.adaptive {
        if stateless { return adaptive_ledger(p, cfg, inp, hourly, &units, &load, &ratio, m); }
        adaptive_note = Some("The adaptive step needs a plant without batteries or vehicles (they carry state from step to step); the uniform step was used.".to_string());
    }
    let repeat_u32 = |v: &[u32]| -> Vec<u32> { (0..steps).map(|i| v[i / m]).collect() };
    let repeat_f32 = |v: &[f32]| -> Vec<f32> { if v.is_empty() { vec![] } else { (0..steps).map(|i| v.get(i / m).copied().unwrap_or(0.0)).collect() } };
    let (local, ev_site, ev_grid, ambient) = (repeat_u32(inp.local_hour), repeat_f32(inp.ev_site), repeat_f32(inp.ev_grid), repeat_f32(inp.ambient_c));
    let vehicles = energy::VehiclePower { site: &ev_site, grid: &ev_grid, prices: None, ambient_c: &ambient, step_h: d };
    let run = energy::dispatch_bus(&dilated, &units, &load, &local, inp.ac, vehicles, inp.routed)?;

    // Aggregate to hours: dilated energy per step times the step length is the real energy.
    let sum_hours = |series: &[f32]| -> Vec<f32> { (0..n).map(|k| (series[k * m..(k + 1) * m].iter().map(|v| f64::from(*v)).sum::<f64>() * d) as f32).collect() };
    let aggregated = LedgerHours {
        import_wh: sum_hours(&run.flows.import), export_wh: sum_hours(&run.flows.export), clipped_wh: sum_hours(&run.flows.clipped),
        battery_charge_wh: sum_hours(&run.flows.batt_charge), battery_discharge_wh: sum_hours(&run.flows.batt_discharge),
        soc_pct: (0..n).map(|k| run.flows.soc_pct[(k + 1) * m - 1]).collect(),
    };
    let peak = |f: &[f32]| f.iter().fold(0.0f64, |a, v| a.max(f64::from(*v)));
    let hourly_totals = totals(&hourly.balance, 1.0, peak(&hourly.flows.import), hourly.balance.max_abs_residual_wh);
    let sub_totals = totals(&run.balance, d, peak(&run.flows.import), run.balance.max_abs_residual_wh * d);
    let mut notes = vec![
        format!("The complete grid-connected ledger was run at {} min steps with minute irradiance synthesised from the hourly values (seeded Markov model, hourly means preserved) and aggregated to hours; storage strategies, DC-coupled stages and the inverter and transformer models are those of the hourly run.", cfg.step_min),
        "Not applied at the sub-hourly step: optimised (price-driven) dispatch, generator control and off-grid systems.".into(),
    ];
    notes.extend(adaptive_note);
    if p.storage_banks().next().is_none() { notes.push("The project has no battery; the difference shows the effect of time resolution on clipping, inverter efficiency and self-consumption.".into()); }
    Ok(LedgerComparison {
        step_min: cfg.step_min,
        delta_import_kwh: sub_totals.import_kwh - hourly_totals.import_kwh,
        delta_export_kwh: sub_totals.export_kwh - hourly_totals.export_kwh,
        delta_clipped_kwh: sub_totals.clipped_kwh - hourly_totals.clipped_kwh,
        delta_self_consumption_pts: (sub_totals.self_consumption_rate - hourly_totals.self_consumption_rate) * 100.0,
        delta_autarky_pts: (sub_totals.autarky - hourly_totals.autarky) * 100.0,
        delta_peak_import_kw: sub_totals.peak_import_kw - hourly_totals.peak_import_kw,
        hourly: hourly_totals, sub_hourly: sub_totals, aggregated, notes,
    })
}
