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
//! What the check does not do: storage strategies (delayed or maintenance charging, optimised
//! dispatch, peak shaving, grid charging, backup reserve), DC-coupled conversion stages and
//! EV/heating control run only in the hourly engine. Batteries are one aggregate of the banks with
//! the cells' round-trip efficiency, the SOC window, the cell power limits and the AC converter limit.
//! Minute PV is the hourly AC output scaled by the minute-to-hour irradiance ratio and clipped at the
//! plant AC rating; hours without sun are repeated. Loads are repeated or interpolated (hourly
//! energy preserved).
use serde::{Deserialize, Serialize};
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
    if p.workflow.system.islanded() || p.grid.feed_in == FeedIn::Full || pv_ac_w.len() != n || load_w.len() != n { return None; }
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
    if batt.is_none() { notes.push("The project has no battery; the difference shows the effect of time resolution on direct self-consumption and clipping.".into()); }
    Some(SubHourlyResult {
        step_min: cfg.step_min, seed: cfg.seed, interpolate_load: cfg.interpolate_load, battery: batt.is_some(),
        delta_self_consumption_pts: (sub.self_consumption_rate - hourly.self_consumption_rate) * 100.0,
        delta_autarky_pts: (sub.autarky - hourly.autarky) * 100.0,
        hourly, sub_hourly: sub, extra_clipping_kwh: extra_clipping_wh / 1000.0,
        engine_self_consumption_rate: engine.0, engine_autarky: engine.1, notes,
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
