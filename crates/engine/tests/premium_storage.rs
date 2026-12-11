// SPDX-License-Identifier: GPL-3.0-or-later
//! Opt-in storage, inverter, transformer and lifetime models (SIM-011, SIM-013, STO-001, STO-003,
//! ELEC-007, ELEC-008). All are off by default; `default_freeze.rs` and `parity_freeze.rs` prove
//! that the defaults did not move.
use solarcraft_engine::energy::{dispatch, dispatch_with_ambient, UnitInput};
use solarcraft_engine::{simulate, SimResult};
use solarcraft_model::cellmodel::{BatteryEffects, CalendarAgeing, CellModel, Ecm, ThermalNode};
use solarcraft_model::demand::IslandPlan;
use solarcraft_model::equipment::{BatteryInverterSpec, BatterySpec, GeneratorSpec, InverterSpec, Provenance};
use solarcraft_model::plant::{BatteryModel, Coupling, DelayedCharge, EnergyUse, GridService, LoadProfile, OptimizedDispatch, Storage, SyntheticProfile};
use solarcraft_model::sysext::{ChargeController, DcBusConverter, SeriesTransformer, Transformer, TransformerNetwork};
use solarcraft_model::workflow::SystemType;
use solarcraft_model::Project;
use solarcraft_pv::{irradiance as irr, spa};
use solarcraft_weather::{Hour, Provenance as WeatherProvenance, Weather};

fn flat_inverter(kw: f64) -> InverterSpec {
    let mut i = InverterSpec::generic(kw);
    i.night_w = 0.0;
    i.efficiency_curve = vec![[0.0, 1.0], [1.0, 1.0]];
    i
}

fn grid_project() -> Project { Project::new("p", "P", 47.0, 8.0) }

fn storage_project() -> Project {
    let mut p = grid_project();
    let mut battery = BatterySpec::generic_lfp(10.0);
    battery.roundtrip_efficiency = 1.0;
    battery.self_discharge_pct_per_month = 0.0;
    let id = battery.id.clone();
    p.library.batteries.push(battery);
    let mut bi = BatteryInverterSpec::generic(5.0);
    bi.id = "ac".into();
    bi.standby_w = 0.0;
    bi.efficiency_curve = vec![[0.0, 1.0], [1.0, 1.0]];
    p.library.battery_inverters.push(bi);
    p.storage = Some(Storage {
        battery_id: id, units: 1, coupling: Coupling::AcCoupled { battery_inverter_id: "ac".into() }, model: BatteryModel::Simple,
        soc_min_pct: 0.0, soc_max_pct: 100.0, initial_soc_pct: 100.0, backup_reserve_pct: 0.0, grid_services_pct: 0.0,
        charge_priority: vec![EnergyUse::Backup, EnergyUse::SelfConsumption, EnergyUse::GridServices],
        grid_charge_backup: false, grid_service: GridService::None, outages: vec![], generator_id: None,
        timed_charge: None, timed_discharge: None, strategy: Default::default(),
    });
    p
}

fn unit<'a>(id: &'static str, spec: &'a InverterSpec, dc: Vec<f64>) -> UnitInput<'a> {
    let v = dc.iter().map(|w| if *w > 0.0 { 350.0 } else { 0.0 }).collect();
    UnitInput { id, spec, dc_w: dc, v_dc: v , ac_cap_w: vec![] }
}

fn w(x: f32) -> f64 { f64::from(x) }

#[test]
fn start_threshold_power_is_booked_as_its_own_loss_only_when_asked() {
    let mut inv = flat_inverter(5.0);
    inv.start_power_w = Some(100.0);
    let mut p = grid_project();
    let run = |p: &Project| dispatch(p, &[unit("pv", &inv, vec![50.0, 3000.0])], &[0.0, 0.0], &[12, 13], 1.0).unwrap();
    let plain = run(&p);
    assert!((plain.balance.clipped_kwh - 0.050).abs() < 1e-12 && plain.balance.inverter_threshold_kwh == 0.0);
    p.plant_extras.inverter_threshold_loss = true;
    let booked = run(&p);
    assert!((booked.balance.inverter_threshold_kwh - 0.050).abs() < 1e-12 && booked.balance.clipped_kwh.abs() < 1e-12);
    // Booking is a classification only: every energy flow is identical and the hourly balance still closes.
    assert_eq!(booked.flows.export, plain.flows.export);
    assert_eq!(booked.balance.import_kwh.to_bits(), plain.balance.import_kwh.to_bits());
    assert!(booked.balance.max_abs_residual_wh < 1e-9);
    // The field is not saved while the option is off.
    assert!(!serde_json::to_string(&grid_project()).unwrap().contains("inverter_threshold_loss"));
    assert!(serde_json::to_string(&p).unwrap().contains("inverter_threshold_loss"));
}

