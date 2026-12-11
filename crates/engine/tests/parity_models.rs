// SPDX-License-Identifier: GPL-3.0-or-later
//! Optional system, storage and island models (ELEC-007/008/012, STO-001/003/008/012, SIM-016) on
//! small hourly fixtures: each one shows its effect and keeps the hourly balance closed.
use solarcraft_engine::energy::{dispatch, UnitInput};
use solarcraft_model::cellmodel::{CellModel, LeadAcid, RateModel};
use solarcraft_model::demand::{IslandExtras, IslandPlan};
use solarcraft_model::equipment::{BatteryInverterSpec, BatterySpec, GeneratorSpec, InverterSpec, Provenance, VoltageCurve, VoltageEfficiency};
use solarcraft_model::plant::{BatteryModel, Coupling, EnergyUse, GridService, Outage, Storage};
use solarcraft_model::sysext::{BackupBehaviour, ChargeController, SystemConsumption, Transformer};
use solarcraft_model::Project;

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

fn unit<'a>(spec: &'a InverterSpec, dc: Vec<f64>) -> UnitInput<'a> {
    let v = dc.iter().map(|w| if *w > 0.0 { 350.0 } else { 0.0 }).collect();
    UnitInput { id: "pv", spec, dc_w: dc, v_dc: v , ac_cap_w: vec![] }
}

fn w(x: f32) -> f64 { f64::from(x) }

fn hours(n: u32) -> Vec<u32> { (0..n).collect() }

