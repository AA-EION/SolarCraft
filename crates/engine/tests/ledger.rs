// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline engine tests on synthetic clear-sky weather (no network).
use solarcraft_engine::simulate;
use solarcraft_model::Project;
use solarcraft_pv::{irradiance as irr, spa};
use solarcraft_weather::{Hour, Provenance, Weather};

fn synthetic(lat: f64, lon: f64) -> Weather {
    let obs = spa::Observer::new(lat, lon, 0.0);
    let start = solarcraft_pv::days_from_civil(2025, 1, 1) * 86400;
    let hours = (0..8760).map(|h| {
        let t = start + h * 3600 + 1800;
        let sp = spa::solar_position(t as f64, &obs, 69.0);
        let ghi = irr::clearsky_haurwitz(sp.apparent_zenith) * if h % 7 == 0 { 0.3 } else { 1.0 };
        let (dni, dhi) = irr::erbs(ghi, sp.apparent_zenith, irr::dni_extra(solarcraft_pv::day_of_year_utc(t as f64) as f64, 1366.1));
        Hour { unix_mid: t, unix_start: None, ghi, dni, dhi, temp_air: 15.0 + 10.0 * ((h as f64 / 24.0 - 15.0) * std::f64::consts::TAU / 24.0).sin(), wind: 2.0, pressure: 101325.0 }
    }).collect();
    Weather { latitude: lat, longitude: lon, elevation: 0.0, horizon_applied: false, provenance: Provenance { provider: "synthetic".into(), dataset: "Haurwitz".into(), url: String::new(), retrieved_unix: 0, licence: "test".into(), notes: vec![] }, hours }
}

fn project(lat: f64, lon: f64, kwp: f64) -> Project {
    let mut p = Project::new("t", "t", lat, lon);
    p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(kwp)).unwrap();
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
    p
}

#[test]
fn ledger_closes_and_is_consistent() {
    for (lat, lon) in [(52.52, 13.405), (4.711, -74.072), (-33.87, 151.2)] {
        let r = simulate(&project(lat, lon, 10.0), &synthetic(lat, lon), "h", None, |_| true).unwrap();
        assert!(r.manifest.ledger_closure_error_kwh.abs() < 1e-6, "closure {}", r.manifest.ledger_closure_error_kwh);
        let monthly: f64 = r.monthly.iter().map(|m| m.ac_kwh).sum();
        let inverter_months: f64 = r.electrical.iter().flat_map(|u| u.monthly_net_ac_kwh).sum();
        assert!((inverter_months - monthly).abs() < 1e-6);
        let poa: f64 = r.array_irradiation[0].poa_kwh_m2.iter().sum();
        assert!((poa - r.annual.poa_kwh_m2).abs() < 1e-6);
        assert!((monthly - r.annual.ac_kwh).abs() < 1e-6 * r.annual.ac_kwh.max(1.0));
        let hourly: f64 = r.hourly.ac_w.iter().map(|&v| v as f64).sum::<f64>() / 1000.0;
        assert!((hourly - r.annual.ac_kwh).abs() / r.annual.ac_kwh < 1e-4);
        assert!(r.annual.performance_ratio > 0.7 && r.annual.performance_ratio < 0.95, "PR {}", r.annual.performance_ratio);
        // Every loss stage is a non-gain except irradiance level (can be + at high irradiance).
        for s in r.energy_ledger.iter().skip(2) { assert!(s.delta <= 1e-6 || s.key == "night", "{} {}", s.key, s.delta); }
    }
}

#[test]
fn clipping_appears_when_inverter_is_undersized() {
    let mut p = project(40.4, -3.7, 10.0);
    p.set_mode(solarcraft_model::DesignMode::Detailed);
    p.library.ensure_inverter(solarcraft_model::equipment::InverterSpec::generic(6.0));
    p.set_by_pointer("/arrays/0/inverter_id", serde_json::json!("generic-inv-6kw")).unwrap();
    let r = simulate(&p, &synthetic(40.4, -3.7), "h", None, |_| true).unwrap();
    let clip = r.energy_ledger.iter().find(|s| s.key == "clipping").unwrap();
    assert!(clip.delta < -50.0, "expected clipping, got {}", clip.delta);
}

#[test]
fn cancellation_and_errors() {
    let w = synthetic(40.4, -3.7);
    assert_eq!(simulate(&project(40.4, -3.7, 5.0), &w, "h", None, |f| f < 0.5).unwrap_err().0, "cancelled");
    let mut p = project(40.4, -3.7, 5.0);
    p.weather = None;
    assert!(simulate(&p, &w, "h", None, |_| true).unwrap_err().0.contains("WEATHER_MISSING"));
}

#[test]
fn deterministic() {
    let w = synthetic(4.711, -74.072);
    let p = project(4.711, -74.072, 5.0);
    let a = simulate(&p, &w, "h", None, |_| true).unwrap();
    let b = simulate(&p, &w, "h", None, |_| true).unwrap();
    assert_eq!(serde_json::to_string(&a.annual).unwrap(), serde_json::to_string(&b.annual).unwrap());
}

fn with_roof(lat: f64, lon: f64, chimney_h: Option<f64>) -> Project {
    let mut p = project(lat, lon, 10.0);
    let obstacles = if chimney_h.is_some() { serde_json::json!([[[4.6, 1.0], [5.4, 1.0], [5.4, 1.8], [4.6, 1.8]]]) } else { serde_json::json!([]) };
    let heights = chimney_h.map_or(serde_json::json!([]), |h| serde_json::json!([h]));
    p.set_by_pointer("/arrays/0/roof", serde_json::json!({
        "face": {"outline": [[0.0, 0.0], [10.0, 0.0], [10.0, 6.0], [0.0, 6.0]], "obstacles": obstacles, "obstacle_heights": heights},
        "params": {"module_length": 0.0, "module_width": 0.0, "orientation": "best", "gap_x": 0.02, "gap_y": 0.02, "setback": 0.3, "obstacle_clearance": 0.2, "search_step": 0.05},
        "modules": [], "orientation": "best", "inputs_key": ""})).unwrap();
    p
}

fn shading_loss(r: &solarcraft_engine::SimResult) -> f64 {
    -r.irradiance_ledger.iter().find(|s| s.key == "shading").unwrap().delta_pct
}

