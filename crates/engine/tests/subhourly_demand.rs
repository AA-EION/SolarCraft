// SPDX-License-Identifier: GPL-3.0-or-later
//! ECO-003: with a 15-minute metered load series and a demand interval, the demand charge follows
//! the 15-minute peak. Without the interval, or with an hourly series, nothing changes.
use solarcraft_engine::simulate;
use solarcraft_model::plant::{CapacityTariff, LoadProfile};
use solarcraft_model::Project;
use solarcraft_pv::{irradiance as irr, spa};
use solarcraft_weather::{Hour, Provenance, Weather};

fn weather(lat: f64, lon: f64) -> Weather {
    let obs = spa::Observer::new(lat, lon, 0.0);
    let start = solarcraft_pv::days_from_civil(2025, 1, 1) * 86400;
    let hours = (0..8760).map(|h| {
        let t = start + h * 3600 + 1800;
        let sp = spa::solar_position(t as f64, &obs, 69.0);
        let ghi = irr::clearsky_haurwitz(sp.apparent_zenith);
        let (dni, dhi) = irr::erbs(ghi, sp.apparent_zenith, irr::dni_extra(solarcraft_pv::day_of_year_utc(t as f64) as f64, 1366.1));
        Hour { unix_mid: t, unix_start: None, ghi, dni, dhi, temp_air: 12.0, wind: 2.0, pressure: 101325.0 }
    }).collect();
    Weather { latitude: lat, longitude: lon, elevation: 0.0, horizon_applied: false, provenance: Provenance { provider: "synthetic".into(), dataset: "Haurwitz".into(), url: String::new(), retrieved_unix: 0, licence: "test".into(), notes: vec![] }, hours }
}

fn project(step: u32, interval: Option<u32>) -> Project {
    let mut p = Project::new("sub", "Sub", 47.0, 8.0);
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
    let per_hour = 60 / step;
    p.loads.profile = LoadProfile::Series { blob: "x".into(), name: "meter".into(), step_minutes: step, values: 8760 * per_hour as usize, local_year: None };
    p.tariff.demand_charge_per_kw_month = 10.0;
    p.tariff.capacity = Some(CapacityTariff { demand_interval_minutes: interval, ..Default::default() });
    p
}

/// 0.1 kWh per quarter hour (0.4 kW) with a 3 kWh quarter-hour burst (12 kW) at 19:15 on the 15th of every month.
fn quarter_hourly() -> Vec<f64> {
    let mut v = vec![0.1; 8760 * 4];
    for day in [14usize, 45, 73, 104, 134, 165, 195, 226, 257, 287, 318, 348] { v[(day * 24 + 19) * 4 + 1] = 3.0; }
    v
}

#[test]
fn quarter_hour_demand_exceeds_the_hourly_demand_and_the_default_is_unchanged() {
    let w = weather(47.0, 8.0);
    let series = quarter_hourly();
    let hourly: Vec<f64> = series.chunks(4).map(|c| c.iter().sum()).collect();

    let off = simulate(&project(15, None), &w, "h", Some(&series), |_| true).unwrap();
    let on = simulate(&project(15, Some(15)), &w, "h", Some(&series), |_| true).unwrap();
    let hourly_series = simulate(&project(60, Some(15)), &w, "h", Some(&hourly), |_| true).unwrap();
    let (off, on, flat) = (off.finance.unwrap(), on.finance.unwrap(), hourly_series.finance.unwrap());
    // Hourly series with an interval set: not resolvable, billed on the hourly import (and warned about).
    let base_hourly = simulate(&project(60, None), &w, "h", Some(&hourly), |_| true).unwrap().finance.unwrap();
    assert_eq!(flat.bill_with.demand.to_bits(), base_hourly.bill_with.demand.to_bits());
    // The burst hour carries 3.3 kWh: hourly peak 3.3 kW, 15-minute peak 12 kW (no PV in the evening).
    assert!(on.bill_with.demand > off.bill_with.demand * 2.0, "{} vs {}", on.bill_with.demand, off.bill_with.demand);
    assert!((on.bill_without.demand - 12.0 * 12.0 * 10.0).abs() < 1.0, "without plant: {}", on.bill_without.demand);
    // Only demand and totals move; energy charges and import energy are identical.
    assert_eq!(on.bill_with.energy.to_bits(), off.bill_with.energy.to_bits());
    assert!((on.bill_with.total - off.bill_with.total - (on.bill_with.demand - off.bill_with.demand)).abs() < 1e-6);
    assert_eq!(on.bill_with.import_kwh.to_bits(), off.bill_with.import_kwh.to_bits());
}

