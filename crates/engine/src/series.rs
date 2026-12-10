// SPDX-License-Identifier: GPL-3.0-or-later
//! The hourly channels of a run, with their units and how they aggregate.
//! One catalog serves the results export, the carpet-plot API and the reports,
//! so every channel is read, labelled and summed the same way.
//!
//! Series are indexed by simulation hour (the weather row). `SimResult::local_hour`
//! maps each of them to the hour of the 365-day reference year in local standard
//! time (no daylight saving); [`local_order`] gives the chronological order.
use crate::SimResult;
use serde::Serialize;
use solarcraft_weather::Weather;

/// How a channel combines over a day, month or year.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Agg {
    /// Energy or time in each interval: totals add up.
    Sum,
    /// Irradiance, temperature, state of charge: the aggregate is the mean over the hours.
    Mean,
}

#[derive(Debug, Clone, Serialize)]
pub struct Channel {
    pub key: String,
    pub label: String,
    /// Unit of the stored values (`Wh` is also offered as `kWh`).
    pub unit: &'static str,
    pub agg: Agg,
}

type Row = (&'static str, &'static str, &'static str, Agg);
const fn c(key: &'static str, label: &'static str, unit: &'static str, agg: Agg) -> Row { (key, label, unit, agg) }
fn channel_of(row: &Row) -> Channel { Channel { key: row.0.into(), label: row.1.into(), unit: row.2, agg: row.3 } }

/// Channels the run can have (some are empty when the feature is not used).
pub const CHANNELS: &[Row] = &[
    c("ghi_w_m2", "Global horizontal irradiance", "W/m²", Agg::Mean),
    c("dni_w_m2", "Direct normal irradiance", "W/m²", Agg::Mean),
    c("dhi_w_m2", "Diffuse horizontal irradiance", "W/m²", Agg::Mean),
    c("temp_air_c", "Ambient temperature", "°C", Agg::Mean),
    c("wind_m_s", "Wind speed", "m/s", Agg::Mean),
    c("poa_w_m2", "Irradiance in the module plane", "W/m²", Agg::Mean),
    c("t_cell_c", "Module temperature", "°C", Agg::Mean),
    c("pv_dc", "PV DC energy", "Wh", Agg::Sum),
    c("pv_ac", "PV AC energy", "Wh", Agg::Sum),
    c("inverter_ac_gross", "Inverter AC delivery before the export limiter", "Wh", Agg::Sum),
    c("inverter_ac_net", "Inverter AC delivery net of standby", "Wh", Agg::Sum),
    c("clipped", "Inverter clipping", "Wh", Agg::Sum),
    c("curtailed", "Curtailed energy", "Wh", Agg::Sum),
    c("load", "Consumption", "Wh", Agg::Sum),
    c("load_served", "Consumption served", "Wh", Agg::Sum),
    c("unserved", "Unserved demand", "Wh", Agg::Sum),
    c("pv_to_load", "PV used directly", "Wh", Agg::Sum),
    c("battery_to_load", "Battery to consumption", "Wh", Agg::Sum),
    c("grid_to_load", "Grid to consumption", "Wh", Agg::Sum),
    c("generator_to_load", "Generator to consumption", "Wh", Agg::Sum),
    c("ev_to_load", "Vehicle to consumption", "Wh", Agg::Sum),
    c("ev_to_grid", "Vehicle to grid", "Wh", Agg::Sum),
    c("batt_charge", "Battery charge", "Wh", Agg::Sum),
    c("batt_charge_grid", "Battery charge from the grid", "Wh", Agg::Sum),
    c("batt_discharge", "Battery discharge", "Wh", Agg::Sum),
    c("batt_to_grid", "Battery to grid", "Wh", Agg::Sum),
    c("soc_pct", "Battery state of charge", "%", Agg::Mean),
    c("backup_wh", "Stored energy: backup allocation", "Wh", Agg::Mean),
    c("self_wh", "Stored energy: self-consumption allocation", "Wh", Agg::Mean),
    c("grid_services_wh", "Stored energy: grid-services allocation", "Wh", Agg::Mean),
    c("import", "Grid import", "Wh", Agg::Sum),
    c("export", "Grid export", "Wh", Agg::Sum),
    c("generator", "Generator energy", "Wh", Agg::Sum),
    c("generator_charge", "Generator to battery", "Wh", Agg::Sum),
    c("ac_cable_loss", "AC wiring loss", "Wh", Agg::Sum),
    c("dc_cable_loss", "DC wiring loss", "Wh", Agg::Sum),
    c("ev_charging", "Electric vehicle charging", "Wh", Agg::Sum),
    c("ev_discharge", "Vehicle discharge", "Wh", Agg::Sum),
    c("heating", "Heating electricity", "Wh", Agg::Sum),
    c("heat_store_kwh", "Heat store content", "kWh", Agg::Mean),
    c("tank_top_c", "Tank upper layer temperature", "°C", Agg::Mean),
    c("tank_bottom_c", "Tank lower layer temperature", "°C", Agg::Mean),
    c("outage_h", "Grid outage", "h", Agg::Sum),
    c("residual", "Energy balance residual", "Wh", Agg::Sum),
];

/// Channels listed by `export_results` when none are chosen.
pub const DEFAULT_EXPORT: &[&str] = &["ghi_w_m2", "temp_air_c", "poa_w_m2", "t_cell_c", "pv_dc", "pv_ac", "load", "pv_to_load",
    "batt_charge", "batt_discharge", "soc_pct", "import", "export", "curtailed"];

/// Metadata of a channel: a fixed one, or `consumer_load:<id>` and `bank<i>_charge|discharge|soc_pct`.
pub fn channel(r: &SimResult, key: &str) -> Option<Channel> {
    if let Some(found) = CHANNELS.iter().find(|ch| ch.0 == key) { return Some(channel_of(found)); }
    let own = |label: String, unit, agg| Some(Channel { key: key.to_string(), label, unit, agg });
    if let Some(id) = key.strip_prefix("consumer_load:") {
        let load = r.hourly.consumer_loads.iter().find(|load| load.id == id)?;
        return own(format!("Consumption: {}", load.name), "Wh", Agg::Sum);
    }
    let (index, what) = key.strip_prefix("bank")?.split_once('_')?;
    let index: usize = index.parse().ok()?;
    r.flows.battery_banks.get(index)?;
    let (label, unit, agg) = match what {
        "charge" => ("charge", "Wh", Agg::Sum), "charge_grid" => ("charge from the grid", "Wh", Agg::Sum),
        "discharge" => ("discharge", "Wh", Agg::Sum), "soc_pct" => ("state of charge", "%", Agg::Mean),
        _ => return None,
    };
    own(format!("Battery group {}: {label}", index + 1), unit, agg)
}

/// Every channel this run has, including per-bank and per-consumer ones.
pub fn available(r: &SimResult, w: Option<&Weather>) -> Vec<Channel> {
    let mut out: Vec<Channel> = CHANNELS.iter().filter(|ch| values(r, w, ch.0).is_some()).map(channel_of).collect();
    out.extend(r.hourly.consumer_loads.iter().filter_map(|load| channel(r, &format!("consumer_load:{}", load.id))));
    for (i, _) in r.flows.battery_banks.iter().enumerate() {
        for what in ["charge", "charge_grid", "discharge", "soc_pct"] { out.extend(channel(r, &format!("bank{i}_{what}"))); }
    }
    out
}

fn column(v: &[f32], n: usize) -> Option<Vec<f64>> { (v.len() == n).then(|| v.iter().map(|&x| f64::from(x)).collect()) }

/// Hourly values in the channel's stored unit, one per simulation hour; `None` when the run has no such channel.
pub fn values(r: &SimResult, w: Option<&Weather>, key: &str) -> Option<Vec<f64>> {
    let n = r.hourly.unix_mid.len();
    let (fl, h) = (&r.flows, &r.hourly);
    let weather = |f: fn(&solarcraft_weather::Hour) -> f64| w.filter(|w| w.hours.len() == n).map(|w| w.hours.iter().map(f).collect::<Vec<_>>());
    match key {
        "ghi_w_m2" => weather(|x| x.ghi),
        "dni_w_m2" => weather(|x| x.dni),
        "dhi_w_m2" => weather(|x| x.dhi),
        "temp_air_c" => weather(|x| x.temp_air),
        "wind_m_s" => weather(|x| x.wind),
        "poa_w_m2" => column(&h.poa_w_m2, n),
        "t_cell_c" => column(&h.t_cell_c, n),
        "pv_dc" => column(&fl.pv_dc, n),
        "pv_ac" => column(&fl.pv_ac, n),
        "inverter_ac_gross" => column(&fl.inverter_ac_gross, n),
        "inverter_ac_net" => column(&fl.inverter_ac_net, n),
        "clipped" => column(&fl.clipped, n),
        "curtailed" => column(&fl.curtailed, n),
        "load" => column(&fl.load, n),
        "load_served" => column(&fl.load_served, n),
        "unserved" => column(&fl.unserved, n),
        "pv_to_load" => column(&fl.pv_to_load, n),
        "battery_to_load" => column(&fl.battery_to_load, n),
        "grid_to_load" => column(&fl.grid_to_load, n),
        "generator_to_load" => column(&fl.generator_to_load, n),
        "ev_to_load" => column(&fl.ev_to_load, n),
        "ev_to_grid" => column(&fl.ev_to_grid, n),
        "batt_charge" => column(&fl.batt_charge, n),
        "batt_charge_grid" => column(&fl.batt_charge_grid, n),
        "batt_discharge" => column(&fl.batt_discharge, n),
        "batt_to_grid" => column(&fl.batt_to_grid, n),
        "soc_pct" => column(&fl.soc_pct, n),
        "backup_wh" => column(&fl.backup_wh, n),
        "self_wh" => column(&fl.self_wh, n),
        "grid_services_wh" => column(&fl.grid_services_wh, n),
        "import" => column(&fl.import, n),
        "export" => column(&fl.export, n),
        "generator" => column(&fl.generator, n),
        "generator_charge" => column(&fl.generator_charge, n),
        "ac_cable_loss" => column(&fl.ac_cable_loss, n),
        "dc_cable_loss" => column(&h.dc_cable_wh, n),
        "ev_charging" => column(&h.ev_wh, n),
        "ev_discharge" => column(&h.ev_discharge_wh, n),
        "heating" => column(&h.heating_wh, n),
        "heat_store_kwh" => column(&h.heat_store_kwh, n),
        "tank_top_c" => column(&h.tank_top_c, n),
        "tank_bottom_c" => column(&h.tank_bottom_c, n),
        "outage_h" => (fl.outage.len() == n).then(|| fl.outage.iter().map(|&o| if o { 1.0 } else { 0.0 }).collect()),
        "residual" => column(&fl.residual, n),
        _ => {
            if let Some(id) = key.strip_prefix("consumer_load:") {
                return column(&h.consumer_loads.iter().find(|load| load.id == id)?.wh, n);
            }
            let (index, what) = key.strip_prefix("bank")?.split_once('_')?;
            let bank = fl.battery_banks.get(index.parse::<usize>().ok()?)?;
            match what {
                "charge" => column(&bank.charge_wh, n), "charge_grid" => column(&bank.charge_grid_wh, n),
                "discharge" => column(&bank.discharge_wh, n), "soc_pct" => column(&bank.soc_pct, n),
                _ => None,
            }
        }
    }
}

/// Simulation hour indices in chronological order of the local reference year.
pub fn local_order(r: &SimResult) -> Vec<usize> {
    let n = r.hourly.unix_mid.len();
    let mut order: Vec<usize> = (0..n).collect();
    if r.local_hour.len() == n { order.sort_by_key(|&k| r.local_hour[k]); }
    order
}

/// Hour of the reference year (0..8760) of a simulation hour.
pub fn local_hour(r: &SimResult, k: usize) -> u32 { r.local_hour.get(k).copied().unwrap_or(k as u32) % 8760 }

/// A channel as a 365 × 24 grid (day of the local reference year × hour of day).
/// Hours the run does not cover stay at zero.
pub fn grid(r: &SimResult, series: &[f64], scale: f64) -> Vec<[f64; 24]> {
    let mut out = vec![[0.0; 24]; 365];
    for (k, &value) in series.iter().enumerate() {
        let hour = local_hour(r, k) as usize;
        out[hour / 24][hour % 24] = value * scale;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_keys_are_unique() {
        let mut keys: Vec<_> = CHANNELS.iter().map(|ch| ch.0).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), CHANNELS.len());
        assert!(DEFAULT_EXPORT.iter().all(|key| CHANNELS.iter().any(|ch| ch.0 == *key)));
    }
}