#[test]
fn chimney_shading_is_counted_and_grows_with_height() {
    let (lat, lon) = (40.4, -3.7);
    let w = synthetic(lat, lon);
    let none = simulate(&with_roof(lat, lon, None), &w, "h", None, |_| true).unwrap();
    assert!(shading_loss(&none).abs() < 1e-9);
    let low = simulate(&with_roof(lat, lon, Some(0.5)), &w, "h", None, |_| true).unwrap();
    let tall = simulate(&with_roof(lat, lon, Some(2.5)), &w, "h", None, |_| true).unwrap();
    let (l, t) = (shading_loss(&low), shading_loss(&tall));
    println!("chimney shading loss: 0.5 m -> {l:.2} %, 2.5 m -> {t:.2} %");
    assert!(l > 0.0 && t > l && t < 30.0, "low {l} % tall {t} %");
    assert!(tall.manifest.ledger_closure_error_kwh.abs() < 1e-6);
    assert!(tall.warnings.iter().any(|n| n.code == "NEAR_SHADING"));
    let a = &with_roof(lat, lon, Some(2.5)).arrays[0];
    let obs = spa::Observer::new(lat, lon, 0.0);
    let sun: Vec<_> = w.hours.iter().map(|h| spa::solar_position(h.unix_mid as f64, &obs, 69.0)).collect();
    let s = solarcraft_engine::near_shading(a, &sun).unwrap();
    assert!(s.beam_shaded.iter().all(|f| (0.0..=1.0).contains(f)) && s.diffuse_factor > 0.5 && s.diffuse_factor <= 1.0, "svf {}", s.diffuse_factor);
}


fn dispatch_fixture(coupling: solarcraft_model::plant::Coupling) -> Project {
    use solarcraft_model::equipment::{BatteryInverterSpec, BatterySpec, Converter};
    use solarcraft_model::plant::{BatteryModel, EnergyUse, GridService, Storage};

    let mut project = Project::new("dispatch", "Dispatch", 4.7, -74.0);
    let mut battery = BatterySpec::generic_lfp(20.0);
    battery.roundtrip_efficiency = 1.0;
    battery.self_discharge_pct_per_month = 0.0;
    battery.converter = Some(Converter {
        p_rated_w: 5000.0,
        p_charge_max_w: 2000.0,
        p_discharge_max_w: 5000.0,
        efficiency_curve: vec![[0.0, 1.0], [1.0, 1.0]],
        standby_w: 0.0,
    });
    let battery_id = battery.id.clone();
    project.library.batteries.push(battery);
    let mut inverter = BatteryInverterSpec::generic(5.0);
    inverter.id = "ac".into();
    inverter.standby_w = 0.0;
    inverter.efficiency_curve = vec![[0.0, 1.0], [1.0, 1.0]];
    project.library.battery_inverters.push(inverter);
    project.storage = Some(Storage {
        battery_id, units: 1, coupling, model: BatteryModel::Simple,
        soc_min_pct: 5.0, soc_max_pct: 100.0, initial_soc_pct: 100.0,
        backup_reserve_pct: 0.0, grid_services_pct: 50.0,
        charge_priority: vec![EnergyUse::Backup, EnergyUse::SelfConsumption, EnergyUse::GridServices],
        grid_charge_backup: false,
        grid_service: GridService::ExportWindow { start_hour: 0, end_hour: 24, power_kw: 4.0 },
        outages: vec![], generator_id: None, timed_charge: None, timed_discharge: None, strategy: Default::default(),
    });
    project
}