#[test]
fn voltage_dependent_efficiency_interpolates_between_three_curves() {
    let mut inv = flat_inverter(5.0);
    inv.pdc_nominal_w = Some(5000.0);
    let curve = |eta: f64| vec![[0.1, eta - 0.05], [0.5, eta], [1.0, eta - 0.01]];
    inv.voltage_efficiency = Some(VoltageEfficiency { curves: vec![
        VoltageCurve { v_dc: 200.0, curve: curve(0.94) }, VoltageCurve { v_dc: 400.0, curve: curve(0.97) }, VoltageCurve { v_dc: 800.0, curve: curve(0.96) }] });
    assert!(inv.voltage_efficiency.as_ref().unwrap().valid());
    let at = |v: f64| inv.efficiency_v(2500.0, Some(v));
    assert!((at(200.0) - 0.94).abs() < 1e-12 && (at(400.0) - 0.97).abs() < 1e-12 && (at(800.0) - 0.96).abs() < 1e-12);
    assert!((at(300.0) - 0.955).abs() < 1e-12, "linear in voltage between the first two curves");
    assert!((at(100.0) - 0.94).abs() < 1e-12 && (at(1000.0) - 0.96).abs() < 1e-12, "held outside the range");
    // Part load: half of the way up the first knot interval of the nominal curve.
    assert!((inv.efficiency_v(1500.0, Some(400.0)) - (0.92 + 0.5 * 0.05)).abs() < 1e-12);
    // The dispatch uses it: more voltage-dependent loss at 200 V than at 400 V.
    let low = UnitInput { id: "pv", spec: &inv, dc_w: vec![2500.0], v_dc: vec![200.0] , ac_cap_w: vec![] };
    let high = UnitInput { id: "pv", spec: &inv, dc_w: vec![2500.0], v_dc: vec![400.0] , ac_cap_w: vec![] };
    let p = grid_project();
    let (a, b) = (dispatch(&p, &[low], &[0.0], &[12], 1.0).unwrap(), dispatch(&p, &[high], &[0.0], &[12], 1.0).unwrap());
    assert!((w(a.flows.export[0]) - 2500.0 * 0.94).abs() < 1e-2 && (w(b.flows.export[0]) - 2500.0 * 0.97).abs() < 1e-2);
    assert!(a.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn transformer_charges_no_load_and_copper_losses_and_can_disconnect_at_night() {
    let inv = flat_inverter(5.0);
    let mut p = grid_project();
    p.plant_extras.transformer = Some(Transformer { rated_kva: 10.0, no_load_loss_w: 20.0, load_loss_w: 100.0, night_disconnect: false });
    let run = |p: &Project| dispatch(p, &[unit(&inv, vec![4000.0, 0.0])], &[0.0, 0.0], &[12, 0], 1.0).unwrap();
    let r = run(&p);
    // 4 kW through a 10 kVA unit: copper loss 100 W * 0.4^2 = 16 W; no-load 20 W in both hours.
    assert!((r.balance.transformer_loss_kwh - 0.016).abs() < 1e-9 && (r.balance.transformer_no_load_kwh - 0.040).abs() < 1e-9);
    assert!((w(r.flows.export[0]) - (4000.0 - 36.0)).abs() < 1e-2 && (w(r.flows.import[1]) - 20.0).abs() < 1e-3);
    assert!((r.balance.standby_kwh - 0.040).abs() < 1e-9 && r.balance.max_abs_residual_wh < 1e-9);
    p.plant_extras.transformer.as_mut().unwrap().night_disconnect = true;
    let r = run(&p);
    assert_eq!(w(r.flows.import[1]), 0.0);
    assert!((r.balance.transformer_no_load_kwh - 0.020).abs() < 1e-9 && r.balance.max_abs_residual_wh < 1e-9);
    // Without the block nothing changes.
    p.plant_extras = Default::default();
    let r = run(&p);
    assert_eq!((r.balance.transformer_loss_kwh, r.balance.standby_kwh, w(r.flows.export[0])), (0.0, 0.0, 4000.0));
}

#[test]
fn system_self_consumption_counts_monitoring_and_tracker_motors_in_the_balance() {
    let inv = flat_inverter(5.0);
    let mut p = grid_project();
    p.plant_extras.consumption = Some(SystemConsumption { monitoring_w: 10.0, tracker_motor_w: 50.0, tracker_count: Some(2) });
    let r = dispatch(&p, &[unit(&inv, vec![1000.0, 0.0])], &[0.0, 0.0], &[12, 0], 1.0).unwrap();
    // Daylight: 10 + 2 * 50 W; night: monitoring only.
    assert!((r.balance.system_consumption_kwh - 0.120).abs() < 1e-9 && (r.balance.standby_kwh - 0.120).abs() < 1e-9);
    assert!((w(r.flows.export[0]) - 890.0).abs() < 1e-3 && (w(r.flows.import[1]) - 10.0).abs() < 1e-3);
    assert!(r.balance.max_abs_residual_wh < 1e-9);
}

#[test]
fn charge_controller_charges_the_battery_straight_from_the_pv_input() {
    let inv = flat_inverter(5.0);
    let mut p = storage_project();
    {
        let st = p.storage.as_mut().unwrap();
        st.initial_soc_pct = 20.0;
        st.strategy.charge_controller = Some(ChargeController { unit_id: "pv".into(), efficiency: 0.95, max_current_a: 10.0, battery_voltage_v: Some(100.0) });
    }
    let r = dispatch(&p, &[unit(&inv, vec![3000.0, 400.0])], &[0.0, 0.0], &[12, 13], 1.0).unwrap();
    // 10 A at 100 V is 1000 W into the battery: 1052.6 W of PV input at 95 % efficiency; the rest is clipped.
    let used: f64 = 1000.0 / 0.95;
    assert!((w(r.flows.batt_charge[0]) - used).abs() < 1e-2 && (w(r.flows.clipped[0]) - (3000.0 - used)).abs() < 1e-2);
    assert_eq!((w(r.flows.export[0]), w(r.flows.pv_ac[0])), (0.0, 0.0), "no AC output: the unit is not converted");
    // Below the limit all of the PV input is accepted.
    assert!((w(r.flows.batt_charge[1]) - 400.0).abs() < 1e-2 && w(r.flows.clipped[1]).abs() < 1e-3);
    assert!((r.balance.pv_to_battery_dc_kwh - (used + 400.0) / 1000.0).abs() < 1e-9);
    assert!((r.balance.batt_conversion_loss_kwh - (used + 400.0) * 0.05 / 1000.0).abs() < 1e-9);
    assert!(r.balance.max_abs_residual_wh < 1e-6);
    // The battery then discharges through its battery inverter into the load.
    let r = dispatch(&p, &[unit(&inv, vec![3000.0, 0.0])], &[0.0, 800.0], &[12, 20], 1.0).unwrap();
    assert!((w(r.flows.battery_to_load[1]) - 800.0).abs() < 1e-6 && w(r.flows.import[1]) == 0.0 && r.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn transfer_time_loses_the_critical_load_at_the_start_of_an_outage() {
    let mut p = storage_project();
    p.storage.as_mut().unwrap().outages = vec![Outage { start_hour: 1, hours: 2 }];
    p.loads.critical_fraction = 0.5;
    let loads = [1000.0; 4];
    let plain = dispatch(&p, &[], &loads, &hours(4), 1.0).unwrap();
    assert_eq!(plain.balance.unserved_kwh, 0.0);
    p.plant_extras.backup = Some(BackupBehaviour { transfer_time_s: 36.0, require_grid_forming: false });
    let r = dispatch(&p, &[], &loads, &hours(4), 1.0).unwrap();
    // 1 % of the hour: 5 Wh of the 500 W critical load, in the first outage hour only.
    assert_eq!(r.flows.unserved, [0.0, 5.0, 0.0, 0.0]);
    assert!((r.balance.transfer_unserved_kwh - 0.005).abs() < 1e-12 && (r.balance.unserved_kwh - 0.005).abs() < 1e-12);
    assert!((w(r.flows.load_served[1]) - 495.0).abs() < 1e-3 && w(r.flows.load_served[2]) == 500.0);
    assert!(r.balance.max_abs_residual_wh < 1e-9);
}

#[test]
fn pv_in_an_outage_needs_a_grid_forming_device() {
    let inv = flat_inverter(5.0);
    let mut p = storage_project();
    p.storage.as_mut().unwrap().outages = vec![Outage { start_hour: 1, hours: 2 }];
    p.library.battery_inverters[0].grid_forming = Some(false);
    p.plant_extras.backup = Some(BackupBehaviour { transfer_time_s: 0.0, require_grid_forming: true });
    let dc = vec![2000.0; 4];
    let r = dispatch(&p, &[unit(&inv, dc.clone())], &[0.0; 4], &hours(4), 1.0).unwrap();
    assert_eq!(r.flows.pv_dc, [2000.0, 0.0, 0.0, 2000.0]);
    assert!((r.balance.pv_blocked_outage_kwh - 4.0).abs() < 1e-12 && r.balance.max_abs_residual_wh < 1e-6);
    // A grid-forming battery inverter keeps PV running; so does leaving the check off.
    p.library.battery_inverters[0].grid_forming = None;
    assert_eq!(dispatch(&p, &[unit(&inv, dc.clone())], &[0.0; 4], &hours(4), 1.0).unwrap().flows.pv_dc, [2000.0; 4]);
    p.library.battery_inverters[0].grid_forming = Some(false);
    p.plant_extras.backup = None;
    assert_eq!(dispatch(&p, &[unit(&inv, dc)], &[0.0; 4], &hours(4), 1.0).unwrap().flows.pv_dc, [2000.0; 4]);
    // The model warns about an outage that PV cannot use, and stays quiet with a grid-forming device.
    let warns = |p: &Project| solarcraft_model::validate::validate(p).iter().any(|i| i.code == "BACKUP_NO_GRID_FORMING");
    assert!(warns(&p));
    p.library.battery_inverters[0].grid_forming = None;
    assert!(!warns(&p));
}

#[test]
fn every_generator_start_burns_start_up_fuel() {
    let mut p = storage_project();
    let generator = GeneratorSpec { id: "generator".into(), manufacturer: "Fixture".into(), model: "750 W".into(), provenance: Provenance::User,
        rated_va: 750.0, max_va: 750.0, phases: 1, voltage_v: 230.0, fuel_curve: vec![[0.0, 0.0], [1.0, 0.5]], fuel_unit: "L".into(), catalog_ref: None, datasheet_ref: String::new() };
    let st = p.storage.as_mut().unwrap();
    st.initial_soc_pct = 0.0;
    st.generator_id = Some("generator".into());
    st.outages = vec![Outage { start_hour: 1, hours: 2 }];
    p.library.generators.push(generator);
    p.loads.critical_fraction = 1.0;
    let plan = |extras| IslandPlan { minimum_generator_pct: 0.0, minimum_run_hours: 0, charge_battery: false, start_soc_pct: 0.0, stop_soc_pct: 0.0, fuel_price: 1.0,
        fuel_escalation_pct: 0.0, generator_investment: 0.0, generator_replacement_year: 0, generator_replacement_cost: 0.0, estimate_replacements: false,
        reference_fuel_per_kwh: None, extras };
    let run = |p: &Project| dispatch(p, &[], &[0.0, 700.0, 700.0, 0.0, 700.0], &hours(5), 1.0).unwrap().balance;
    let plain = run(&p);
    assert_eq!(plain.generator_starts, 1);
    p.island_plan = Some(plan(Some(IslandExtras { generator_start_fuel: 0.4, ..Default::default() })));
    let with_start = run(&p);
    assert_eq!(with_start.generator_starts, 1);
    assert!((with_start.generator_fuel - plain.generator_fuel - 0.4).abs() < 1e-9);
}

#[test]
fn lead_acid_kibam_limits_discharge_power_and_the_balance_still_closes() {
    let lead = |rate| LeadAcid { rate, charge_efficiency_low_soc: 0.9, charge_efficiency_full: 0.7, efficiency_taper_start_pct: 80.0, discharge_efficiency: 0.95,
        absorption_start_pct: 80.0, float_charge_fraction: 0.05, cycles_at_full_dod: 400.0, wohler_exponent: 1.2 };
    let mut p = storage_project();
    p.library.batteries[0].p_discharge_max_kw = 5.0;
    let loads = [5000.0; 4];
    let plain = dispatch(&p, &[], &loads, &hours(4), 1.0).unwrap();
    assert_eq!(w(plain.flows.batt_discharge[0]), 5000.0);
    p.library.batteries[0].cell_model = Some(CellModel::LeadAcid(lead(RateModel::Kibam { c: 0.3, k_per_h: 0.5 })));
    let kibam = dispatch(&p, &[], &loads, &hours(4), 1.0).unwrap();
    assert!(w(kibam.flows.batt_discharge[0]) < 3700.0 && w(kibam.flows.batt_discharge[0]) > 3300.0, "{}", w(kibam.flows.batt_discharge[0]));
    assert!(w(kibam.flows.batt_discharge[3]) < w(kibam.flows.batt_discharge[0]), "the available well is drawn down");
    assert!(kibam.balance.max_abs_residual_wh < 1e-6 && kibam.balance.battery_capacity_after_pct <= 100.0);
    // Peukert: the same delivered energy takes more from the battery at a high rate.
    p.library.batteries[0].cell_model = Some(CellModel::LeadAcid(lead(RateModel::Peukert { exponent: 1.3, rated_hours: 20.0 })));
    let high = dispatch(&p, &[], &[4000.0], &[0], 1.0).unwrap();
    let low = dispatch(&p, &[], &[400.0], &[0], 1.0).unwrap();
    let drawn = |r: &solarcraft_engine::energy::EnergyResult, out: f64| (100.0 - w(r.flows.soc_pct[0])) / 100.0 * 10_000.0 / out;
    assert!(drawn(&high, 4000.0) > 1.3 * drawn(&low, 400.0), "{} vs {}", drawn(&high, 4000.0), drawn(&low, 400.0));
    assert!(high.balance.max_abs_residual_wh < 1e-6 && low.balance.max_abs_residual_wh < 1e-6);
}

fn weather() -> solarcraft_weather::Weather {
    use solarcraft_pv::{irradiance as irr, spa};
    use solarcraft_weather::{Hour, Provenance as WeatherProvenance, Weather};
    let (lat, lon) = (47.0, 8.0);
    let obs = spa::Observer::new(lat, lon, 0.0);
    let start = solarcraft_pv::days_from_civil(2025, 1, 1) * 86400;
    let hours = (0..8760).map(|h| {
        let t = start + h * 3600 + 1800;
        let sp = spa::solar_position(t as f64, &obs, 69.0);
        let ghi = irr::clearsky_haurwitz(sp.apparent_zenith);
        let (dni, dhi) = irr::erbs(ghi, sp.apparent_zenith, irr::dni_extra(solarcraft_pv::day_of_year_utc(t as f64) as f64, 1366.1));
        Hour { unix_mid: t, unix_start: None, ghi, dni, dhi, temp_air: 10.0 + 14.0 * ((h as f64 / 24.0 - 100.0) * std::f64::consts::TAU / 365.0).sin(), wind: 2.0, pressure: 101325.0 }
    }).collect();
    Weather { latitude: lat, longitude: lon, elevation: 0.0, horizon_applied: false, provenance: WeatherProvenance { provider: "synthetic".into(), dataset: "Haurwitz".into(), url: String::new(), retrieved_unix: 0, licence: "test".into(), notes: vec![] }, hours }
}

#[test]
fn simulation_shows_transformer_losses_in_the_ledger_and_cooling_in_the_load() {
    use solarcraft_model::plant::{LoadProfile, SyntheticProfile};
    use solarcraft_model::sysext::Cooling;
    let mut p = grid_project();
    p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(8.0)).unwrap();
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
    p.loads.profile = LoadProfile::Synthetic { profile: SyntheticProfile::Residential };
    p.loads.annual_kwh = 4000.0;
    let w = weather();
    let base = solarcraft_engine::simulate(&p, &w, "h", None, |_| true).unwrap();
    assert!(base.cooling.is_none() && base.energy_ledger.iter().all(|s| s.key != "transformer"));
    p.plant_extras.transformer = Some(Transformer { rated_kva: 10.0, no_load_loss_w: 30.0, load_loss_w: 150.0, night_disconnect: true });
    p.plant_extras.cooling = Some(Cooling { setpoint_c: 18.0, load_kw_per_k: 0.2, capacity_kw: 3.0, eer_at_25c: 4.0, eer_at_35c: 3.0, hours: Some([10, 20]) });
    let r = solarcraft_engine::simulate(&p, &w, "h", None, |_| true).unwrap();
    let step = r.energy_ledger.iter().find(|s| s.key == "transformer").expect("transformer step");
    assert!(step.delta < 0.0 && step.delta > -0.05 * base.annual.ac_kwh);
    assert!(r.manifest.ledger_closure_error_kwh.abs() < 1e-6);
    assert!(r.annual.ac_kwh < base.annual.ac_kwh && r.balance.transformer_loss_kwh > 0.0);
    // Night disconnection: the no-load loss only runs in producing hours, so it stays below 30 W for the whole year.
    assert!(r.balance.transformer_no_load_kwh < 0.030 * 8760.0 * 0.6 && r.balance.transformer_no_load_kwh > 0.0);
    let c = r.cooling.as_ref().expect("cooling result");
    assert!(c.demand_kwh > 0.0 && c.electric_kwh > 0.0 && c.seasonal_eer > 3.0 && c.seasonal_eer < 5.0 && c.hourly_wh.len() == 8760);
    assert!((r.balance.load_kwh - base.balance.load_kwh - c.electric_kwh).abs() < 1e-3, "cooling joins the load");
    assert!(r.balance.max_abs_residual_wh < 1e-3);
}

#[test]
fn each_battery_group_can_have_its_own_charge_controller() {
    let inv = flat_inverter(5.0);
    let mut p = storage_project();
    {
        let st = p.storage.as_mut().unwrap();
        st.initial_soc_pct = 20.0;
        st.strategy.charge_controller = Some(ChargeController { unit_id: "pv".into(), efficiency: 0.95, max_current_a: 10.0, battery_voltage_v: Some(100.0) });
    }
    let mut second = p.storage.clone().unwrap();
    second.strategy.charge_controller = Some(ChargeController { unit_id: "pv2".into(), efficiency: 0.9, max_current_a: 5.0, battery_voltage_v: Some(100.0) });
    p.additional_storage.push(second);
    let ac_only = UnitInput { id: "pv3", spec: &inv, dc_w: vec![2000.0, 0.0], v_dc: vec![350.0, 0.0], ac_cap_w: vec![] };
    let units = [unit(&inv, vec![3000.0, 0.0]), UnitInput { id: "pv2", spec: &inv, dc_w: vec![3000.0, 0.0], v_dc: vec![350.0, 0.0], ac_cap_w: vec![] }, ac_only];
    let r = dispatch(&p, &units, &[0.0, 800.0], &[12, 20], 1.0).unwrap();
    let [first, other] = r.flows.battery_banks.as_slice() else { panic!("two battery meters expected") };
    // Controller limits: 1000 W into the first group (1052.6 W of PV), 500 W into the second (555.6 W of PV).
    let (pv1, pv2) = (1000.0 / 0.95, 500.0 / 0.9);
    // The AC unit's 2000 W surplus is shared by converter rating on top of the controller charge.
    assert!((w(first.charge_wh[0]) - (pv1 + 1000.0)).abs() < 1e-2 && (w(other.charge_wh[0]) - (pv2 + 1000.0)).abs() < 1e-2,
        "{} {}", first.charge_wh[0], other.charge_wh[0]);
    assert!((w(r.flows.clipped[0]) - (6000.0 - pv1 - pv2)).abs() < 1e-2);
    assert!((w(r.flows.pv_ac[0]) - 2000.0).abs() < 1e-6 && w(r.flows.export[0]).abs() < 1e-6);
    assert!((r.balance.pv_to_battery_dc_kwh - (pv1 + pv2) / 1000.0).abs() < 1e-9);
    assert!((w(r.flows.batt_charge[0]) - (pv1 + pv2 + 2000.0)).abs() < 1e-2);
    // At night both groups discharge through their converters into the load.
    assert!((w(r.flows.battery_to_load[1]) - 800.0).abs() < 1e-6 && w(r.flows.import[1]) == 0.0);
    assert!(r.balance.max_abs_residual_wh < 1e-6, "{}", r.balance.max_abs_residual_wh);
}

#[test]
fn three_off_grid_days_match_the_hand_calculation() {
    // Hand fixture (SIM-016, STO-012). Each day: 00-06 h load 500 W, no PV; 06-18 h PV 1500 W, load 300 W;
    // 18-24 h load 2000 W, no PV. Lossless 10 kWh battery starting at 5 kWh; 750 VA generator whose
    // fuel rate is 0.2 L/h + 0.3 L/h x load fraction, no minimum loading or run time.
    // Day 1: night 3 kWh from the battery (2 kWh left); day surplus 1.2 kW x 12 h fills it (8 kWh in,
    // 6.4 kWh curtailed); evening 18-23 h from the battery (10 kWh), 23 h: generator 750 W, unmet 1250 Wh.
    // Days 2 and 3: night 00-06 h from the generator at 500 W (empty battery); the day refills all
    // 10 kWh (4.4 kWh curtailed), then the evening as on day 1. Curtailed: 6.4 + 2 x 4.4 = 15.2 kWh.
    // Generator: 3 x 750 + 2 x 6 x 500 = 8250 Wh in 3 runs (23-06 h joins across midnight);
    // fuel 3 x 0.5 + 12 x (0.2 + 0.3 x 2/3) = 6.3 L; unmet 3 x 1250 = 3750 Wh.
    let inv = flat_inverter(5.0);
    let mut p = storage_project();
    p.workflow.system = solarcraft_model::workflow::SystemType::OffGridGenerator;
    p.library.generators.push(GeneratorSpec { id: "generator".into(), manufacturer: "Fixture".into(), model: "750 VA".into(), provenance: Provenance::User,
        rated_va: 750.0, max_va: 750.0, phases: 1, voltage_v: 230.0, fuel_curve: vec![[0.0, 0.2], [1.0, 0.5]], fuel_unit: "L".into(), catalog_ref: None, datasheet_ref: String::new() });
    {
        let st = p.storage.as_mut().unwrap();
        st.initial_soc_pct = 50.0;
        st.generator_id = Some("generator".into());
    }
    let day = |h: usize| match h % 24 { 0..=5 => (0.0, 500.0), 6..=17 => (1500.0, 300.0), _ => (0.0, 2000.0) };
    let pv: Vec<f64> = (0..72).map(|h| day(h).0).collect();
    let load: Vec<f64> = (0..72).map(|h| day(h).1).collect();
    let r = dispatch(&p, &[unit(&inv, pv)], &load, &hours(72), 1.0).unwrap();
    let b = &r.balance;
    assert!((b.unserved_kwh - 3.75).abs() < 1e-9, "unmet {}", b.unserved_kwh);
    assert!((b.generator_kwh - 8.25).abs() < 1e-9, "generator {}", b.generator_kwh);
    assert_eq!(b.generator_starts, 3);
    assert!((b.generator_fuel - 6.3).abs() < 1e-9, "fuel {}", b.generator_fuel);
    assert!((b.curtailed_kwh - (6.4 + 2.0 * 4.4)).abs() < 1e-9, "curtailed {}", b.curtailed_kwh);
    assert!(b.import_kwh == 0.0 && b.export_kwh == 0.0 && b.max_abs_residual_wh < 1e-6);
    // Hour by hour: the battery runs empty at 23 h each evening and the generator takes over until sunrise.
    for d in 0..3 {
        let h = 24 * d + 23;
        assert!((w(r.flows.unserved[h]) - 1250.0).abs() < 1e-3 && (w(r.flows.generator[h]) - 750.0).abs() < 1e-3, "day {d}");
        if d > 0 { assert!((0..6).all(|k| (w(r.flows.generator[24 * d + k]) - 500.0).abs() < 1e-3), "night of day {d}"); }
    }
}

#[test]
fn a_weekly_ev_schedule_delivers_every_trip_and_its_pv_share_follows_the_ledger() {
    // STO-009 fixture: two vehicles plugged in on weekday evenings and nights and all weekend
    // (weekly schedule from the start of the year), solar-preferred charging with a departure target.
    use solarcraft_model::demand::{ChargeStrategy, Fleet, FleetGroup, WeeklyFleetSchedule, WeeklyScheduleOrigin};
    use solarcraft_model::plant::{LoadProfile, SyntheticProfile};
    let mut p = grid_project();
    p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(8.0)).unwrap();
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
    p.loads.profile = LoadProfile::Synthetic { profile: SyntheticProfile::Residential };
    p.loads.annual_kwh = 4000.0;
    let slots: Vec<bool> = (0..168).map(|h| { let (day, hour) = (h / 24, h % 24); day >= 5 || !(7..17).contains(&hour) }).collect();
    let departures_per_week = (0..168).filter(|&h| slots[(h + 167) % 168] && !slots[h]).count();
    assert_eq!(departures_per_week, 5);
    let group = FleetGroup { name: "Commuters".into(), vehicles: 2, battery_kwh: 60.0, initial_soc_pct: 50.0, departure_soc_pct: 60.0,
        trip_kwh: 8.0, weekdays: vec![], arrival_hour: 0, departure_hour: 0, charge_kw: 11.0, charge_efficiency: 0.9,
        discharge_kw: 0.0, discharge_efficiency: 1.0, strategy: ChargeStrategy::SolarPreferred,
        weekly_schedule: Some(WeeklyFleetSchedule { slots: slots.clone(), origin: WeeklyScheduleOrigin::YearStart }), surplus_start: None };
    p.fleet = Some(Fleet { groups: vec![group], site_charge_kw: 22.0, site_discharge_kw: 0.0, v2g: None });
    let r = solarcraft_engine::simulate(&p, &weather(), "h", None, |_| true).unwrap();
    let fleet = r.fleet.as_ref().expect("fleet result");
    let g = &fleet.groups[0];
    // Every departure of the year, as counted from the schedule, leaves at the target and drives its trip.
    let departures = (0..8760).filter(|&h| slots[(h + 167) % 168] && !slots[h % 168]).count() as u32 * 2;
    assert_eq!(g.departures, departures);
    assert_eq!(g.departures_below_target, 0);
    assert_eq!(g.unmet_travel_kwh, 0.0);
    assert!((g.travelled_kwh - f64::from(departures) * 8.0).abs() < 1e-6, "travelled {}", g.travelled_kwh);
    // Delivered energy equals the driving demand plus the change in stored energy; the conversion loss is the rest.
    assert!((g.charged_kwh * 0.9 - (g.travelled_kwh + g.final_kwh - g.initial_kwh)).abs() < 1e-3, "{g:?}");
    assert!((g.conversion_loss_kwh - 0.1 * g.charged_kwh).abs() < 1e-3);
    let ev: f64 = r.hourly.ev_wh.iter().map(|&x| w(x)).sum::<f64>() / 1000.0;
    assert!((ev - fleet.charge_kwh).abs() < 1e-3 && (fleet.charge_kwh - g.charged_kwh).abs() < 1e-3);
    // PV share: PV first serves the other loads, the rest of the PV in the ledger goes to the vehicles.
    let f = &r.flows;
    let direct: f64 = (0..8760).map(|h| w(r.hourly.ev_wh[h]).min((w(f.pv_ac[h]) - (w(f.load[h]) - w(r.hourly.ev_wh[h]))).max(0.0))).sum::<f64>() / 1000.0;
    assert!((fleet.pv_kwh - direct).abs() < 1e-3, "pv {} vs {direct}", fleet.pv_kwh);
    assert!(fleet.pv_kwh > 0.05 * fleet.charge_kwh && fleet.pv_kwh < fleet.charge_kwh, "{fleet:?}");
    assert!((fleet.pv_share_pct - 100.0 * fleet.pv_kwh / fleet.charge_kwh).abs() < 1e-9);
    // The vehicles' PV is part of the PV used on site; no battery, so the rest of the load comes from the grid.
    for h in 0..8760 { assert!((w(f.pv_to_load[h]) - w(f.pv_ac[h]).min(w(f.load[h]))).abs() < 1e-2, "hour {h}"); }
    assert!(r.balance.max_abs_residual_wh < 1e-3);
}
