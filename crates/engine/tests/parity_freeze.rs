// SPDX-License-Identifier: GPL-3.0-or-later
//! Results of the storage, island, outage and heat-pump paths are frozen bit for bit. The optional
//! models added for ELEC-007/008/012, STO-001/003/008/010/012, ECO-012 and SIM-016 (voltage
//! efficiency curves, transformer, system consumption, charge controller, cell models, transfer
//! time, cooling, start fuel, inverter replacement estimate) are off by default and must not move
//! any of these numbers. Baselines were captured before those models existed.
use solarcraft_engine::simulate;
use solarcraft_model::demand::{Heating, IslandPlan};
use solarcraft_model::equipment::{BatteryInverterSpec, BatterySpec, GeneratorSpec, InverterSpec, Provenance};
use solarcraft_model::plant::{BatteryModel, Coupling, EnergyUse, GridService, LoadProfile, Outage, Storage, SyntheticProfile};
use solarcraft_model::workflow::SystemType;
use solarcraft_model::Project;
use solarcraft_pv::{irradiance as irr, spa};
use solarcraft_weather::{Hour, Provenance as WeatherProvenance, Weather};

fn weather() -> Weather {
    let (lat, lon) = (47.0, 8.0);
    let obs = spa::Observer::new(lat, lon, 0.0);
    let start = solarcraft_pv::days_from_civil(2025, 1, 1) * 86400;
    let hours = (0..8760).map(|h| {
        let t = start + h * 3600 + 1800;
        let sp = spa::solar_position(t as f64, &obs, 69.0);
        let ghi = irr::clearsky_haurwitz(sp.apparent_zenith) * if h % 7 == 0 { 0.3 } else { 1.0 };
        let (dni, dhi) = irr::erbs(ghi, sp.apparent_zenith, irr::dni_extra(solarcraft_pv::day_of_year_utc(t as f64) as f64, 1366.1));
        Hour { unix_mid: t, unix_start: None, ghi, dni, dhi, temp_air: 8.0 + 14.0 * ((h as f64 / 24.0 - 100.0) * std::f64::consts::TAU / 365.0).sin() + 4.0 * ((h as f64 / 24.0 - 15.0) * std::f64::consts::TAU / 24.0).sin(), wind: 2.0, pressure: 101325.0 }
    }).collect();
    Weather { latitude: lat, longitude: lon, elevation: 0.0, horizon_applied: false, provenance: WeatherProvenance { provider: "synthetic".into(), dataset: "Haurwitz".into(), url: String::new(), retrieved_unix: 0, licence: "test".into(), notes: vec![] }, hours }
}

fn storage(battery_id: String, coupling: Coupling, model: BatteryModel) -> Storage {
    Storage {
        battery_id, units: 1, coupling, model, soc_min_pct: 10.0, soc_max_pct: 100.0, initial_soc_pct: 50.0, backup_reserve_pct: 20.0, grid_services_pct: 0.0,
        charge_priority: vec![EnergyUse::Backup, EnergyUse::SelfConsumption, EnergyUse::GridServices],
        grid_charge_backup: false, grid_service: GridService::None, outages: vec![], generator_id: None,
        timed_charge: None, timed_discharge: None, strategy: Default::default(),
    }
}

fn base(kwp: f64) -> Project {
    let mut p = Project::new("freeze2", "Freeze", 47.0, 8.0);
    p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(kwp)).unwrap();
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
    p.loads.profile = LoadProfile::Synthetic { profile: SyntheticProfile::Residential };
    p.loads.annual_kwh = 4200.0;
    p
}

fn hybrid_outage() -> Project {
    let mut p = base(6.0);
    let battery = BatterySpec::generic_lfp(10.0);
    let id = battery.id.clone();
    p.library.batteries.push(battery);
    let mut inverter = InverterSpec::generic_hybrid(5.0);
    inverter.id = "hybrid".into();
    inverter.standby_w = Some(8.0);
    p.library.inverters.push(inverter);
    p.set_by_pointer("/arrays/0/inverter_id", serde_json::json!("hybrid")).unwrap();
    solarcraft_model::derive::derive(&mut p);
    let unit = solarcraft_model::derive::electrical(&p).inverters[0].id.clone();
    let mut st = storage(id, Coupling::DcHybrid { unit_id: unit }, BatteryModel::Detailed);
    st.outages = vec![Outage { start_hour: 172 * 24 + 6, hours: 30 }, Outage { start_hour: 300 * 24, hours: 5 }];
    st.grid_charge_backup = true;
    p.storage = Some(st);
    p
}

fn ac_peak() -> Project {
    let mut p = base(8.0);
    let battery = BatterySpec::generic_lfp(12.0);
    let id = battery.id.clone();
    p.library.batteries.push(battery);
    let mut bi = BatteryInverterSpec::generic(5.0);
    bi.id = "ac".into();
    p.library.battery_inverters.push(bi);
    let mut st = storage(id, Coupling::AcCoupled { battery_inverter_id: "ac".into() }, BatteryModel::Detailed);
    st.grid_services_pct = 30.0;
    st.grid_service = GridService::PeakShaving { import_limit_kw: 1.0 };
    st.outages = vec![Outage { start_hour: 100 * 24 + 18, hours: 8 }];
    p.storage = Some(st);
    p
}