#[test]
fn several_charge_controllers_share_the_battery_and_a_dc_bus_converter_limits_them() {
    let inv = flat_inverter(5.0);
    let controller = |unit: &str| ChargeController { unit_id: unit.into(), efficiency: 0.95, max_current_a: 10.0, battery_voltage_v: Some(100.0) };
    let mut p = storage_project();
    {
        let st = p.storage.as_mut().unwrap();
        st.initial_soc_pct = 20.0;
        st.strategy.charge_controller = Some(controller("pv1"));
        st.strategy.extra_charge_controllers = vec![controller("pv2")];
    }
    let units = || [unit("pv1", &inv, vec![3000.0, 300.0]), unit("pv2", &inv, vec![3000.0, 200.0])];
    let r = dispatch(&p, &units(), &[0.0, 0.0], &[12, 13], 1.0).unwrap();
    // Each controller is limited to 10 A at 100 V (1000 W into the battery, 1052.6 W of PV); both charge.
    let per_unit: f64 = 1000.0 / 0.95;
    assert!((w(r.flows.batt_charge[0]) - 2.0 * per_unit).abs() < 1e-2, "{}", r.flows.batt_charge[0]);
    assert!((w(r.flows.clipped[0]) - (6000.0 - 2.0 * per_unit)).abs() < 1e-2);
    assert!((w(r.flows.batt_charge[1]) - 500.0).abs() < 1e-2 && w(r.flows.clipped[1]).abs() < 1e-3);
    assert!(r.balance.max_abs_residual_wh < 1e-6);
    // A shared bus converter of 1.5 kW at 98 % caps what reaches the battery.
    p.storage.as_mut().unwrap().strategy.dc_bus = Some(DcBusConverter { efficiency: 0.98, max_power_kw: 1.5 });
    let bus = dispatch(&p, &units(), &[0.0, 0.0], &[12, 13], 1.0).unwrap();
    // Hour 1: 2 x 1000 W leave the controllers; the converter takes 1500 W and delivers 98 % of it.
    let used = 1500.0 / 0.95 * (2.0 * 1000.0 / 2000.0) * (2.0 * 0.95 / 1.9);
    assert!((w(bus.flows.batt_charge[0]) - used).abs() < 0.5, "{} vs {used}", bus.flows.batt_charge[0]);
    let stored_wh = w(bus.flows.soc_pct[0]) / 100.0 * 10_000.0 - 2000.0;
    assert!((stored_wh - 1500.0 * 0.98).abs() < 0.5, "{stored_wh}");
    // Hour 2 is below the limit: only the bus efficiency is lost.
    let stored_2 = (w(bus.flows.soc_pct[1]) - w(bus.flows.soc_pct[0])) / 100.0 * 10_000.0;
    assert!((stored_2 - 500.0 * 0.95 * 0.98).abs() < 0.5, "{stored_2}");
    assert!(bus.balance.max_abs_residual_wh < 1e-6);
    // Not saved when unused.
    assert!(!serde_json::to_string(&storage_project()).unwrap().contains("dc_bus"));
}

fn effects(thermal: Option<ThermalNode>, calendar: Option<CalendarAgeing>) -> BatteryEffects { BatteryEffects { thermal, calendar, rc: None } }

fn thermal(slope: f64) -> ThermalNode {
    ThermalNode { r_th_k_per_kw: 0.0, tau_h: 1.0, ambient_offset_k: 0.0, reference_c: 25.0, capacity_pct_per_k_below_ref: slope, resistance_factor_per_10k: 1.6, charge_full_above_c: None, charge_stop_below_c: None, cycle_ageing_factor_per_10k_cold: 1.0, cycle_ageing_factor_per_10k_hot: 1.0 }
}