#[test]
fn an_unresolvable_interval_is_reported() {
    let w = weather(47.0, 8.0);
    let hourly: Vec<f64> = vec![0.4; 8760];
    let r = simulate(&project(60, Some(15)), &w, "h", Some(&hourly), |_| true).unwrap();
    assert!(r.warnings.iter().any(|n| n.code == "DEMAND_INTERVAL_HOURLY"));
    let r = simulate(&project(60, None), &w, "h", Some(&hourly), |_| true).unwrap();
    assert!(!r.warnings.iter().any(|n| n.code == "DEMAND_INTERVAL_HOURLY"));
}

#[test]
fn net_metering_bills_use_the_quarter_hour_demand_too() {
    use solarcraft_model::plant::{ExportCompensation, NetMeteringPeriod, NetMeteringTerms};
    let w = weather(47.0, 8.0);
    let series = quarter_hourly();
    let net = |interval: Option<u32>| {
        let mut p = project(15, interval);
        p.tariff.export = ExportCompensation::NetMetering { surplus_price: 0.0 };
        p.tariff.net_metering = Some(NetMeteringTerms { period: NetMeteringPeriod::Annual, rollover: false, zone_rates: vec![],
            savings_degradation: None, credit_cap: None, use_inverter_net: false, minimum: None });
        simulate(&p, &w, "h", Some(&series), |_| true).unwrap()
    };
    let (off, on) = (net(None), net(Some(15)));
    assert!(!on.warnings.iter().any(|n| n.code == "DEMAND_INTERVAL_HOURLY"));
    let (off, on) = (off.finance.unwrap(), on.finance.unwrap());
    assert!((on.bill_without.demand - 12.0 * 12.0 * 10.0).abs() < 1.0, "without plant: {}", on.bill_without.demand);
    assert!(on.bill_with.demand > off.bill_with.demand * 2.0, "{} vs {}", on.bill_with.demand, off.bill_with.demand);
    // Only demand and totals move.
    assert!((on.bill_with.total - off.bill_with.total - (on.bill_with.demand - off.bill_with.demand)).abs() < 1e-6);
    assert_eq!(on.bill_with.export_credit.to_bits(), off.bill_with.export_credit.to_bits());
}

#[test]
fn the_site_meter_uses_the_quarter_hour_demand_beside_consumer_meters() {
    use solarcraft_model::plant::{Consumer, ConsumerLoad, ConsumerTariff, SyntheticProfile};
    let w = weather(47.0, 8.0);
    let series = quarter_hourly();
    let metered = |interval: Option<u32>| {
        let mut p = project(15, interval);
        p.consumer_loads.push(ConsumerLoad { id: "shop".into(), name: "Shop".into(), profile: LoadProfile::Synthetic { profile: SyntheticProfile::Office }, annual_kwh: 2000.0 });
        p.tariff.consumer_rates.push(ConsumerTariff { consumer: Consumer::Custom("shop".into()), name: "Shop".into(), import_price: 0.2, fixed_per_month: 0.0,
            demand_charge_per_kw_month: 0.0, demand_minimum: None, zones: None, catalog_ref: None, net_metering: None });
        simulate(&p, &w, "h", Some(&series), |_| true).unwrap()
    };
    let (off, on) = (metered(None), metered(Some(15)));
    assert!(!on.warnings.iter().any(|n| n.code == "DEMAND_INTERVAL_HOURLY"));
    let (off, on) = (off.finance.unwrap(), on.finance.unwrap());
    // The 12 kW quarter-hour bursts stay on the site meter (the shop is closed at 19:15).
    assert!((on.bill_without.demand - 12.0 * 12.0 * 10.0).abs() < 1.0, "without plant: {}", on.bill_without.demand);
    assert!(on.bill_with.demand > off.bill_with.demand * 2.0, "{} vs {}", on.bill_with.demand, off.bill_with.demand);
    assert!((on.bill_with.total - off.bill_with.total - (on.bill_with.demand - off.bill_with.demand)).abs() < 1e-6);
    assert_eq!(on.consumers.len(), 2);
    assert!((on.consumers.iter().map(|m| m.bill_with.total).sum::<f64>() - on.bill_with.total).abs() < 1e-6);
}