fn offgrid_generator() -> Project {
    let mut p = base(4.0);
    p.workflow.system = SystemType::OffGridGenerator;
    p.loads.profile = LoadProfile::Synthetic { profile: SyntheticProfile::Flat };
    p.loads.annual_kwh = 3000.0;
    let battery = BatterySpec::generic_lfp(10.0);
    let id = battery.id.clone();
    p.library.batteries.push(battery);
    let mut bi = BatteryInverterSpec::generic(6.0);
    bi.id = "ac".into();
    p.library.battery_inverters.push(bi);
    p.library.generators.push(GeneratorSpec { id: "gen".into(), manufacturer: "Fixture".into(), model: "gen".into(), provenance: Provenance::User, catalog_ref: None,
        rated_va: 3000.0, max_va: 3000.0, phases: 1, voltage_v: 230.0, fuel_curve: vec![[0.0, 0.3], [1.0, 1.2]], fuel_unit: "L".into(), datasheet_ref: String::new() });
    p.island_plan = Some(IslandPlan { minimum_generator_pct: 30.0, minimum_run_hours: 2, charge_battery: true, start_soc_pct: 20.0, stop_soc_pct: 80.0,
        fuel_price: 1.2, fuel_escalation_pct: 2.0, generator_investment: 3000.0, generator_replacement_year: 8, generator_replacement_cost: 0.0,
        estimate_replacements: true, reference_fuel_per_kwh: None, extras: None });
    p.economics.horizon_years = 20;
    p.economics.inverter_replacement_year = 10;
    p.economics.inverter_replacement_cost = 0.0;
    let mut st = storage(id, Coupling::AcCoupled { battery_inverter_id: "ac".into() }, BatteryModel::Simple);
    st.generator_id = Some("gen".into());
    st.initial_soc_pct = 60.0;
    p.storage = Some(st);
    p
}

fn heat_pump() -> Project {
    let mut p = base(5.0);
    p.heating = Some(Heating { setpoint_c: 20.0, heat_loss_kw_per_k: 0.25, thermal_kw: 5.0, cutoff_c: -10.0, cop_at_0c: 3.0, cop_at_10c: 4.0, resistance_backup_kw: 2.0 });
    p
}

fn collect(v: &serde_json::Value, out: &mut Vec<u64>) {
    match v {
        serde_json::Value::Number(n) => out.push(n.as_f64().unwrap_or(0.0).to_bits()),
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect(x, out)),
        serde_json::Value::Object(o) => o.values().for_each(|x| collect(x, out)),
        _ => {}
    }
}

/// FNV-1a over every number in the balance, the ledgers, the finance blocks and the hourly flow sums.
fn digest(p: &Project) -> (u64, usize) {
    let r = simulate(p, &weather(), "h", None, |_| true).unwrap();
    let mut bits = vec![];
    for v in [serde_json::to_value(&r.balance).unwrap(), serde_json::to_value(&r.energy_ledger).unwrap(), serde_json::to_value(&r.finance).unwrap(),
        serde_json::to_value(&r.island_finance).unwrap(), serde_json::to_value(&r.heating).unwrap(), serde_json::to_value(&r.annual).unwrap()] { collect(&v, &mut bits); }
    let f = &r.flows;
    for s in [&f.pv_dc, &f.load_served, &f.import, &f.export, &f.unserved, &f.soc_pct, &f.batt_discharge, &f.generator, &f.residual] {
        bits.push(s.iter().map(|x| f64::from(*x)).sum::<f64>().to_bits());
        bits.push(s.iter().enumerate().map(|(i, x)| f64::from(*x) * (i % 97) as f64).sum::<f64>().to_bits());
    }
    let mut h = 0xcbf29ce484222325u64;
    for b in &bits { for byte in b.to_le_bytes() { h ^= u64::from(byte); h = h.wrapping_mul(0x100000001b3); } }
    (h, bits.len())
}

#[test]
fn unused_models_leave_no_trace_in_saved_projects() {
    for p in [hybrid_outage(), ac_peak(), offgrid_generator(), heat_pump()] {
        let json = serde_json::to_string(&p).unwrap();
        for key in ["plant_extras", "voltage_efficiency", "cell_model", "charge_controller", "extras", "grid_forming"] {
            assert!(!json.contains(key), "{key} must not be serialised when unused");
        }
    }
}

#[test]
fn storage_island_and_heat_pump_paths_are_frozen() {
    let got: Vec<(u64, usize)> = [hybrid_outage(), ac_peak(), offgrid_generator(), heat_pump()].iter().map(digest).collect();
    if std::env::var("PRINT_BASELINE").is_ok() { println!("BASELINE {got:?}"); }
    assert_eq!(got, BASELINE);
}

// Re-recorded when the CEC module fit adopted SAM's temperature-equation constant (annual AC −0.005 to −0.008 %).
const BASELINE: [(u64, usize); 4] = [(7658287787910056002, 323), (15378689181783546729, 323), (2592643589583619006, 330), (17767099888116327337, 328)];