#[test]
fn cold_cells_deliver_less_energy_and_the_temperature_is_reported() {
    let load = vec![1000.0; 12];
    let hours: Vec<u32> = (0..12).collect();
    let run = |ambient: f32, with_effects: bool| {
        let mut p = storage_project();
        if with_effects { p.storage.as_mut().unwrap().strategy.effects = Some(effects(Some(thermal(1.0)), None)); }
        dispatch_with_ambient(&p, &[], &load, &hours, 1.0, &vec![ambient; 12]).unwrap()
    };
    let warm = run(25.0, true);
    let cold = run(-5.0, true);
    let off = run(-5.0, false);
    // 30 K below the reference at 1 %/K: 70 % of the 10 kWh window is usable; the rest is imported.
    let served: f64 = cold.flows.battery_to_load.iter().map(|x| f64::from(*x)).sum();
    assert!((served - 7000.0).abs() < 1e-3, "{served}");
    assert!((cold.balance.import_kwh - 5.0).abs() < 1e-6 && warm.balance.import_kwh < 2.01);
    // Off by default: no temperature series, no change.
    assert!(off.flows.battery_temp_c.is_empty() && off.balance.battery_temp_mean_c.is_none());
    assert!((cold.balance.battery_temp_mean_c.unwrap() + 5.0).abs() < 1e-9 && cold.flows.battery_temp_c.len() == 12);
    assert!(cold.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn the_thermal_node_self_heats_and_lags_the_ambient() {
    let mut p = storage_project();
    let mut node = thermal(0.0);
    node.r_th_k_per_kw = 4.0;
    node.tau_h = 2.0;
    p.storage.as_mut().unwrap().strategy.effects = Some(effects(Some(node), None));
    // The detailed model has an I2R loss, so discharging heats the pack; ambient 10 C.
    p.storage.as_mut().unwrap().model = BatteryModel::Detailed;
    p.library.batteries[0].roundtrip_efficiency = 0.9;
    let r = dispatch_with_ambient(&p, &[], &vec![3000.0; 6], &(0..6).collect::<Vec<u32>>(), 1.0, &vec![10.0; 6]).unwrap();
    let t = &r.flows.battery_temp_c;
    // Discharge heats the pack above the 10 C ambient and the temperature lags; once the battery is empty it cools back.
    assert!(t[0] > 10.0 && t[2] > t[0] && t[5] < t[2], "{t:?}");
    // An idle battery stays at ambient exactly.
    let idle = dispatch_with_ambient(&p, &[], &vec![0.0; 6], &(0..6).collect::<Vec<u32>>(), 1.0, &vec![10.0; 6]).unwrap();
    assert!(idle.flows.battery_temp_c.iter().all(|t| (f64::from(*t) - 10.0).abs() < 1e-5));
}

#[test]
fn calendar_fade_follows_arrhenius_and_the_soc_stress() {
    let node = CalendarAgeing { fade_pct_per_year_ref: 2.0, activation_kj_per_mol: 40.0, reference_c: 25.0, soc_stress_full: 2.0, soc_stress_empty: 0.5 };
    let ratio = node.fade_pct_per_hour(35.0, 0.5) / node.fade_pct_per_hour(25.0, 0.5);
    let independent = (40_000.0f64 / 8.314_462 * (1.0 / 298.15 - 1.0 / 308.15)).exp();
    assert!((ratio - independent).abs() < 1e-12 && (ratio - 1.688).abs() < 1e-3, "{ratio}");
    assert_eq!((node.soc_stress(0.5), node.soc_stress(1.0), node.soc_stress(0.0)), (1.0, 2.0, 0.5));
    // One year held at full charge and 25 C: 2 %/year times the stress factor 2.
    let mut p = storage_project();
    p.storage.as_mut().unwrap().strategy.effects = Some(effects(None, Some(node.clone())));
    let r = dispatch_with_ambient(&p, &[], &vec![0.0; 8760], &(0..8760).collect::<Vec<u32>>(), 1.0, &vec![25.0; 8760]).unwrap();
    assert!((r.balance.battery_calendar_fade_pct - 4.0).abs() < 1e-9, "{}", r.balance.battery_calendar_fade_pct);
    assert!((r.balance.battery_capacity_after_pct - 96.0).abs() < 1e-9);
    // Hot climate: 35 C ages faster by the Arrhenius ratio.
    let hot = dispatch_with_ambient(&p, &[], &vec![0.0; 8760], &(0..8760).collect::<Vec<u32>>(), 1.0, &vec![35.0; 8760]).unwrap();
    assert!((hot.balance.battery_calendar_fade_pct / r.balance.battery_calendar_fade_pct - independent).abs() < 1e-9);
}

#[test]
fn cold_cells_raise_the_equivalent_circuit_loss() {
    let ecm = Ecm { ocv_soc: vec![[0.0, 3.0], [0.5, 3.6], [1.0, 4.2]], cell_capacity_ah: 20.0, r_cell_mohm: 2.0, max_charge_c: 0.5, max_discharge_c: 1.0, coulombic_efficiency: 0.995, series_cells: None };
    let loss = |ambient: f32| {
        let mut p = storage_project();
        p.library.batteries[0].cell_model = Some(CellModel::Ecm(ecm.clone()));
        p.storage.as_mut().unwrap().strategy.effects = Some(effects(Some(thermal(0.0)), None));
        dispatch_with_ambient(&p, &[], &[4000.0], &[0], 1.0, &[ambient]).unwrap().balance.batt_conversion_loss_kwh
    };
    let (warm, cold) = (loss(25.0), loss(5.0));
    assert!(cold > warm * 1.1, "{cold} vs {warm}");
}

#[test]
fn a_second_transformer_in_series_adds_its_own_no_load_and_copper_losses() {
    let inv = flat_inverter(5.0);
    let mut p = grid_project();
    let first = Transformer { rated_kva: 10.0, no_load_loss_w: 20.0, load_loss_w: 100.0, night_disconnect: false };
    let second = Transformer { rated_kva: 20.0, no_load_loss_w: 30.0, load_loss_w: 200.0, night_disconnect: false };
    p.plant_extras.transformer = Some(first);
    let single = dispatch(&p, &[unit("pv", &inv, vec![4000.0])], &[0.0], &[12], 1.0).unwrap();
    p.plant_extras.network = Some(TransformerNetwork { uk_pct: 4.0, x_over_r: 4.0, lv_kv: 0.4, pcc_kv: 20.0, mid_kv: Some(10.0), grid_short_circuit_mva: None, grid_x_over_r: 10.0,
        inverter_fault_current_pu: 1.1, c_max: 1.05, apply_kt: true, reactive_pct_of_p: 0.0,
        second: Some(SeriesTransformer { transformer: second, uk_pct: 6.0, x_over_r: 8.0 }) });
    let chain = dispatch(&p, &[unit("pv", &inv, vec![4000.0])], &[0.0], &[12], 1.0).unwrap();
    let cu1 = 100.0 * 0.4f64.powi(2);
    let passed = 4000.0 - 20.0 - cu1;
    let cu2 = 200.0 * (passed / 20_000.0).powi(2);
    assert!((single.balance.transformer_loss_kwh - cu1 / 1000.0).abs() < 1e-12);
    assert!((chain.balance.transformer_loss_kwh - (cu1 + cu2) / 1000.0).abs() < 1e-9, "{}", chain.balance.transformer_loss_kwh);
    assert!((chain.balance.transformer_no_load_kwh - 0.050).abs() < 1e-12);
    assert!(chain.balance.max_abs_residual_wh < 1e-9);
}

// ----------------------------------------------------------------- simulations over a year

const LAT: f64 = 47.0;
const LON: f64 = 8.0;

fn weather() -> Weather {
    let obs = spa::Observer::new(LAT, LON, 0.0);
    let start = solarcraft_pv::days_from_civil(2025, 1, 1) * 86400;
    let hours = (0..8760).map(|h| {
        let t = start + h * 3600 + 1800;
        let sp = spa::solar_position(t as f64, &obs, 69.0);
        let share = match (h / 24) % 3 { 0 => 1.0, 1 => 0.55, _ => 0.25 };
        let ghi = irr::clearsky_haurwitz(sp.apparent_zenith) * share;
        let (dni, dhi) = irr::erbs(ghi, sp.apparent_zenith, irr::dni_extra(solarcraft_pv::day_of_year_utc(t as f64) as f64, 1366.1));
        let season = ((h as f64 / 24.0 - 100.0) * std::f64::consts::TAU / 365.0).sin();
        Hour { unix_mid: t, unix_start: None, ghi, dni, dhi, temp_air: 4.0 + 14.0 * season, wind: 2.0, pressure: 101325.0 }
    }).collect();
    Weather { latitude: LAT, longitude: LON, elevation: 0.0, horizon_applied: false, provenance: WeatherProvenance { provider: "synthetic".into(), dataset: "Haurwitz".into(), url: String::new(), retrieved_unix: 0, licence: "test".into(), notes: vec![] }, hours }
}

fn grid_battery(kwp: f64) -> Project {
    let mut p = Project::new("prem", "Premium", LAT, LON);
    p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(kwp)).unwrap();
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
    let b = BatterySpec::generic_lfp(8.0);
    let id = b.id.clone();
    p.library.batteries.push(b);
    let mut inverter = BatteryInverterSpec::generic(4.0);
    inverter.id = "ac".into();
    p.library.battery_inverters.push(inverter);
    p.storage = Some(Storage {
        battery_id: id, units: 1, coupling: Coupling::AcCoupled { battery_inverter_id: "ac".into() }, model: BatteryModel::Simple,
        soc_min_pct: 5.0, soc_max_pct: 100.0, initial_soc_pct: 50.0, backup_reserve_pct: 0.0, grid_services_pct: 0.0,
        charge_priority: vec![EnergyUse::Backup, EnergyUse::SelfConsumption, EnergyUse::GridServices],
        grid_charge_backup: false, grid_service: GridService::None, outages: vec![], generator_id: None,
        timed_charge: None, timed_discharge: None, strategy: Default::default(),
    });
    p.loads.profile = LoadProfile::Synthetic { profile: SyntheticProfile::Residential };
    p.loads.annual_kwh = 4200.0;
    p
}

fn run(p: &Project) -> SimResult { simulate(p, &weather(), "h", None, |_| true).unwrap() }
fn set(p: &mut Project, pointer: &str, value: serde_json::Value) { p.set_by_pointer(pointer, value).unwrap(); }

#[test]
fn the_full_ledger_runs_the_storage_strategies_at_the_sub_hourly_step_and_aggregates_to_hours() {
    let plain = run(&grid_battery(6.0));
    let mut p = grid_battery(6.0);
    set(&mut p, "/simulation/sub_hourly", serde_json::json!({"step_min": 15, "seed": 3, "full_ledger": true}));
    let r = run(&p);
    // The hourly results do not move.
    assert_eq!(r.annual.ac_kwh.to_bits(), plain.annual.ac_kwh.to_bits());
    assert_eq!(r.balance.import_kwh.to_bits(), plain.balance.import_kwh.to_bits());
    let l = r.sub_hourly.as_ref().and_then(|s| s.ledger.as_ref()).expect("ledger");
    assert_eq!(l.step_min, 15);
    // The hourly column is the engine's own balance.
    assert_eq!(l.hourly.import_kwh.to_bits(), r.balance.import_kwh.to_bits());
    // Load energy is preserved; PV only changes by minute-level clipping; the balance closes at every step.
    assert!((l.hourly.load_kwh - l.sub_hourly.load_kwh).abs() < 1e-6 * l.hourly.load_kwh);
    assert!(l.sub_hourly.pv_kwh <= l.hourly.pv_kwh * (1.0 + 1e-9) && l.sub_hourly.pv_kwh > 0.95 * l.hourly.pv_kwh);
    assert!(l.sub_hourly.max_residual_wh < 1e-3, "{}", l.sub_hourly.max_residual_wh);
    // Aggregated hours add up to the annual sub-hourly totals.
    let sum = |v: &[f32]| v.iter().map(|x| f64::from(*x)).sum::<f64>() / 1000.0;
    assert!((sum(&l.aggregated.import_wh) - l.sub_hourly.import_kwh).abs() < 1e-3 * l.sub_hourly.import_kwh.max(1.0));
    assert!((sum(&l.aggregated.export_wh) - l.sub_hourly.export_kwh).abs() < 1e-3 * l.sub_hourly.export_kwh.max(1.0));
    assert_eq!(l.aggregated.soc_pct.len(), 8760);
    // The balance of energy: imports and exports differ from the hourly run by well under a few percent.
    assert!((l.delta_import_kwh / l.hourly.import_kwh).abs() < 0.1 && (l.delta_export_kwh / l.hourly.export_kwh.max(1.0)).abs() < 0.1);
    // The storage strategy is honoured at the fine step: delayed charging changes the result.
    let mut delayed = p.clone();
    delayed.storage.as_mut().unwrap().strategy.delayed_charge = Some(DelayedCharge { threshold_kw: 1.0, threshold_pct_of_export_limit: None, fallback_hour: 14 });
    let d = run(&delayed).sub_hourly.unwrap().ledger.unwrap();
    assert_ne!(d.sub_hourly.export_kwh.to_bits(), l.sub_hourly.export_kwh.to_bits());
    assert!(d.sub_hourly.max_residual_wh < 1e-3);
    // Peak shaving at the fine step lowers the highest step import.
    let mut peak = p.clone();
    peak.storage.as_mut().unwrap().grid_services_pct = 40.0;
    peak.storage.as_mut().unwrap().grid_service = GridService::PeakShaving { import_limit_kw: 0.5 };
    let shaved = run(&peak).sub_hourly.unwrap().ledger.unwrap();
    assert!(shaved.sub_hourly.peak_import_kw <= l.sub_hourly.peak_import_kw + 1e-9);
}

#[test]
fn the_full_ledger_is_off_by_default_and_refused_where_it_cannot_run() {
    let mut p = grid_battery(6.0);
    set(&mut p, "/simulation/sub_hourly", serde_json::json!({"step_min": 30}));
    assert!(run(&p).sub_hourly.unwrap().ledger.is_none());
    assert!(!serde_json::to_string(&p).unwrap().contains("full_ledger"));
    set(&mut p, "/simulation/sub_hourly", serde_json::json!({"step_min": 30, "full_ledger": true}));
    let mut optimised = p.clone();
    optimised.storage.as_mut().unwrap().strategy.optimized = Some(OptimizedDispatch::default());
    optimised.tariff.dynamic = None;
    // Optimised dispatch needs hourly prices; whether or not the run is possible, the ledger must not appear.
    if let Ok(r) = simulate(&optimised, &weather(), "h", None, |_| true) { assert!(r.sub_hourly.as_ref().is_none_or(|s| s.ledger.is_none())); }
}

#[test]
fn per_array_degradation_and_the_ac_rerun_show_up_in_the_lifetime_table() {
    let mut p = grid_battery(6.0);
    p.storage = None;
    p.economics.horizon_years = 12;
    set(&mut p, "/simulation/lifetime", serde_json::json!({"degradation_pct_per_year": 0.5}));
    let global = run(&p).lifetime.unwrap();
    let id = p.arrays[0].id.clone();
    // The array's own 2 %/year replaces the project rate.
    set(&mut p, "/simulation/lifetime", serde_json::json!({"degradation_pct_per_year": 0.5, "array_degradation_pct_per_year": {id.clone(): 2.0}}));
    let own = run(&p).lifetime.unwrap();
    let mut reference = p.clone();
    set(&mut reference, "/simulation/lifetime", serde_json::json!({"degradation_pct_per_year": 2.0}));
    let reference = run(&reference).lifetime.unwrap();
    for y in 0..12 {
        assert!((own.years[y].pv_factor - 0.98f64.powi(y as i32)).abs() < 1e-12);
        assert!((own.years[y].pv_kwh - reference.years[y].pv_kwh).abs() < 1e-6 * reference.years[y].pv_kwh, "year {y}");
    }
    assert!(own.years[11].pv_kwh < global.years[11].pv_kwh);
    // The conversion is re-run each year: DC input falls with the factor, and the AC-side factor is not the analytic one where the inverter is not linear.
    assert!(own.years[11].dc_kwh < own.years[0].dc_kwh && own.years[0].ac_factor == 1.0);
    assert!((own.years[11].ac_factor - own.years[11].pv_factor).abs() < 0.02);
    assert!(own.years[0].unserved_kwh == 0.0 && own.years[0].generator_fuel == 0.0);
}

#[test]
fn an_off_grid_system_gets_a_lifetime_table_with_unserved_load_fuel_and_battery_fade() {
    let mut p = grid_battery(4.0);
    p.workflow.system = SystemType::OffGridGenerator;
    p.loads.profile = LoadProfile::Synthetic { profile: SyntheticProfile::Flat };
    p.loads.annual_kwh = 3000.0;
    p.library.generators.push(GeneratorSpec { id: "gen".into(), manufacturer: "Fixture".into(), model: "gen".into(), provenance: Provenance::User, catalog_ref: None,
        rated_va: 3000.0, max_va: 3000.0, phases: 1, voltage_v: 230.0, fuel_curve: vec![[0.0, 0.3], [1.0, 1.2]], fuel_unit: "L".into(), datasheet_ref: String::new() });
    p.island_plan = Some(IslandPlan { minimum_generator_pct: 30.0, minimum_run_hours: 2, charge_battery: true, start_soc_pct: 20.0, stop_soc_pct: 80.0,
        fuel_price: 1.2, fuel_escalation_pct: 2.0, generator_investment: 3000.0, generator_replacement_year: 8, generator_replacement_cost: 0.0,
        estimate_replacements: true, reference_fuel_per_kwh: None, extras: None });
    p.storage.as_mut().unwrap().generator_id = Some("gen".into());
    p.economics.horizon_years = 8;
    p.economics.inverter_replacement_year = 10;
    p.economics.inverter_replacement_cost = 0.0;
    let base = run(&p);
    assert!(base.lifetime.is_none());
    set(&mut p, "/simulation/lifetime", serde_json::json!({"degradation_pct_per_year": 2.0, "battery_calendar_fade_pct_per_year": 2.0}));
    let r = run(&p);
    // Year 1 of the table is the simulated year.
    assert_eq!(r.balance.generator_fuel.to_bits(), base.balance.generator_fuel.to_bits());
    let t = r.lifetime.expect("off-grid table");
    assert_eq!(t.years.len(), 8);
    assert!((t.years[0].generator_fuel - r.balance.generator_fuel).abs() < 1e-9 && t.years[0].generator_fuel > 0.0);
    // Less PV and a smaller battery need more generator fuel (or leave more load unserved) in the last year.
    assert!(t.years[7].generator_fuel >= t.years[0].generator_fuel && t.years[7].pv_kwh < t.years[0].pv_kwh);
    assert!(t.years[7].battery_capacity_pct.unwrap() < t.years[0].battery_capacity_pct.unwrap());
    assert!(t.years[7].unserved_kwh >= t.years[0].unserved_kwh);
}

#[test]
fn cold_cells_accept_less_charge_power() {
    let mut inv = flat_inverter(10.0);
    inv.start_power_w = None;
    let mut p = storage_project();
    p.storage.as_mut().unwrap().initial_soc_pct = 0.0;
    let mut node = thermal(0.0);
    (node.charge_full_above_c, node.charge_stop_below_c) = (Some(10.0), Some(0.0));
    assert!(node.valid() && (node.charge_factor(5.0) - 0.5).abs() < 1e-12 && node.charge_factor(-3.0) == 0.0 && node.charge_factor(12.0) == 1.0);
    p.storage.as_mut().unwrap().strategy.effects = Some(effects(Some(node), None));
    let run = |ambient: f32| dispatch_with_ambient(&p, &[unit("pv", &inv, vec![4000.0])], &[0.0], &[12], 1.0, &[ambient]).unwrap();
    // 5 kW charge limit: 4 kW of PV is stored at 25 C, half the limit (2.5 kW) at 5 C, nothing below 0 C.
    assert!((f64::from(run(25.0).flows.soc_pct[0]) - 40.0).abs() < 1e-3);
    assert!((f64::from(run(5.0).flows.soc_pct[0]) - 25.0).abs() < 1e-3);
    let frozen = run(-5.0);
    assert!(f64::from(frozen.flows.soc_pct[0]).abs() < 1e-3 && (f64::from(frozen.flows.export[0]) - 4000.0).abs() < 1e-3);
    assert!(frozen.balance.max_abs_residual_wh < 1e-6);
    // Half-set derating is invalid.
    let mut half = thermal(0.0);
    half.charge_full_above_c = Some(10.0);
    assert!(!half.valid());
}

#[test]
fn hot_or_cold_cells_age_faster_per_cycle() {
    let mut node = thermal(0.0);
    (node.cycle_ageing_factor_per_10k_cold, node.cycle_ageing_factor_per_10k_hot) = (1.5, 2.0);
    assert!((node.cycle_ageing_factor(35.0) - 2.0).abs() < 1e-12 && (node.cycle_ageing_factor(15.0) - 1.5).abs() < 1e-12 && node.cycle_ageing_factor(25.0) == 1.0);
    let mut p = storage_project();
    p.storage.as_mut().unwrap().strategy.effects = Some(effects(Some(node), None));
    let hours: Vec<u32> = (0..10).collect();
    let fade = |ambient: f32| { let r = dispatch_with_ambient(&p, &[], &[1000.0; 10], &hours, 1.0, &[ambient; 10]).unwrap(); (100.0 - r.balance.battery_capacity_after_pct, r.balance.battery_full_cycles) };
    let (warm, warm_cycles) = fade(25.0);
    let (hot, hot_cycles) = fade(35.0);
    let (cold, _) = fade(15.0);
    // One full cycle of 6000 at 20 % end-of-life fade; the reported cycle count is unchanged.
    assert!((warm - 0.2 * 100.0 / 6000.0).abs() < 1e-9, "{warm}");
    assert!((hot / warm - 2.0).abs() < 1e-6 && (cold / warm - 1.5).abs() < 1e-6, "{hot} {cold} {warm}");
    assert!((hot_cycles - warm_cycles).abs() < 1e-12);
}

fn step_project(inverter_kw: f64, full_feed_in: bool, step_min: u32) -> Project {
    let mut p = grid_project();
    set(&mut p, "/arrays/0/target_kwp", serde_json::json!(8.0));
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
    p.set_mode(solarcraft_model::DesignMode::Detailed);
    let spec = InverterSpec::generic(inverter_kw);
    let id = spec.id.clone();
    p.library.ensure_inverter(spec);
    set(&mut p, "/arrays/0/inverter_id", serde_json::json!(id));
    p.loads.profile = LoadProfile::Synthetic { profile: SyntheticProfile::Residential };
    if full_feed_in { p.grid.feed_in = solarcraft_model::plant::FeedIn::Full; }
    set(&mut p, "/simulation/sub_hourly", serde_json::json!({"step_min": step_min, "full_ledger": true}));
    p
}

#[test]
fn energy_totals_of_a_plant_without_storage_do_not_depend_on_the_step() {
    let rel = |a: f64, b: f64| (a - b).abs() / b;
    let mut last_clipped = 0.0;
    for step in [30u32, 15, 5, 1] {
        // No clipping: AC energy within 0.1 % of the hourly run at every step, surplus and full feed-in.
        for full in [false, true] {
            let r = run(&step_project(12.0, full, step));
            let sub = r.sub_hourly.expect("sub-hourly");
            let l = sub.ledger.expect("ledger");
            assert!(rel(l.sub_hourly.pv_kwh, l.hourly.pv_kwh) < 1e-3, "step {step} full {full}: {} {}", l.sub_hourly.pv_kwh, l.hourly.pv_kwh);
            assert!(l.sub_hourly.max_residual_wh < 1e-3);
            assert!((l.sub_hourly.load_kwh - l.hourly.load_kwh).abs() < 1e-6 * l.hourly.load_kwh);
            if full {
                // Everything is sold and the load is bought: export follows PV, import does not move.
                assert!(rel(l.sub_hourly.export_kwh, l.hourly.export_kwh) < 1e-3);
                assert!(rel(l.sub_hourly.import_kwh, l.hourly.import_kwh) < 1e-4);
                assert_eq!(sub.sub_hourly.self_consumption_rate, 0.0);
            }
        }
        // An undersized inverter clips more as the step shrinks: hourly means hide the minute peaks.
        let l = run(&step_project(6.0, false, step)).sub_hourly.unwrap().ledger.unwrap();
        assert!(l.sub_hourly.clipped_kwh > l.hourly.clipped_kwh && l.sub_hourly.clipped_kwh > last_clipped, "step {step}");
        last_clipped = l.sub_hourly.clipped_kwh;
    }
}

#[test]
fn inverter_temperature_derating_limits_the_ac_output_by_hour() {
    let with_curve = |curve: Vec<[f64; 2]>| {
        let mut p = step_project(6.0, false, 30);
        p.simulation.sub_hourly = None;
        let id = p.arrays[0].inverter_id.value.clone();
        let inv = p.library.inverters.iter_mut().find(|i| i.id == id).unwrap();
        inv.temperature_derating = curve;
        run(&p)
    };
    let clip = |r: &SimResult| r.energy_ledger.iter().find(|s| s.key == "clipping").map_or(0.0, |s| -s.delta);
    let plain = with_curve(vec![]);
    // Full rating up to 10 °C, half of it from 20 °C, off above 60 °C.
    let hot = with_curve(vec![[10.0, 6000.0], [20.0, 3000.0], [60.0, 3000.0]]);
    assert!(hot.annual.ac_kwh < plain.annual.ac_kwh - 50.0 && clip(&hot) > clip(&plain) + 50.0, "{} {} / {} {}", hot.annual.ac_kwh, plain.annual.ac_kwh, clip(&hot), clip(&plain));
    // No hour delivers more than the limit at its temperature.
    let w = weather();
    let limit = |t: f64| if t <= 10.0 { 6000.0 } else if t <= 20.0 { 6000.0 - 300.0 * (t - 10.0) } else { 3000.0 };
    for (k, h) in w.hours.iter().enumerate() { assert!(f64::from(hot.hourly.ac_w[k]) <= limit(h.temp_air) + 1e-3, "hour {k}"); }
    // A curve above the rating (more power when cold) removes clipping instead.
    let cold = with_curve(vec![[25.0, 9000.0], [40.0, 6000.0]]);
    assert!(clip(&cold) < clip(&plain) && cold.annual.ac_kwh > plain.annual.ac_kwh);
    // The ledger closes with the curve.
    assert!(hot.manifest.ledger_closure_error_kwh.abs() < 1e-6);
}

#[test]
fn the_adaptive_step_refines_only_variable_hours_and_matches_the_uniform_step() {
    let ledger = |adaptive: Option<f64>| {
        let mut p = step_project(6.0, false, 5);
        let mut cfg = serde_json::json!({"step_min": 5, "full_ledger": true});
        if let Some(tol) = adaptive { cfg["adaptive"] = serde_json::json!(true); cfg["adaptive_tolerance_pct"] = serde_json::json!(tol); }
        set(&mut p, "/simulation/sub_hourly", cfg);
        let started = std::time::Instant::now();
        let r = run(&p);
        (r.sub_hourly.unwrap().ledger.unwrap(), started.elapsed().as_secs_f64())
    };
    let (uniform, _) = ledger(None);
    // Zero tolerance refines every hour that varies at all: the same totals as the uniform step.
    let (exact, _) = ledger(Some(0.0));
    let close = |a: f64, b: f64, rel: f64| (a - b).abs() <= rel * b.abs().max(1.0);
    for (a, b) in [(exact.sub_hourly.pv_kwh, uniform.sub_hourly.pv_kwh), (exact.sub_hourly.import_kwh, uniform.sub_hourly.import_kwh),
        (exact.sub_hourly.export_kwh, uniform.sub_hourly.export_kwh), (exact.sub_hourly.clipped_kwh, uniform.sub_hourly.clipped_kwh)] {
        assert!(close(a, b, 1e-6), "{a} {b}");
    }
    assert!((exact.sub_hourly.self_consumption_rate - uniform.sub_hourly.self_consumption_rate).abs() < 1e-6);
    assert!((exact.sub_hourly.autarky - uniform.sub_hourly.autarky).abs() < 1e-6);
    assert!(close(exact.sub_hourly.peak_import_kw, uniform.sub_hourly.peak_import_kw, 1e-6));
    let sum = |v: &[f32]| v.iter().map(|x| f64::from(*x)).sum::<f64>() / 1000.0;
    assert!(close(sum(&exact.aggregated.export_wh), uniform.sub_hourly.export_kwh, 1e-4));
    // A 2 % tolerance leaves steady hours hourly and stays within 0.1 % of the uniform energy totals.
    let (loose, _) = ledger(Some(2.0));
    let count = |l: &solarcraft_engine::subhourly::LedgerComparison| l.notes[0].split(' ').nth(2).and_then(|x| x.parse::<usize>().ok()).unwrap();
    assert!(count(&loose) < count(&exact), "{} {}", loose.notes[0], exact.notes[0]);
    assert!(close(loose.sub_hourly.pv_kwh, uniform.sub_hourly.pv_kwh, 1e-3));
    assert!(close(loose.sub_hourly.export_kwh, uniform.sub_hourly.export_kwh, 1e-3));
    // With a battery the uniform step is used and the reason is noted.
    let mut b = grid_battery(6.0);
    set(&mut b, "/simulation/sub_hourly", serde_json::json!({"step_min": 15, "full_ledger": true, "adaptive": true}));
    let l = run(&b).sub_hourly.unwrap().ledger.unwrap();
    assert!(l.notes.iter().any(|n| n.contains("uniform step was used")));
}

#[test]
fn each_battery_group_carries_its_own_effects() {
    let two_groups = |first: BatteryEffects| {
        let mut p = storage_project();
        let mut second = p.storage.clone().unwrap();
        second.strategy.effects = None;
        p.storage.as_mut().unwrap().strategy.effects = Some(first);
        p.additional_storage.push(second);
        p
    };
    // Cold: the first group's thermal node derates its window to 70 %; the second group has no effects.
    let p = two_groups(effects(Some(thermal(1.0)), None));
    let codes: Vec<_> = solarcraft_model::validate::validate(&p).into_iter().map(|i| i.code).collect();
    assert!(!codes.iter().any(|&c| c == "STORAGE_STRATEGY_BANKS" || c == "BATTERY_EFFECTS"), "{codes:?}");
    let r = dispatch_with_ambient(&p, &[], &vec![2000.0; 12], &(0..12).collect::<Vec<u32>>(), 1.0, &vec![-5.0; 12]).unwrap();
    let [cold, plain] = r.flows.battery_banks.as_slice() else { panic!("two battery meters expected") };
    let delivered = |bank: &solarcraft_engine::energy::BatteryBankFlow| bank.discharge_wh.iter().map(|x| f64::from(*x)).sum::<f64>();
    assert!((delivered(cold) - 7000.0).abs() < 1e-3 && (delivered(plain) - 10_000.0).abs() < 1e-3, "{} {}", delivered(cold), delivered(plain));
    assert!((r.balance.import_kwh - 7.0).abs() < 1e-6);
    assert!(cold.temp_c.len() == 12 && cold.temp_c.iter().all(|t| (f64::from(*t) + 5.0).abs() < 1e-6) && plain.temp_c.is_empty());
    assert!((r.balance.battery_temp_mean_c.unwrap() + 5.0).abs() < 1e-9 && r.balance.max_abs_residual_wh < 1e-6);
    // Calendar fade: one idle year at full charge ages only the first group (4 %); the plant reports the capacity-weighted 2 %.
    let calendar = CalendarAgeing { fade_pct_per_year_ref: 2.0, activation_kj_per_mol: 40.0, reference_c: 25.0, soc_stress_full: 2.0, soc_stress_empty: 0.5 };
    let p = two_groups(effects(None, Some(calendar)));
    let r = dispatch_with_ambient(&p, &[], &vec![0.0; 8760], &(0..8760).collect::<Vec<u32>>(), 1.0, &vec![25.0; 8760]).unwrap();
    assert!((r.balance.battery_calendar_fade_pct - 2.0).abs() < 1e-9, "{}", r.balance.battery_calendar_fade_pct);
    assert!((r.balance.battery_capacity_after_pct - 98.0).abs() < 1e-9, "{}", r.balance.battery_capacity_after_pct);
}

#[test]
fn several_battery_groups_use_the_cell_model_efficiencies() {
    let ecm = Ecm { ocv_soc: vec![[0.0, 3.0], [0.5, 3.6], [1.0, 4.2]], cell_capacity_ah: 20.0, r_cell_mohm: 20.0, max_charge_c: 0.5, max_discharge_c: 1.0, coulombic_efficiency: 0.995, series_cells: None };
    let hours: Vec<u32> = (0..4).collect();
    let mut single = storage_project();
    single.library.batteries[0].cell_model = Some(CellModel::Ecm(ecm));
    let alone = dispatch(&single, &[], &[1000.0; 4], &hours, 1.0).unwrap();
    // Two identical groups share a doubled load by converter rating, so each one sees the single group's power.
    let mut pair = single.clone();
    pair.additional_storage.push(pair.storage.clone().unwrap());
    let shared = dispatch(&pair, &[], &[2000.0; 4], &hours, 1.0).unwrap();
    let [first, second] = shared.flows.battery_banks.as_slice() else { panic!("two battery meters expected") };
    for (k, &soc) in alone.flows.soc_pct.iter().enumerate() {
        assert!((first.soc_pct[k] - soc).abs() < 1e-4 && (second.soc_pct[k] - soc).abs() < 1e-4, "{k}: {} {} {soc}", first.soc_pct[k], second.soc_pct[k]);
    }
    // Without the cell model the same discharge costs less stored energy.
    let mut plain = pair.clone();
    let mut spec = plain.library.batteries[0].clone();
    spec.id = "plain".into();
    spec.cell_model = None;
    plain.library.batteries.push(spec);
    plain.additional_storage[0].battery_id = "plain".into();
    let mixed = dispatch(&plain, &[], &[2000.0; 4], &hours, 1.0).unwrap();
    let [cell, simple] = mixed.flows.battery_banks.as_slice() else { panic!("two battery meters expected") };
    assert!(cell.soc_pct[3] + 0.1 < simple.soc_pct[3], "{} vs {}", cell.soc_pct[3], simple.soc_pct[3]);
    assert!(shared.balance.max_abs_residual_wh < 1e-6 && mixed.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn single_axis_tracker_rows_get_rear_irradiance_at_each_rotation() {
    let bifacial = |tracking: Option<serde_json::Value>, azimuth: f64| {
        let mut p = grid_project();
        p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
        set(&mut p, "/arrays/0/tilt", serde_json::json!(0.0));
        set(&mut p, "/arrays/0/azimuth", serde_json::json!(azimuth));
        set(&mut p, "/arrays/0/bifacial_rows", serde_json::json!({"slant_width_m": 2.0, "row_pitch_m": 5.0, "lower_edge_m": 1.5, "mounting_shade": 0.0, "uniform_ground": true}));
        if let Some(t) = tracking { set(&mut p, "/arrays/0/tracking", t); }
        for module in &mut p.library.modules { module.bifaciality = Some(0.7); }
        let codes: Vec<_> = solarcraft_model::validate::validate(&p).into_iter().map(|i| i.code).collect();
        assert!(!codes.iter().any(|&c| c.starts_with("BIFACIAL")), "{codes:?}");
        let r = run(&p);
        let rear = r.array_irradiation[0].rear.clone().expect("rear irradiance");
        assert!(matches!(rear.source, solarcraft_engine::RearSource::RowGeometry));
        (rear.monthly_kwh_m2.iter().sum::<f64>(), r)
    };
    let tracker = |max: f64| serde_json::json!({"kind": "single_axis", "axis_azimuth_deg": 180.0, "axis_tilt_deg": 0.0, "max_rotation_deg": max, "backtracking_gcr": null});
    // Held flat, the N-S tracker rows are the same flat rows as a fixed array facing east. The tracker
    // faces east or west with the sun; the ray sampling of the row model is not exactly mirror-symmetric.
    let (flat_fixed, _) = bifacial(None, 90.0);
    let (flat_tracked, _) = bifacial(Some(tracker(0.0)), 90.0);
    assert!(flat_fixed > 1.0 && (flat_tracked - flat_fixed).abs() < 1e-3 * flat_fixed, "{flat_tracked} vs {flat_fixed}");
    // Turning rows show their rear more to the sky and change the rear irradiation.
    let (turning, r) = bifacial(Some(tracker(60.0)), 90.0);
    assert!((turning - flat_fixed).abs() > 0.01 * flat_fixed, "{turning} vs {flat_fixed}");
    assert!(r.warnings.iter().any(|n| n.code == "BIFACIAL_REAR_ROWS"));
}
