// SPDX-License-Identifier: GPL-3.0-or-later
//! Engine side of the optional system-level models in `solarcraft_model::sysext`.
use crate::energy::UnitInput;
use serde::{Deserialize, Serialize};
use solarcraft_model::plant::Coupling;
use solarcraft_model::sysext::{Cooling, SystemConsumption, Transformer};
use solarcraft_model::Project;

/// Units with their PV input removed in outage hours, and the DC energy that removes.
pub(crate) struct Blocked<'a> { pub units: Vec<UnitInput<'a>>, pub lost_wh: f64 }

/// A device that forms the AC grid during an outage: an integrated battery system, a battery
/// inverter (unless it says otherwise) or a hybrid inverter with a battery port.
fn grid_forming_source(p: &Project, units: &[UnitInput]) -> bool {
    p.storage_banks().any(|bank| match &bank.coupling {
        Coupling::Integrated => true,
        Coupling::AcCoupled { battery_inverter_id } => p.library.battery_inverter(battery_inverter_id).is_some_and(|b| b.grid_forming.unwrap_or(true)),
        Coupling::DcHybrid { unit_id } => units.iter().find(|u| u.id == unit_id).is_some_and(|u| u.spec.grid_forming.unwrap_or(u.spec.battery_port.is_some())),
    })
}

/// STO-008: with `backup.require_grid_forming`, PV inverters cannot operate in a grid outage unless
/// a grid-forming device is present. Their DC input is zero in outage hours.
pub(crate) fn block_pv_in_outage<'a>(p: &Project, units: &[UnitInput<'a>], local_hour: &[u32]) -> Option<Blocked<'a>> {
    p.plant_extras.backup.as_ref().filter(|b| b.require_grid_forming)?;
    if p.workflow.system.islanded() || grid_forming_source(p, units) { return None; }
    let outage: std::collections::HashSet<u32> = p.storage_banks().flat_map(|s| &s.outages)
        .flat_map(|o| (0..o.hours.min(8760)).map(|h| (o.start_hour % 8760 + h) % 8760)).collect();
    if outage.is_empty() { return None; }
    let mut lost_wh = 0.0;
    let units = units.iter().map(|u| {
        let mut masked = u.clone();
        for (k, hour) in local_hour.iter().enumerate() {
            if outage.contains(hour) && masked.dc_w[k] > 0.0 { lost_wh += masked.dc_w[k]; masked.dc_w[k] = 0.0; masked.v_dc[k] = 0.0; }
        }
        masked
    }).collect();
    Some(Blocked { units, lost_wh })
}

/// Transformer losses of an hour, W: (no-load, load) for a gross inverter AC power.
pub fn transformer_hour(t: &Transformer, gross_ac_w: f64) -> (f64, f64) {
    let no_load = if t.night_disconnect && gross_ac_w <= 0.0 { 0.0 } else { t.no_load_loss_w };
    (no_load, t.load_loss_at(gross_ac_w))
}

/// Losses of the transformer chain for a gross inverter AC power, W: (no-load, load). With a second
/// transformer in series (`plant_extras.network.second`) it sees the power left after the first.
pub fn chain_hour(extras: &solarcraft_model::sysext::SystemExtras, first: &Transformer, gross_ac_w: f64) -> (f64, f64) {
    let (no_load, copper) = transformer_hour(first, gross_ac_w);
    let Some(second) = extras.network.as_ref().and_then(|n| n.second.as_ref()) else { return (no_load, copper) };
    let passed = (gross_ac_w - no_load - copper).max(0.0);
    let (no_load_2, copper_2) = transformer_hour(&second.transformer, passed);
    (no_load + no_load_2, copper + copper_2)
}

/// Hourly power of the monitoring and tracker loads, W: the constant part and the part that only
/// runs in hours with PV production.
pub fn consumption_parts(p: &Project, c: &SystemConsumption) -> (f64, f64) {
    let trackers = c.tracker_count.unwrap_or_else(|| p.arrays.iter().filter(|a| a.tracking.is_some()).count() as u32);
    (c.monitoring_w, c.tracker_motor_w * f64::from(trackers))
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CoolingResult {
    pub demand_kwh: f64,
    pub delivered_kwh: f64,
    pub electric_kwh: f64,
    pub unmet_kwh: f64,
    pub seasonal_eer: f64,
    /// Electricity per hour of the year, Wh.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hourly_wh: Vec<f32>,
}

/// Hourly electricity (Wh) of the cooling mode and its totals. `local_hour_of_day` gives the hour of day per step.
pub fn cooling(c: &Cooling, temperatures: &[f64], local_hour_of_day: impl Fn(usize) -> u32) -> (Vec<f32>, CoolingResult) {
    let mut r = CoolingResult::default();
    let series = temperatures.iter().enumerate().map(|(k, &outside)| {
        if !c.runs_at(local_hour_of_day(k)) { return 0.0; }
        let demand = c.load_kw_per_k * (outside - c.setpoint_c).max(0.0);
        let delivered = demand.min(c.capacity_kw);
        let electric = delivered / c.eer(outside);
        r.demand_kwh += demand;
        r.delivered_kwh += delivered;
        r.electric_kwh += electric;
        r.unmet_kwh += demand - delivered;
        (electric * 1000.0) as f32
    }).collect();
    r.seasonal_eer = if r.electric_kwh > 0.0 { r.delivered_kwh / r.electric_kwh } else { 0.0 };
    (series, r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit() -> Cooling { Cooling { setpoint_c: 24.0, load_kw_per_k: 0.5, capacity_kw: 4.0, eer_at_25c: 4.0, eer_at_35c: 3.0, hours: None } }

    #[test]
    fn cooling_demand_follows_degrees_above_the_set_point_and_eer_falls_with_heat() {
        let (series, r) = cooling(&unit(), &[20.0, 26.0, 35.0], |_| 12);
        assert_eq!(series[0], 0.0);
        assert!((r.demand_kwh - (1.0 + 5.5)).abs() < 1e-12);
        // 35 C: demand 5.5 kW exceeds the 4 kW capacity; delivered 4 kW at EER 3.
        assert!((r.delivered_kwh - 5.0).abs() < 1e-12 && (r.unmet_kwh - 1.5).abs() < 1e-12);
        assert!((r.electric_kwh - (1.0 / 3.9 + 4.0 / 3.0)).abs() < 1e-12);
        assert!((f64::from(series[2]) - 4000.0 / 3.0).abs() < 0.1);
    }

    #[test]
    fn cooling_window_wraps_midnight() {
        let mut c = unit();
        c.hours = Some([20, 6]);
        let (series, _) = cooling(&c, &[30.0; 3], |k| [12, 21, 3][k]);
        assert_eq!((series[0], series[1] > 0.0, series[2] > 0.0), (0.0, true, true));
    }

    #[test]
    fn transformer_night_disconnection_removes_the_no_load_loss_only() {
        let mut t = Transformer { rated_kva: 100.0, no_load_loss_w: 200.0, load_loss_w: 1500.0, night_disconnect: false };
        assert_eq!(transformer_hour(&t, 0.0), (200.0, 0.0));
        t.night_disconnect = true;
        assert_eq!(transformer_hour(&t, 0.0), (0.0, 0.0));
        let (no_load, copper) = transformer_hour(&t, 50_000.0);
        assert_eq!(no_load, 200.0);
        assert!((copper - 375.0).abs() < 1e-9);
    }
}