#[test]
fn overlapping_discharge_shares_one_converter_limit() {
    use solarcraft_engine::energy::dispatch;
    use solarcraft_model::plant::Coupling;
    let project = dispatch_fixture(Coupling::AcCoupled { battery_inverter_id: "ac".into() });
    let result = dispatch(&project, &[], &[4000.0], &[1], 1.0).unwrap();
    assert_eq!(result.flows.batt_discharge[0], 5000.0);
    assert_eq!(result.flows.export[0], 1000.0);
    assert!(result.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn integrated_converter_keeps_its_charge_rating() {
    use solarcraft_engine::energy::{dispatch, UnitInput};
    use solarcraft_model::equipment::InverterSpec;
    use solarcraft_model::plant::Coupling;
    let mut project = dispatch_fixture(Coupling::Integrated);
    project.storage.as_mut().unwrap().initial_soc_pct = 5.0;
    let mut inverter = InverterSpec::generic(5.0);
    inverter.efficiency_curve = vec![[0.0, 1.0], [1.0, 1.0]];
    let unit = UnitInput { id: "pv", spec: &inverter, dc_w: vec![5000.0], v_dc: vec![350.0] , ac_cap_w: vec![] };
    let result = dispatch(&project, &[unit], &[0.0], &[1], 1.0).unwrap();
    assert_eq!(result.flows.batt_charge[0], 2000.0);
    assert_eq!(result.flows.export[0], 3000.0);
    assert!(result.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn hybrid_ac_meters_distinguish_active_battery_output_from_idle_draw() {
    use solarcraft_engine::energy::{dispatch, UnitInput};
    use solarcraft_model::equipment::InverterSpec;
    use solarcraft_model::plant::{Coupling, GridService};

    let mut project = dispatch_fixture(Coupling::DcHybrid { unit_id: "pv".into() });
    project.storage.as_mut().unwrap().grid_service = GridService::None;
    let mut inverter = InverterSpec::generic_hybrid(5.0);
    inverter.night_w = 5.0;
    inverter.standby_w = Some(3.0);
    inverter.efficiency_curve = vec![[0.0, 1.0], [1.0, 1.0]];
    inverter.battery_port.as_mut().unwrap().dc_dc_efficiency = 1.0;
    let unit = UnitInput { id: "pv", spec: &inverter, dc_w: vec![0.0, 0.0, 50.0], v_dc: vec![0.0, 0.0, 350.0] , ac_cap_w: vec![] };
    let result = dispatch(&project, &[unit], &[100.0, 0.0, 0.0], &[0, 1, 12], 1.0).unwrap();
    assert_eq!(result.flows.inverter_ac_gross, [100.0, 0.0, 0.0]);
    assert_eq!(result.flows.inverter_ac_net, [100.0, -5.0, -3.0]);
    assert_eq!(result.flows.import, [0.0, 5.0, 3.0]);
    assert_eq!(result.flows.grid_to_load, [0.0; 3]);
    assert!((result.balance.standby_kwh - 0.008).abs() < 1e-12);
    assert!(result.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn customer_load_sources_and_unserved_demand_reconcile() {
    use solarcraft_engine::energy::dispatch;
    use solarcraft_model::equipment::{GeneratorSpec, Provenance};
    use solarcraft_model::plant::{Coupling, GridService, Outage};
    let mut project = dispatch_fixture(Coupling::Integrated);
    let generator = GeneratorSpec { id: "generator".into(), manufacturer: "Fixture".into(), model: "750 W".into(), provenance: Provenance::User,
        rated_va: 750.0, max_va: 750.0, phases: 1, voltage_v: 230.0, fuel_curve: vec![[0.0, 0.0], [1.0, 0.5]],
        fuel_unit: "L".into(), catalog_ref: None, datasheet_ref: String::new() };
    let storage = project.storage.as_mut().unwrap();
    storage.initial_soc_pct = storage.soc_min_pct;
    storage.grid_service = GridService::None;
    storage.generator_id = Some(generator.id.clone());
    storage.outages = vec![Outage { start_hour: 1, hours: 1 }];
    project.library.generators.push(generator);
    project.loads.critical_fraction = 0.5;
    let result = dispatch(&project, &[], &[2000.0, 800.0], &[1, 2], 1.0).unwrap();
    let b = result.balance;
    assert_eq!(result.flows.generator_to_load, [750.0, 0.0]);
    assert_eq!(result.flows.grid_to_load, [0.0, 800.0]);
    assert_eq!(result.flows.battery_to_load, [0.0, 0.0]);
    let demand = b.pv_to_load_kwh + b.battery_to_load_kwh + b.grid_to_load_kwh + b.generator_to_load_kwh
        + b.unserved_kwh + b.shed_noncritical_kwh;
    assert!((demand - b.load_kwh).abs() < 1e-12);
    assert!((b.autarky - 750.0 / 2800.0).abs() < 1e-12);
    assert!(b.max_abs_residual_wh < 1e-6);
}

#[test]
fn timed_battery_operations_respect_windows_targets_and_converter_limits() {
    use solarcraft_engine::energy::dispatch;
    use solarcraft_model::plant::{Coupling, GridService, TimedBatteryOperation};
    let mut p = dispatch_fixture(Coupling::Integrated);
    let st = p.storage.as_mut().unwrap();
    st.initial_soc_pct = 20.0;
    st.grid_services_pct = 0.0;
    st.grid_service = GridService::None;
    st.timed_charge = Some(TimedBatteryOperation { target_soc_pct: 30.0, power_kw: 4.0, periods: vec![[22*3600, 2*3600]] });
    st.timed_discharge = Some(TimedBatteryOperation { target_soc_pct: 20.0, power_kw: 3.0, periods: vec![[12*3600, 13*3600]] });
    let r = dispatch(&p, &[], &[1000.0; 4], &[22, 23, 3, 12], 1.0).unwrap();
    assert_eq!(r.flows.batt_charge_grid[0], 2000.0);
    assert_eq!(r.flows.batt_discharge[0], 0.0);
    assert_eq!(r.flows.batt_charge_grid[1], 0.0);
    assert_eq!(r.flows.batt_discharge[3], 1000.0); // at the target, normal load dispatch resumes
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn timed_discharge_exports_only_to_the_target_and_grid_limit() {
    use solarcraft_engine::energy::dispatch;
    use solarcraft_model::plant::{Coupling, GridService, TimedBatteryOperation};
    let mut p = dispatch_fixture(Coupling::Integrated);
    let st = p.storage.as_mut().unwrap();
    st.initial_soc_pct = 50.0;
    st.grid_services_pct = 0.0;
    st.grid_service = GridService::None;
    st.timed_discharge = Some(TimedBatteryOperation { target_soc_pct: 40.0, power_kw: 4.0, periods: vec![[0, 3600]] });
    p.grid.export_limit_kw = Some(1.0);
    let r = dispatch(&p, &[], &[0.0], &[0], 1.0).unwrap();
    assert_eq!(r.flows.export[0], 1000.0);
    assert_eq!(r.flows.batt_discharge[0], 1000.0);
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}


#[test]
fn hybrid_timed_charge_at_night_respects_port_and_reconciles() {
    use solarcraft_engine::energy::{dispatch, UnitInput};
    use solarcraft_model::equipment::InverterSpec;
    use solarcraft_model::plant::{Coupling, GridService, TimedBatteryOperation};
    let mut p = dispatch_fixture(Coupling::DcHybrid { unit_id: "pv".into() });
    let st = p.storage.as_mut().unwrap();
    st.initial_soc_pct = 20.0;
    st.grid_services_pct = 0.0;
    st.grid_service = GridService::None;
    st.timed_charge = Some(TimedBatteryOperation { target_soc_pct: 80.0, power_kw: 4.0, periods: vec![[0, 3600]] });
    let mut inverter = InverterSpec::generic_hybrid(5.0);
    inverter.night_w = 0.0;
    inverter.efficiency_curve = vec![[0.0, 1.0], [1.0, 1.0]];
    let port = inverter.battery_port.as_mut().unwrap();
    port.p_charge_max_w = 1000.0;
    port.dc_dc_efficiency = 1.0;
    let unit = UnitInput { id: "pv", spec: &inverter, dc_w: vec![0.0], v_dc: vec![0.0] , ac_cap_w: vec![] };
    let r = dispatch(&p, &[unit], &[500.0], &[0], 1.0).unwrap();
    assert_eq!(r.flows.batt_charge_grid[0], 1000.0);
    assert_eq!(r.flows.batt_discharge[0], 0.0);
    assert_eq!(r.flows.import[0], 1500.0);
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}

fn multiple_battery_fixture() -> Project {
    use solarcraft_model::plant::{Coupling, GridService};
    let mut p = dispatch_fixture(Coupling::Integrated);
    let primary = p.storage.as_mut().unwrap();
    primary.initial_soc_pct = 50.0;
    primary.grid_services_pct = 0.0;
    primary.grid_service = GridService::None;

    let mut second = primary.clone();
    let mut spec = p.library.battery(&second.battery_id).unwrap().clone();
    spec.id = "second-ac-bank".into();
    spec.capacity_kwh = 10.0;
    spec.roundtrip_efficiency = 0.81;
    let converter = spec.converter.as_mut().unwrap();
    converter.p_rated_w = 2500.0;
    converter.p_charge_max_w = 750.0;
    second.battery_id = spec.id.clone();
    p.library.batteries.push(spec);
    p.additional_storage.push(second);
    p
}

#[test]
fn battery_groups_use_nominal_shares_and_close_independent_soc_ledgers() {
    use solarcraft_engine::energy::{dispatch, UnitInput};
    use solarcraft_model::equipment::InverterSpec;
    let p = multiple_battery_fixture();
    let mut inverter = InverterSpec::generic(5.0);
    inverter.night_w = 0.0;
    inverter.efficiency_curve = vec![[0.0, 1.0], [1.0, 1.0]];
    let unit = UnitInput { id: "pv", spec: &inverter, dc_w: vec![3000.0, 0.0], v_dc: vec![0.0; 2] , ac_cap_w: vec![] };
    let r = dispatch(&p, &[unit], &[0.0, 3000.0], &[12, 23], 1.0).unwrap();
    let [primary, second] = r.flows.battery_banks.as_slice() else { panic!("expected two battery meters") };
    assert_eq!(primary.charge_wh, [2000.0, 0.0]);
    assert_eq!(second.charge_wh, [750.0, 0.0]);
    assert_eq!(primary.discharge_wh, [0.0, 2000.0]);
    assert_eq!(second.discharge_wh, [0.0, 1000.0]);
    assert_eq!(primary.soc_pct, [60.0, 50.0]);
    assert!((second.soc_pct[1] - 45.63889).abs() < 1e-5);
    assert_eq!(r.flows.export, [250.0, 0.0]);
    assert_eq!(r.flows.import, [0.0, 0.0]);
    assert!(r.balance.batt_conversion_loss_kwh > 0.18);
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn battery_groups_share_export_headroom_and_keep_scheduled_grid_charges_separate() {
    use solarcraft_engine::energy::dispatch;
    use solarcraft_model::plant::TimedBatteryOperation;
    let mut p = multiple_battery_fixture();
    for bank in p.storage.iter_mut().chain(&mut p.additional_storage) {
        bank.timed_discharge = Some(TimedBatteryOperation {
            target_soc_pct: 40.0, power_kw: 1.0, periods: vec![[12 * 3600, 13 * 3600]],
        });
        bank.timed_charge = Some(TimedBatteryOperation {
            target_soc_pct: 70.0, power_kw: 1.0, periods: vec![[22 * 3600, 2 * 3600]],
        });
    }
    p.grid.export_limit_kw = Some(1.2);
    let r = dispatch(&p, &[], &[0.0; 2], &[12, 23], 1.0).unwrap();
    let [primary, second] = r.flows.battery_banks.as_slice() else { panic!("expected two battery meters") };
    assert_eq!(primary.discharge_wh, [1000.0, 0.0]);
    assert_eq!(second.discharge_wh, [200.0, 0.0]);
    assert_eq!(primary.charge_grid_wh, [0.0, 1000.0]);
    assert_eq!(second.charge_grid_wh, [0.0, 750.0]);
    assert_eq!(r.flows.export, [1200.0, 0.0]);
    assert_eq!(r.flows.import, [0.0, 1750.0]);
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn parallel_integrated_units_scale_converter_power() {
    use solarcraft_engine::energy::dispatch;
    use solarcraft_model::plant::{Coupling, TimedBatteryOperation};
    let mut p = dispatch_fixture(Coupling::Integrated);
    let bank = p.storage.as_mut().unwrap();
    bank.units = 2;
    bank.initial_soc_pct = 30.0;
    bank.timed_charge = Some(TimedBatteryOperation {
        target_soc_pct: 70.0, power_kw: 5.0, periods: vec![[0, 3600]],
    });
    let r = dispatch(&p, &[], &[0.0], &[0], 1.0).unwrap();
    assert_eq!(r.flows.batt_charge_grid, [4000.0]);
    assert_eq!(r.flows.soc_pct, [40.0]);
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}

fn mixed_battery_fixture() -> (Project, solarcraft_model::equipment::InverterSpec) {
    use solarcraft_model::equipment::InverterSpec;
    use solarcraft_model::plant::Coupling;
    let mut p = multiple_battery_fixture();
    p.additional_storage[0].coupling = Coupling::DcHybrid { unit_id: "pv".into() };
    let mut inverter = InverterSpec::generic_hybrid(5.0);
    inverter.night_w = 0.0;
    inverter.efficiency_curve = vec![[0.0, 1.0], [1.0, 1.0]];
    let port = inverter.battery_port.as_mut().unwrap();
    port.p_charge_max_w = 1000.0;
    port.p_discharge_max_w = 1200.0;
    port.dc_dc_efficiency = 1.0;
    (p, inverter)
}

#[test]
fn mixed_battery_fleet_uses_the_dc_port_before_the_ac_bus() {
    use solarcraft_engine::energy::{dispatch, UnitInput};
    let (p, inverter) = mixed_battery_fixture();
    let unit = UnitInput { id: "pv", spec: &inverter, dc_w: vec![3000.0, 0.0], v_dc: vec![350.0, 0.0] , ac_cap_w: vec![] };
    let r = dispatch(&p, &[unit], &[1000.0, 2200.0], &[12, 23], 1.0).unwrap();
    let [ac, dc] = r.flows.battery_banks.as_slice() else { panic!("expected both bank meters") };
    assert_eq!(&ac.battery_id, &p.storage.as_ref().unwrap().battery_id);
    assert_eq!(&dc.battery_id, &p.additional_storage[0].battery_id);
    assert_eq!(ac.charge_wh, [1000.0, 0.0]);
    assert_eq!(dc.charge_wh, [1000.0, 0.0]);
    assert_eq!(ac.discharge_wh, [0.0, 1000.0]);
    assert_eq!(dc.discharge_wh, [0.0, 1200.0]);
    assert_eq!(dc.soc_pct[0], 59.0);
    assert!((r.flows.soc_pct[0] - (55.0 * 2.0 + 59.0) / 3.0).abs() < 1e-5);
    assert_eq!(r.flows.inverter_ac_gross, [2000.0, 1200.0]);
    assert_eq!(r.flows.import, [0.0, 0.0]);
    assert_eq!(r.flows.export, [0.0, 0.0]);
    assert_eq!(r.balance.pv_to_battery_dc_kwh, 1.0);
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn mixed_battery_fleet_shares_export_headroom_and_blocks_opposing_transfers() {
    use solarcraft_engine::energy::{dispatch, UnitInput};
    use solarcraft_model::plant::TimedBatteryOperation;
    let (mut p, inverter) = mixed_battery_fixture();
    let mut dc = p.additional_storage.remove(0);
    dc.timed_charge = Some(TimedBatteryOperation {
        target_soc_pct: 75.0, power_kw: 1.0, periods: vec![[22 * 3600, 24 * 3600]],
    });
    dc.timed_discharge = Some(TimedBatteryOperation {
        target_soc_pct: 20.0, power_kw: 1.0, periods: vec![[12 * 3600, 14 * 3600]],
    });
    let mut ac = p.storage.replace(dc).unwrap();
    ac.timed_charge = Some(TimedBatteryOperation {
        target_soc_pct: 75.0, power_kw: 0.8, periods: vec![[13 * 3600, 14 * 3600], [22 * 3600, 23 * 3600]],
    });
    ac.timed_discharge = Some(TimedBatteryOperation {
        target_soc_pct: 20.0, power_kw: 1.0, periods: vec![[12 * 3600, 13 * 3600], [23 * 3600, 24 * 3600]],
    });
    p.additional_storage.push(ac);
    p.grid.export_limit_kw = Some(1.4);
    let unit = UnitInput { id: "pv", spec: &inverter, dc_w: vec![0.0; 4], v_dc: vec![0.0; 4] , ac_cap_w: vec![] };
    let r = dispatch(&p, &[unit], &[0.0; 4], &[12, 13, 22, 23], 1.0).unwrap();
    let [dc, ac] = r.flows.battery_banks.as_slice() else { panic!("expected both bank meters") };
    assert_eq!(dc.discharge_wh, [1000.0, 1000.0, 0.0, 0.0]);
    assert_eq!(ac.discharge_wh, [400.0, 0.0, 0.0, 0.0]);
    assert_eq!(dc.charge_grid_wh, [0.0, 0.0, 1000.0, 1000.0]);
    assert_eq!(ac.charge_grid_wh, [0.0, 0.0, 800.0, 0.0]);
    assert_eq!(r.flows.import, [0.0, 0.0, 1800.0, 1000.0]);
    assert_eq!(r.flows.export, [1400.0, 1000.0, 0.0, 0.0]);
    assert_eq!(r.flows.inverter_ac_net, [1000.0, 1000.0, -1000.0, -1000.0]);
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn mixed_hybrid_reverse_draw_separates_local_ac_from_grid_energy() {
    use solarcraft_engine::energy::{dispatch, UnitInput};
    use solarcraft_model::equipment::InverterSpec;
    use solarcraft_model::plant::TimedBatteryOperation;
    let (mut p, hybrid) = mixed_battery_fixture();
    p.additional_storage[0].timed_charge = Some(TimedBatteryOperation {
        target_soc_pct: 75.0, power_kw: 1.0, periods: vec![[12 * 3600, 13 * 3600]],
    });
    let mut pv = InverterSpec::generic(5.0);
    pv.efficiency_curve = vec![[0.0, 1.0], [1.0, 1.0]];
    let units = [
        UnitInput { id: "pv", spec: &hybrid, dc_w: vec![0.0], v_dc: vec![0.0] , ac_cap_w: vec![] },
        UnitInput { id: "other", spec: &pv, dc_w: vec![800.0], v_dc: vec![350.0] , ac_cap_w: vec![] },
    ];
    let r = dispatch(&p, &units, &[100.0], &[12], 1.0).unwrap();
    let [ac, dc] = r.flows.battery_banks.as_slice() else { panic!("expected both bank meters") };
    assert_eq!(dc.charge_wh, [1000.0]);
    assert_eq!(dc.charge_grid_wh, [300.0]);
    assert_eq!(ac.discharge_wh, [0.0]);
    assert_eq!(r.flows.import, [300.0]);
    assert_eq!(r.flows.inverter_ac_net, [-200.0]);
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn multiple_hybrids_meter_own_pv_and_supply_one_ac_bus() {
    use solarcraft_engine::energy::{dispatch, UnitInput};
    use solarcraft_model::plant::Coupling;
    let (mut p, inverter) = mixed_battery_fixture();
    let mut east = p.additional_storage[0].clone();
    east.coupling = Coupling::DcHybrid { unit_id: "east".into() };
    p.additional_storage.push(east);
    let units = [
        UnitInput { id: "pv", spec: &inverter, dc_w: vec![3000.0, 0.0], v_dc: vec![350.0, 0.0] , ac_cap_w: vec![] },
        UnitInput { id: "east", spec: &inverter, dc_w: vec![1800.0, 0.0], v_dc: vec![350.0, 0.0] , ac_cap_w: vec![] },
    ];
    let r = dispatch(&p, &units, &[900.0, 2700.0], &[12, 23], 1.0).unwrap();
    let [ac, west, east] = r.flows.battery_banks.as_slice() else { panic!("expected three battery meters") };
    assert_eq!(ac.hybrid_unit_id, None);
    assert_eq!(west.hybrid_unit_id.as_deref(), Some("pv"));
    assert_eq!(east.hybrid_unit_id.as_deref(), Some("east"));
    assert_eq!(west.charge_wh, [1000.0, 0.0]);
    assert_eq!(east.charge_wh, [1000.0, 0.0]);
    assert_eq!(west.discharge_wh, [0.0, 1200.0]);
    assert_eq!(east.discharge_wh, [0.0, 1200.0]);
    assert_eq!(ac.charge_wh, [1900.0, 0.0]);
    assert_eq!(ac.discharge_wh, [0.0, 300.0]);
    assert_eq!(r.flows.inverter_ac_gross, [2800.0, 2400.0]);
    assert_eq!(r.flows.import, [0.0, 0.0]);
    assert_eq!(r.flows.export, [0.0, 0.0]);
    assert_eq!(r.balance.pv_to_battery_dc_kwh, 2.0);
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn multiple_hybrids_share_export_headroom_and_do_not_charge_each_other() {
    use solarcraft_engine::energy::{dispatch, UnitInput};
    use solarcraft_model::{equipment::InverterSpec, plant::{Coupling, TimedBatteryOperation}};
    let (mut p, inverter) = mixed_battery_fixture();
    let mut west = p.additional_storage.remove(0);
    let mut east = west.clone();
    east.coupling = Coupling::DcHybrid { unit_id: "east".into() };
    let timer = |target_soc_pct, periods| TimedBatteryOperation { target_soc_pct, power_kw: 1.0, periods };
    west.timed_discharge = Some(timer(20.0, vec![[12 * 3600, 13 * 3600]]));
    east.timed_discharge = Some(timer(20.0, vec![[12 * 3600, 14 * 3600]]));
    west.timed_charge = Some(timer(75.0, vec![[13 * 3600, 14 * 3600], [22 * 3600, 23 * 3600]]));
    east.timed_charge = Some(timer(75.0, vec![[22 * 3600, 23 * 3600]]));
    let mut ac = p.storage.replace(west).unwrap();
    ac.timed_discharge = Some(timer(20.0, vec![[12 * 3600, 13 * 3600]]));
    p.additional_storage = vec![ac, east];
    p.grid.export_limit_kw = Some(1.4);
    let mut pv = InverterSpec::generic(5.0);
    pv.night_w = 0.0;
    pv.efficiency_curve = vec![[0.0, 1.0], [1.0, 1.0]];
    let units = [
        UnitInput { id: "pv", spec: &inverter, dc_w: vec![0.0; 3], v_dc: vec![0.0; 3] , ac_cap_w: vec![] },
        UnitInput { id: "east", spec: &inverter, dc_w: vec![0.0; 3], v_dc: vec![0.0; 3] , ac_cap_w: vec![] },
        UnitInput { id: "plain", spec: &pv, dc_w: vec![0.0, 0.0, 800.0], v_dc: vec![0.0, 0.0, 350.0] , ac_cap_w: vec![] },
    ];
    let r = dispatch(&p, &units, &[0.0, 0.0, 100.0], &[12, 13, 22], 1.0).unwrap();
    let [west, ac, east] = r.flows.battery_banks.as_slice() else { panic!("expected three battery meters") };
    assert_eq!(west.discharge_wh, [1000.0, 0.0, 0.0]);
    assert_eq!(east.discharge_wh, [400.0, 1000.0, 0.0]);
    assert_eq!(ac.discharge_wh, [0.0; 3]);
    assert_eq!(west.charge_grid_wh, [0.0, 0.0, 300.0]);
    assert_eq!(east.charge_grid_wh, [0.0, 0.0, 1000.0]);
    assert_eq!(r.flows.import, [0.0, 0.0, 1300.0]);
    assert_eq!(r.flows.export, [1400.0, 1000.0, 0.0]);
    assert_eq!(r.flows.inverter_ac_net, [1400.0, 1000.0, -1200.0]);
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn multiple_dc_banks_cannot_claim_one_physical_port() {
    use solarcraft_engine::energy::{dispatch, UnitInput};
    let (mut p, inverter) = mixed_battery_fixture();
    let duplicate = p.additional_storage[0].clone();
    p.additional_storage.push(duplicate);
    let unit = UnitInput { id: "pv", spec: &inverter, dc_w: vec![0.0], v_dc: vec![0.0] , ac_cap_w: vec![] };
    assert!(dispatch(&p, &[unit], &[0.0], &[0], 1.0).err().unwrap().contains("already has a DC battery"));
}

/// Two DC hybrids only (no AC group): the primary bank and one additional bank each own a
/// physical inverter port with its own limits and state of charge.
fn two_dc_banks_fixture() -> (Project, solarcraft_model::equipment::InverterSpec, solarcraft_model::equipment::InverterSpec) {
    use solarcraft_model::equipment::InverterSpec;
    use solarcraft_model::plant::{Coupling, GridService};
    let mut p = dispatch_fixture(Coupling::DcHybrid { unit_id: "west".into() });
    let west = p.storage.as_mut().unwrap();
    west.initial_soc_pct = 50.0;
    west.grid_services_pct = 0.0;
    west.grid_service = GridService::None;
    let mut east = west.clone();
    east.coupling = Coupling::DcHybrid { unit_id: "east".into() };
    east.initial_soc_pct = 80.0;
    let mut spec = p.library.battery(&east.battery_id).unwrap().clone();
    spec.id = "east-bank".into();
    spec.capacity_kwh = 10.0;
    east.battery_id = spec.id.clone();
    p.library.batteries.push(spec);
    p.additional_storage.push(east);
    let hybrid = |charge: f64, discharge: f64| {
        let mut inverter = InverterSpec::generic_hybrid(5.0);
        inverter.night_w = 0.0;
        inverter.efficiency_curve = vec![[0.0, 1.0], [1.0, 1.0]];
        let port = inverter.battery_port.as_mut().unwrap();
        port.p_charge_max_w = charge;
        port.p_discharge_max_w = discharge;
        port.dc_dc_efficiency = 1.0;
        inverter
    };
    (p, hybrid(1000.0, 1200.0), hybrid(600.0, 700.0))
}

#[test]
fn two_dc_hybrids_without_ac_group_keep_distinct_limits_soc_and_signed_flow() {
    use solarcraft_engine::energy::{dispatch, UnitInput};
    use solarcraft_model::plant::TimedBatteryOperation;
    let (mut p, west_spec, east_spec) = two_dc_banks_fixture();
    // Hour 3: the east bank draws a timed grid charge through its own inverter.
    p.additional_storage[0].timed_charge = Some(TimedBatteryOperation {
        target_soc_pct: 90.0, power_kw: 0.5, periods: vec![[22 * 3600, 23 * 3600]],
    });
    let units = [
        UnitInput { id: "west", spec: &west_spec, dc_w: vec![3000.0, 0.0, 0.0, 0.0], v_dc: vec![350.0, 0.0, 0.0, 0.0] , ac_cap_w: vec![] },
        UnitInput { id: "east", spec: &east_spec, dc_w: vec![1000.0, 0.0, 0.0, 0.0], v_dc: vec![350.0, 0.0, 0.0, 0.0] , ac_cap_w: vec![] },
    ];
    let load = [0.0, 1500.0, 2500.0, 0.0];
    let r = dispatch(&p, &units, &load, &[12, 20, 21, 22], 1.0).unwrap();
    let [west, east] = r.flows.battery_banks.as_slice() else { panic!("expected one meter per DC bank") };
    assert_eq!(west.hybrid_unit_id.as_deref(), Some("west"));
    assert_eq!(east.hybrid_unit_id.as_deref(), Some("east"));
    assert_ne!(west.battery_id, east.battery_id);
    // Charge is limited by each bank's own port: min(surplus, port) per bank.
    assert_eq!(west.charge_wh[0], 1000.0);
    assert_eq!(east.charge_wh[0], 600.0);
    // Discharge never exceeds the owning port limit and the two banks together cover the load.
    for k in [1, 2] {
        assert!(west.discharge_wh[k] <= 1200.0 + 1e-3 && east.discharge_wh[k] <= 700.0 + 1e-3);
        let covered = f64::from(west.discharge_wh[k] + east.discharge_wh[k]);
        assert!((covered - f64::from(r.flows.load_served[k] - r.flows.import[k])).abs() < 1e-3,
            "hour {k}: {covered} vs load {} import {}", r.flows.load_served[k], r.flows.import[k]);
    }
    assert_eq!(west.discharge_wh[2], 1200.0);
    assert_eq!(east.discharge_wh[2], 700.0);
    assert_eq!(r.flows.import[2], 600.0);
    // Independent SOC ledgers: Δsoc = ±energy / capacity with unit efficiencies.
    let expected = |start: f64, cap_wh: f64, charge: &[f32], discharge: &[f32]| {
        let mut soc = start;
        charge.iter().zip(discharge).map(|(&c, &d)| { soc += 100.0 * f64::from(c - d) / cap_wh; soc }).collect::<Vec<_>>()
    };
    for (bank, start, cap) in [(west, 50.0, 20_000.0), (east, 80.0, 10_000.0)] {
        for (got, want) in bank.soc_pct.iter().zip(expected(start, cap, &bank.charge_wh, &bank.discharge_wh)) {
            assert!((f64::from(*got) - want).abs() < 1e-3, "soc {got} vs {want}");
            assert!((5.0..=100.0).contains(&f64::from(*got)));
        }
    }
    // The fleet SOC is the capacity-weighted mean of its banks.
    for k in 0..4 {
        let mean = (f64::from(west.soc_pct[k]) * 20.0 + f64::from(east.soc_pct[k]) * 10.0) / 30.0;
        assert!((f64::from(r.flows.soc_pct[k]) - mean).abs() < 1e-3);
    }
    // Reverse draw through the east inverter is a negative net AC flow, limited by the timer.
    assert_eq!(east.charge_grid_wh[3], 500.0);
    assert_eq!(west.charge_grid_wh[3], 0.0);
    assert_eq!(r.flows.import[3], 500.0);
    assert_eq!(r.flows.inverter_ac_net[3], -500.0);
    assert!(r.flows.inverter_ac_net[0] > 0.0);
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn two_dc_hybrids_book_the_start_threshold_when_asked() {
    use solarcraft_engine::energy::{dispatch, UnitInput};
    let (mut p, west_spec, mut east_spec) = two_dc_banks_fixture();
    east_spec.start_power_w = Some(100.0);
    for bank in p.storage.iter_mut().chain(&mut p.additional_storage) {
        bank.initial_soc_pct = 100.0;
    }
    let units = [
        UnitInput { id: "west", spec: &west_spec, dc_w: vec![3000.0, 3000.0], v_dc: vec![350.0; 2] , ac_cap_w: vec![] },
        UnitInput { id: "east", spec: &east_spec, dc_w: vec![50.0, 2000.0], v_dc: vec![350.0; 2] , ac_cap_w: vec![] },
    ];
    let run = |p: &solarcraft_model::Project| dispatch(p, &units, &[0.0, 0.0], &[12, 13], 1.0).unwrap();
    let plain = run(&p);
    assert!((plain.balance.clipped_kwh - 0.050).abs() < 1e-9 && plain.balance.inverter_threshold_kwh == 0.0, "{}", plain.balance.clipped_kwh);
    p.plant_extras.inverter_threshold_loss = true;
    let booked = run(&p);
    assert!((booked.balance.inverter_threshold_kwh - 0.050).abs() < 1e-9 && booked.balance.clipped_kwh.abs() < 1e-9);
    assert_eq!(booked.flows.export, plain.flows.export);
    assert!(booked.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn two_dc_hybrids_follow_the_shared_export_limit_in_every_hour() {
    use solarcraft_engine::energy::{dispatch, UnitInput};
    let (mut p, west_spec, east_spec) = two_dc_banks_fixture();
    p.grid.export_limit_kw = Some(1.0);
    for bank in p.storage.iter_mut().chain(&mut p.additional_storage) {
        bank.initial_soc_pct = 100.0;
    }
    let units = [
        UnitInput { id: "west", spec: &west_spec, dc_w: vec![4000.0; 2], v_dc: vec![350.0; 2] , ac_cap_w: vec![] },
        UnitInput { id: "east", spec: &east_spec, dc_w: vec![2000.0; 2], v_dc: vec![350.0; 2] , ac_cap_w: vec![] },
    ];
    let r = dispatch(&p, &units, &[500.0, 0.0], &[12, 13], 1.0).unwrap();
    // Full batteries cannot absorb PV, so the grid limit curtails instead of letting banks exceed it.
    for k in 0..2 {
        assert!(r.flows.export[k] <= 1000.0 + 1e-3, "export {} above shared limit", r.flows.export[k]);
        assert!(r.flows.curtailed[k] > 0.0);
    }
    for bank in &r.flows.battery_banks {
        assert!(bank.soc_pct.iter().all(|&s| s <= 100.0 + 1e-4));
    }
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn dc_hybrid_ports_survive_a_project_serialization_round_trip() {
    use solarcraft_model::plant::{Coupling, DemandMinimum, NetMeteringCreditCap};
    let (mut p, _, _) = two_dc_banks_fixture();
    p.tariff.demand_minimum = Some(DemandMinimum { annual_charge: 87.5, shared_contract: Some("x/1/87.5".into()) });
    let text = serde_json::to_string(&p).unwrap();
    let back: Project = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_value(&back).unwrap(), serde_json::to_value(&p).unwrap());
    let ports: Vec<_> = back.storage_banks().map(|bank| match &bank.coupling {
        Coupling::DcHybrid { unit_id } => unit_id.clone(),
        other => panic!("unexpected coupling {other:?}"),
    }).collect();
    assert_eq!(ports, ["west", "east"]);
    assert_eq!(back.tariff.demand_minimum, p.tariff.demand_minimum);
    let cap = NetMeteringCreditCap::ArchivedLoadPercent { value: 12.5 };
    assert_eq!(serde_json::from_str::<NetMeteringCreditCap>(&serde_json::to_string(&cap).unwrap()).unwrap(), cap);
}

#[test]
fn duplicate_dc_port_binding_is_reported_by_validation() {
    use solarcraft_model::plant::Coupling;
    let (mut p, _, _) = two_dc_banks_fixture();
    let codes = |p: &Project| solarcraft_model::validate::validate(p).into_iter().map(|i| i.code).collect::<Vec<_>>();
    assert!(!codes(&p).contains(&"STORAGE_DC_PORT"));
    p.additional_storage[0].coupling = Coupling::DcHybrid { unit_id: "west".into() };
    assert!(codes(&p).contains(&"STORAGE_DC_PORT"));
}

#[test]
fn two_dc_hybrids_close_the_ledger_and_respect_limits_across_service_modes() {
    use solarcraft_engine::energy::{dispatch, UnitInput};
    use solarcraft_model::plant::{GridService, Outage};
    // Deterministic pseudo-random PV and load, 72 hours, repeated for each control strategy.
    let mut seed = 0x2545_F491_u64;
    let mut next = move || { seed ^= seed << 13; seed ^= seed >> 7; seed ^= seed << 17; (seed >> 11) as f64 / (1u64 << 53) as f64 };
    let hours = 72;
    let pv_w: Vec<f64> = (0..hours).map(|h| if (6..18).contains(&(h % 24)) { 5200.0 * next() } else { 0.0 }).collect();
    let pv_e: Vec<f64> = (0..hours).map(|h| if (7..17).contains(&(h % 24)) { 2600.0 * next() } else { 0.0 }).collect();
    let load: Vec<f64> = (0..hours).map(|_| 200.0 + 3500.0 * next()).collect();
    let local: Vec<u32> = (0..hours as u32).map(|h| h % 24).collect();
    for (lossy, (name, service, backup, limit, outage)) in [false, true].into_iter().flat_map(|lossy| [
        ("ordinary", GridService::None, false, None, false),
        ("grid-charged backup", GridService::None, true, None, false),
        ("peak shaving", GridService::PeakShaving { import_limit_kw: 0.8 }, false, None, false),
        ("export window", GridService::ExportWindow { start_hour: 17, end_hour: 21, power_kw: 3.0 }, false, Some(1.5), false),
        ("outage", GridService::None, true, None, true),
    ].map(move |case| (lossy, case))) {
        let (mut p, mut west_spec, mut east_spec) = two_dc_banks_fixture();
        if lossy {
            for battery in &mut p.library.batteries { battery.roundtrip_efficiency = 0.9; battery.self_discharge_pct_per_month = 3.0; }
            for spec in [&mut west_spec, &mut east_spec] {
                spec.efficiency_curve = vec![[0.05, 0.90], [0.5, 0.97], [1.0, 0.96]];
                spec.battery_port.as_mut().unwrap().dc_dc_efficiency = 0.95;
            }
        }
        for bank in p.storage.iter_mut().chain(&mut p.additional_storage) {
            bank.grid_service = service.clone();
            bank.grid_services_pct = if matches!(service, GridService::None) { 0.0 } else { 50.0 };
            bank.grid_charge_backup = backup;
            bank.backup_reserve_pct = if backup { 30.0 } else { 0.0 };
            if outage { bank.outages = vec![Outage { start_hour: 2, hours: 6 }]; }
        }
        p.grid.export_limit_kw = limit;
        let units = [
            UnitInput { id: "west", spec: &west_spec, dc_w: pv_w.clone(), v_dc: vec![350.0; hours] , ac_cap_w: vec![] },
            UnitInput { id: "east", spec: &east_spec, dc_w: pv_e.clone(), v_dc: vec![350.0; hours] , ac_cap_w: vec![] },
        ];
        let r = dispatch(&p, &units, &load, &local, 1.0).unwrap();
        assert!(r.balance.max_abs_residual_wh < 1e-6, "{name} (lossy {lossy}): residual {}", r.balance.max_abs_residual_wh);
        let [west, east] = r.flows.battery_banks.as_slice() else { panic!("two meters") };
        for (bank, charge_limit, discharge_limit) in [(west, 1000.0, 1200.0), (east, 600.0, 700.0)] {
            assert_eq!(bank.soc_pct.len(), hours);
            for k in 0..hours {
                assert!((5.0 - 1e-4..=100.0 + 1e-4).contains(&f64::from(bank.soc_pct[k])), "{name}: soc {}", bank.soc_pct[k]);
                assert!(f64::from(bank.charge_wh[k]) <= charge_limit + 1e-3, "{name}: charge {}", bank.charge_wh[k]);
                assert!(f64::from(bank.discharge_wh[k]) <= discharge_limit + 1e-3, "{name}: discharge {}", bank.discharge_wh[k]);
                assert!(bank.charge_wh[k] >= 0.0 && bank.discharge_wh[k] >= 0.0);
                assert!(bank.charge_grid_wh[k] <= bank.charge_wh[k] + 1e-3);
                assert!(!(bank.charge_wh[k] > 1e-3 && bank.discharge_wh[k] > 1e-3), "{name}: bank charges and discharges in hour {k}");
            }
        }
        let total = |v: &[f32]| v.iter().map(|&x| f64::from(x)).sum::<f64>();
        assert!(total(&r.flows.batt_discharge) > 1000.0, "{name}: scenario never discharges");
        if outage {
            let (low, high) = r.flows.backup_wh.iter().fold((f32::MAX, f32::MIN), |(lo, hi), &v| (lo.min(v), hi.max(v)));
            assert!(low < high, "{name}: the outage never draws on the backup allocation");
        }
        for k in 0..hours {
            if let Some(limit) = limit { assert!(f64::from(r.flows.export[k]) <= limit * 1000.0 + 1e-2, "{name}: export {}", r.flows.export[k]); }
            assert!(r.flows.import[k] >= 0.0 && r.flows.export[k] >= 0.0);
            // Aggregate meters equal the sum of the bank meters.
            let charge = f64::from(west.charge_wh[k] + east.charge_wh[k]);
            assert!((f64::from(r.flows.batt_charge[k]) - charge).abs() < 1e-2, "{name}: hour {k} charge {} vs {charge}", r.flows.batt_charge[k]);
            let discharge = f64::from(west.discharge_wh[k] + east.discharge_wh[k]);
            assert!((f64::from(r.flows.batt_discharge[k]) - discharge).abs() < 1e-2, "{name}: hour {k} discharge {} vs {discharge}", r.flows.batt_discharge[k]);
        }
    }
}
