// SPDX-License-Identifier: GPL-3.0-or-later
//! Storage strategies: delayed charging, maintenance charging, optimised dispatch and the
//! default-behaviour regression snapshot. Pure dispatch fixtures; no weather needed.
use solarcraft_engine::energy::{dispatch, dispatch_priced, Balance, DispatchPrices, EnergyResult, PeakReason, UnitInput};
use solarcraft_model::equipment::{BatteryInverterSpec, BatterySpec, InverterSpec};
use solarcraft_model::plant::{BatteryModel, Coupling, DelayedCharge, EnergyUse, GridService, MaintenanceCharge, MaintenanceKind, OptimizedDispatch, Storage, TimedBatteryOperation};
use solarcraft_model::Project;

fn storage(battery_id: String, coupling: Coupling) -> Storage {
    Storage {
        battery_id, units: 1, coupling, model: BatteryModel::Simple,
        soc_min_pct: 5.0, soc_max_pct: 100.0, initial_soc_pct: 50.0,
        backup_reserve_pct: 10.0, grid_services_pct: 20.0,
        charge_priority: vec![EnergyUse::Backup, EnergyUse::SelfConsumption, EnergyUse::GridServices],
        grid_charge_backup: true, grid_service: GridService::None, outages: vec![], generator_id: None,
        timed_charge: None, timed_discharge: None, strategy: Default::default(),
    }
}

fn base(coupling: Coupling) -> Project {
    let mut project = Project::new("strategies", "Strategies", 40.0, -3.0);
    let battery = BatterySpec::generic_lfp(10.0);
    let id = battery.id.clone();
    project.library.batteries.push(battery);
    let mut inverter = BatteryInverterSpec::generic(5.0);
    inverter.id = "ac".into();
    project.library.battery_inverters.push(inverter);
    project.storage = Some(storage(id, coupling));
    project
}

/// Clear-day PV bell (peak `kw` at noon, 06-18 h) and a morning/evening load, hour index = hour of year.
fn day_pv(kw: f64, hour: usize) -> f64 {
    let h = (hour % 24) as f64;
    if (6.0..18.0).contains(&h) { kw * 1000.0 * ((h - 6.0) / 12.0 * std::f64::consts::PI).sin() * (0.6 + 0.4 * ((hour / 24) as f64 * 0.37).sin().abs()) } else { 0.0 }
}
fn day_load(hour: usize) -> f64 { let h = hour % 24; if (6..9).contains(&h) || (17..23).contains(&h) { 1200.0 } else { 300.0 } }

fn run_year(project: &Project, coupling_hybrid: bool) -> EnergyResult {
    let mut spec = if coupling_hybrid { InverterSpec::generic_hybrid(5.0) } else { InverterSpec::generic(5.0) };
    spec.night_w = 2.0;
    let n = 8760;
    let dc: Vec<f64> = (0..n).map(|h| day_pv(5.5, h)).collect();
    let v: Vec<f64> = dc.iter().map(|&w| if w > 0.0 { 350.0 } else { 0.0 }).collect();
    let unit = UnitInput { id: "pv", spec: &spec, dc_w: dc, v_dc: v , ac_cap_w: vec![] };
    let load: Vec<f64> = (0..n).map(day_load).collect();
    let hours: Vec<u32> = (0..n as u32).collect();
    dispatch(project, &[unit], &load, &hours, 0.99).unwrap()
}

fn bits(b: &Balance) -> Vec<u64> {
    [b.pv_dc_kwh, b.pv_ac_kwh, b.pv_to_battery_dc_kwh, b.clipped_kwh, b.curtailed_kwh, b.inverter_loss_kwh, b.standby_kwh, b.load_served_kwh,
     b.pv_to_load_kwh, b.battery_to_load_kwh, b.grid_to_load_kwh, b.batt_charge_kwh, b.batt_charge_grid_kwh, b.batt_discharge_kwh, b.batt_to_grid_kwh,
     b.batt_conversion_loss_kwh, b.self_discharge_kwh, b.stored_delta_kwh, b.import_kwh, b.export_kwh, b.self_consumption_rate, b.autarky, b.battery_full_cycles]
        .iter().map(|v| v.to_bits()).collect()
}

fn default_projects() -> Vec<(Project, bool)> {
    let mut v = vec![];
    for (coupling, hybrid) in [(Coupling::Integrated, false), (Coupling::AcCoupled { battery_inverter_id: "ac".into() }, false), (Coupling::DcHybrid { unit_id: "pv".into() }, true)] {
        let mut p = base(coupling);
        if matches!(p.storage.as_ref().unwrap().coupling, Coupling::Integrated) {
            p.library.batteries[0].converter = Some(solarcraft_model::equipment::Converter { p_rated_w: 5000.0, p_charge_max_w: 3000.0, p_discharge_max_w: 5000.0,
                efficiency_curve: vec![[0.05, 0.9], [0.5, 0.96], [1.0, 0.95]], standby_w: 4.0 });
        }
        v.push((p.clone(), hybrid));
        p.grid.export_limit_kw = Some(3.0);
        p.storage.as_mut().unwrap().grid_service = GridService::PeakShaving { import_limit_kw: 1.0 };
        p.storage.as_mut().unwrap().timed_charge = Some(TimedBatteryOperation { target_soc_pct: 60.0, power_kw: 2.0, periods: vec![[3600, 3 * 3600]] });
        v.push((p, hybrid));
    }
    v
}

#[test]
fn default_dispatch_results_are_bit_identical_to_the_recorded_baseline() {
    let mut all = vec![];
    for (p, hybrid) in default_projects() {
        let r = run_year(&p, hybrid);
        assert!(r.balance.max_abs_residual_wh < 1e-6);
        all.extend(bits(&r.balance));
    }
    if std::env::var("PRINT_BASELINE").is_ok() { println!("BASELINE {all:?}"); }
    assert_eq!(all, BASELINE);
}

/// Recorded before the storage-strategy work: f64 bits of 23 balance values for 6 default fixtures.
const BASELINE: [u64; 138] = [
    4668391060598800865, 4668055780691223595, 0, 4630957356941428068, 0, 4646508775238594864, 4631463857665962130, 4662862237386408185, 4656879062097931358, 4657190078382460912, 4653011085521716753, 4657930259223561465, 0, 4657219536567324058, 0, 4644395857254828907, 4609483142614924746, 13833484891679608865, 4653080680315000412, 4665179268377556696, 4600533117463345219, 4605240121170086916, 4642626958027148648,
    4668391060598800865, 4668055780691223595, 0, 4630957356941428068, 4653933004795130850, 4646508775238594864, 4631463857665962130, 4662862237386408185, 4656880693895164664, 4658945157854878759, 4645839006335860947, 4659958926455028119, 4652256484133529014, 4658995432115857011, 0, 4646415951522204507, 4610015416815035078, 13833484891679608781, 4654070557905111998, 4663745804596423072, 4600373439988743508, 4606528596299550780, 4644414577911303087,
    4668391060598800865, 4668055780691223595, 0, 4630957356941428068, 0, 4646508775238594864, 4632696718063954972, 4662862237386408185, 4656878649379733545, 4657159310448533014, 4653073446825968196, 4657960167348732938, 0, 4657193491166459889, 0, 4644843479876404843, 4609484573627597514, 13833484892494017449, 4653155299516308654, 4665160314693006580, 4600558112405530699, 4605217251450128647, 4642583092088850702,
    4668391060598800865, 4668055780691223595, 0, 4630957356941428068, 4653963627605594692, 4646508775238594864, 4632696718063954972, 4662862237386408185, 4656880693895164664, 4658913557533781021, 4646091808904642977, 4660013334336037714, 4652280276026479218, 4658972164425833865, 0, 4647037372318738070, 4610011263192379051, 13833484892494017341, 4654163413577687342, 4663712893304575182, 4600406745491483261, 4606505418769742132, 4644394984067073320,
    4668391060598800865, 4666713930727303447, 4657813706817045995, 4630945731176396669, 0, 4646889463574047268, 4617804158521170299, 4662862237386408185, 4656882614357939840, 4657053815309212982, 4653276507148195698, 4657813706817045995, 0, 4657323737852671870, 0, 4642048386032427050, 4609490004477547950, 13833484894221904071, 4653300406132937184, 4665366547856664212, 4600380448899489621, 4605142783272149972, 4642802454928787571,
    4668391060598800865, 4666753808450340529, 4657649641543559359, 4630945731176396669, 4654048078975812837, 4647777168905752869, 4607479656375423864, 4662862237386408185, 4656884224298138789, 4658800062192886801, 4646971528408004087, 4659949740004102767, 4652315012367438812, 4659203437782439328, 0, 4644678488667340586, 4609996453546867856, 13833484894221904023, 4654385678739117766, 4663862182450273698, 4600275308751457924, 4606424764031498624, 4644589740577899548,
];

// ------------------------------------------------------------------ shared fixtures

fn coupled(coupling: Coupling) -> (Project, bool) {
    let hybrid = matches!(coupling, Coupling::DcHybrid { .. });
    let mut p = base(coupling);
    p.library.batteries[0].roundtrip_efficiency = 0.96;
    if matches!(p.storage.as_ref().unwrap().coupling, Coupling::Integrated) {
        p.library.batteries[0].converter = Some(solarcraft_model::equipment::Converter { p_rated_w: 5000.0, p_charge_max_w: 5000.0, p_discharge_max_w: 5000.0,
            efficiency_curve: vec![[0.05, 0.95], [1.0, 0.96]], standby_w: 0.0 });
    }
    let st = p.storage.as_mut().unwrap();
    st.backup_reserve_pct = 0.0;
    st.grid_services_pct = 0.0;
    (p, hybrid)
}

const COUPLINGS: fn() -> [Coupling; 3] = || [Coupling::Integrated, Coupling::AcCoupled { battery_inverter_id: "ac".into() }, Coupling::DcHybrid { unit_id: "pv".into() }];

fn inverter(hybrid: bool, kw: f64) -> InverterSpec {
    let mut spec = if hybrid { InverterSpec::generic_hybrid(kw) } else { InverterSpec::generic(kw) };
    spec.night_w = 0.0;
    spec
}

fn simulate_days(p: &Project, hybrid: bool, days: usize, pv_kw: f64, load: impl Fn(usize) -> f64, prices: Option<&DispatchPrices>) -> EnergyResult {
    let n = days * 24;
    let spec = inverter(hybrid, 5.0);
    let dc: Vec<f64> = (0..n).map(|h| day_pv(pv_kw, h)).collect();
    let v: Vec<f64> = dc.iter().map(|&w| if w > 0.0 { 350.0 } else { 0.0 }).collect();
    let unit = UnitInput { id: "pv", spec: &spec, dc_w: dc, v_dc: v , ac_cap_w: vec![] };
    let loads: Vec<f64> = (0..n).map(load).collect();
    let hours: Vec<u32> = (0..n as u32).collect();
    let units = std::slice::from_ref(&unit);
    match prices {
        Some(prices) => dispatch_priced(p, units, &loads, &hours, 1.0, prices).unwrap(),
        None => dispatch(p, units, &loads, &hours, 1.0).unwrap(),
    }
}

// ------------------------------------------------------------------ STO-006 delayed charging

#[test]
fn delayed_charging_cuts_curtailment_under_a_feed_in_limit() {
    for (limit_kw, pct) in [(3.6, 85.0), (4.2, 85.0)] {
        // 6 kWp of PV, limit = 60 % / 70 % of the array.
        let (mut p, _) = coupled(Coupling::AcCoupled { battery_inverter_id: "ac".into() });
        p.grid.export_limit_kw = Some(limit_kw);
        p.storage.as_mut().unwrap().initial_soc_pct = 5.0;
        let immediate = simulate_days(&p, false, 120, 6.0, |h| if (17..23).contains(&(h % 24)) { 1500.0 } else { 300.0 }, None);
        p.storage.as_mut().unwrap().strategy.delayed_charge = Some(DelayedCharge { threshold_kw: 0.0, threshold_pct_of_export_limit: Some(pct), fallback_hour: 12 });
        let delayed = simulate_days(&p, false, 120, 6.0, |h| if (17..23).contains(&(h % 24)) { 1500.0 } else { 300.0 }, None);
        let (a, b) = (&immediate.balance, &delayed.balance);
        println!("limit {limit_kw}: curtailed {:.1} -> {:.1} kWh, self-consumption {:.4} -> {:.4}", a.curtailed_kwh, b.curtailed_kwh, a.self_consumption_rate, b.self_consumption_rate);
        assert!(b.curtailed_kwh < 0.5 * a.curtailed_kwh, "delayed {} immediate {}", b.curtailed_kwh, a.curtailed_kwh);
        assert!(b.self_consumption_rate >= a.self_consumption_rate - 0.01, "self-consumption {} vs {}", b.self_consumption_rate, a.self_consumption_rate);
        assert!(b.max_abs_residual_wh < 1e-6 && a.max_abs_residual_wh < 1e-6);
    }
}

#[test]
fn delayed_charging_falls_back_to_normal_charging_after_the_clock_hour() {
    let (mut p, _) = coupled(Coupling::AcCoupled { battery_inverter_id: "ac".into() });
    p.storage.as_mut().unwrap().initial_soc_pct = 5.0;
    // A fixed 8 kW threshold is never exceeded by a 5 kW array: nothing charges before the fallback hour.
    p.storage.as_mut().unwrap().strategy.delayed_charge = Some(DelayedCharge { threshold_kw: 8.0, threshold_pct_of_export_limit: None, fallback_hour: 13 });
    let r = simulate_days(&p, false, 4, 5.0, |_| 300.0, None);
    for day in 0..4 {
        let before: f32 = r.flows.batt_charge[day * 24..day * 24 + 13].iter().sum();
        let after: f32 = r.flows.batt_charge[day * 24 + 13..day * 24 + 24].iter().sum();
        assert_eq!(before, 0.0, "day {day}");
        assert!(after > 1000.0, "day {day} charged {after} Wh after the fallback hour");
    }
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn delayed_charging_closes_the_ledger_for_every_coupling() {
    for coupling in COUPLINGS() {
        let (mut p, hybrid) = coupled(coupling);
        p.grid.export_limit_kw = Some(3.0);
        p.storage.as_mut().unwrap().strategy.delayed_charge = Some(DelayedCharge { threshold_kw: 0.0, threshold_pct_of_export_limit: Some(80.0), fallback_hour: 14 });
        let r = simulate_days(&p, hybrid, 30, 6.0, day_load, None);
        assert!(r.balance.max_abs_residual_wh < 1e-6, "{:?}", r.balance.max_abs_residual_wh);
        assert!(r.balance.batt_charge_kwh > 10.0);
    }
}

// ------------------------------------------------------------------ STO-006 peak shaving

#[test]
fn peak_shaving_holds_the_limit_and_flags_infeasible_hours() {
    let (mut p, _) = coupled(Coupling::AcCoupled { battery_inverter_id: "ac".into() });
    let st = p.storage.as_mut().unwrap();
    st.grid_services_pct = 40.0;
    st.initial_soc_pct = 100.0;
    st.grid_charge_backup = false;
    st.grid_service = GridService::PeakShaving { import_limit_kw: 4.0 };
    // 7 kW for six hours: the battery can cover only part of the 3 kW excess.
    let r = simulate_days(&p, false, 1, 0.0, |h| if (8..14).contains(&h) { 7000.0 } else { 500.0 }, None);
    let flagged: Vec<u32> = r.flows.peak_infeasible.iter().map(|f| f.hour).collect();
    assert_eq!(r.balance.peak_infeasible_hours as usize, flagged.len());
    assert!(!flagged.is_empty() && flagged.len() < 6, "{flagged:?}");
    for (h, &import) in r.flows.import.iter().enumerate() {
        if flagged.contains(&(h as u32)) { assert!(import > 4000.0); } else { assert!(import <= 4000.5, "hour {h}: {import}"); }
    }
    assert!(r.flows.peak_infeasible.iter().all(|f| f.reason == PeakReason::AllocationEmpty && f.excess_wh > 0.0));
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn peak_shaving_backup_recharge_never_pushes_import_over_the_limit() {
    let (mut p, _) = coupled(Coupling::AcCoupled { battery_inverter_id: "ac".into() });
    let st = p.storage.as_mut().unwrap();
    st.backup_reserve_pct = 30.0;
    st.grid_services_pct = 30.0;
    st.initial_soc_pct = 5.0; // backup reserve starts empty and is refilled from the grid
    st.grid_charge_backup = true;
    st.grid_service = GridService::PeakShaving { import_limit_kw: 3.0 };
    let r = simulate_days(&p, false, 2, 0.0, |_| 2500.0, None);
    assert!(r.balance.batt_charge_grid_kwh > 0.5);
    assert!(r.flows.import.iter().all(|&i| i <= 3000.5), "max import {}", r.flows.import.iter().fold(0.0f32, |a, &b| a.max(b)));
    assert_eq!(r.balance.peak_infeasible_hours, 0);
}

// ------------------------------------------------------------------ STO-004 maintenance charging

fn maintenance(kind: MaintenanceKind, allow_grid: bool, hold_hours: u32) -> MaintenanceCharge {
    MaintenanceCharge { kind, interval_days: 3, target_soc_pct: 90.0, power_kw: 2.0, allow_grid, start_hour: 0, hold_hours }
}

#[test]
fn maintenance_charge_fills_from_the_grid_every_n_days_and_is_reported_separately() {
    let (mut p, _) = coupled(Coupling::AcCoupled { battery_inverter_id: "ac".into() });
    p.storage.as_mut().unwrap().initial_soc_pct = 100.0;
    p.storage.as_mut().unwrap().strategy.maintenance = Some(maintenance(MaintenanceKind::Full, true, 0));
    let r = simulate_days(&p, false, 10, 0.0, |_| 600.0, None);
    let b = &r.balance;
    assert!(b.maintenance_cycles >= 2, "cycles {}", b.maintenance_cycles);
    assert!(b.maintenance_charge_grid_kwh > 5.0);
    assert!((b.maintenance_charge_kwh - b.batt_charge_kwh).abs() < 1e-9, "all charging in this fixture is maintenance");
    assert!((b.maintenance_charge_grid_kwh - b.batt_charge_grid_kwh).abs() < 1e-9);
    let flow: f64 = r.flows.maintenance_charge.iter().map(|&w| f64::from(w)).sum::<f64>() / 1000.0;
    assert!((flow - b.maintenance_charge_kwh).abs() < 1e-3);
    assert!(r.flows.maintenance_charge.iter().all(|&w| w <= 2000.5), "power limit");
    // The battery ends each cycle at the top of the window.
    assert!(r.flows.soc_pct.iter().any(|&s| s > 99.5));
    assert!(b.max_abs_residual_wh < 1e-6);
    // Without the strategy nothing is charged from the grid.
    p.storage.as_mut().unwrap().strategy = Default::default();
    let plain = simulate_days(&p, false, 10, 0.0, |_| 600.0, None);
    assert_eq!(plain.balance.batt_charge_grid_kwh, 0.0);
    assert_eq!(plain.balance.maintenance_cycles, 0);
}

#[test]
fn maintenance_without_grid_uses_pv_only_and_equalize_holds_without_discharge() {
    let (mut p, _) = coupled(Coupling::AcCoupled { battery_inverter_id: "ac".into() });
    p.storage.as_mut().unwrap().initial_soc_pct = 20.0;
    p.storage.as_mut().unwrap().strategy.maintenance = Some(MaintenanceCharge { interval_days: 1, ..maintenance(MaintenanceKind::Equalize, false, 3) });
    let r = simulate_days(&p, false, 6, 4.0, |_| 800.0, None);
    assert_eq!(r.balance.batt_charge_grid_kwh, 0.0);
    assert!(r.balance.maintenance_charge_kwh > 5.0);
    assert!(r.balance.maintenance_cycles >= 1);
    // After a full charge the next three hours hold the battery: no discharge.
    let full: Vec<usize> = (0..r.flows.soc_pct.len()).filter(|&h| r.flows.soc_pct[h] > 99.9).collect();
    let first = full[0];
    assert!(r.flows.batt_discharge[first + 1..first + 3].iter().all(|&d| d == 0.0), "{:?}", &r.flows.batt_discharge[first..first + 4]);
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn maintenance_charge_closes_the_ledger_for_every_coupling_and_kind() {
    for coupling in COUPLINGS() {
        for kind in [MaintenanceKind::Boost, MaintenanceKind::Full, MaintenanceKind::Equalize] {
            let (mut p, hybrid) = coupled(coupling.clone());
            p.storage.as_mut().unwrap().strategy.maintenance = Some(maintenance(kind, true, 2));
            let r = simulate_days(&p, hybrid, 12, 3.0, |_| 700.0, None);
            assert!(r.balance.max_abs_residual_wh < 1e-6, "{kind:?}: {}", r.balance.max_abs_residual_wh);
            assert!(r.balance.maintenance_cycles >= 1, "{kind:?} {coupling:?}");
        }
    }
}

// ------------------------------------------------------------------ STO-007 optimised dispatch

fn tou_prices(days: usize, import: impl Fn(usize) -> f64, export: impl Fn(usize) -> f64) -> DispatchPrices {
    DispatchPrices { import: (0..days * 24).map(|h| import(h % 24)).collect(), export: (0..days * 24).map(|h| export(h % 24)).collect() }
}

fn bill(r: &EnergyResult, prices: &DispatchPrices) -> f64 {
    (0..r.flows.import.len()).map(|k| (f64::from(r.flows.import[k]) * prices.import[k] - f64::from(r.flows.export[k]) * prices.export[k]) / 1000.0).sum()
}

fn compare_optimized(coupling: Coupling, pv_kw: f64, prices: &DispatchPrices, days: usize, load: impl Fn(usize) -> f64 + Copy) -> (f64, f64, EnergyResult) {
    let (mut p, hybrid) = coupled(coupling);
    p.storage.as_mut().unwrap().initial_soc_pct = 5.0;
    let rule = simulate_days(&p, hybrid, days, pv_kw, load, Some(prices));
    p.storage.as_mut().unwrap().strategy.optimized = Some(OptimizedDispatch::default());
    let opt = simulate_days(&p, hybrid, days, pv_kw, load, Some(prices));
    assert!(rule.balance.max_abs_residual_wh < 1e-6 && opt.balance.max_abs_residual_wh < 1e-6, "ledger {} {}", rule.balance.max_abs_residual_wh, opt.balance.max_abs_residual_wh);
    (bill(&rule, prices), bill(&opt, prices), opt)
}

#[test]
fn optimised_dispatch_beats_rule_based_on_a_time_of_use_tariff() {
    let days = 20;
    let prices = tou_prices(days, |h| match h { 0..=5 => 0.10, 17..=20 => 0.50, _ => 0.28 }, |_| 0.05);
    for coupling in COUPLINGS() {
        for pv in [0.0, 4.0] {
            let (rule, opt, r) = compare_optimized(coupling.clone(), pv, &prices, days, |h| if (7..9).contains(&(h % 24)) || (17..22).contains(&(h % 24)) { 1500.0 } else { 400.0 });
            println!("{coupling:?} pv {pv}: rule {rule:.2} optimised {opt:.2}");
            assert!(opt <= rule + 1e-9, "{coupling:?} pv {pv}: optimised {opt} vs rule {rule}");
            if pv == 0.0 { assert!(opt < rule - 1.0 && r.balance.batt_charge_grid_kwh > 20.0, "arbitrage expected: {rule} {opt}"); }
        }
    }
}

#[test]
fn optimised_dispatch_beats_rule_based_with_negative_prices() {
    let days = 20;
    // Midday: paid to consume and charged to export; evening: expensive.
    let prices = tou_prices(days, |h| match h { 11..=14 => -0.04, 17..=21 => 0.45, _ => 0.25 }, |h| if (10..=15).contains(&h) { -0.06 } else { 0.06 });
    for coupling in COUPLINGS() {
        let (rule, opt, r) = compare_optimized(coupling.clone(), 5.0, &prices, days, |h| if (17..22).contains(&(h % 24)) { 1800.0 } else { 350.0 });
        println!("{coupling:?}: rule {rule:.2} optimised {opt:.2}");
        assert!(opt <= rule + 1e-9, "{coupling:?}: optimised {opt} vs rule {rule}");
        assert!(opt < rule - 0.5 || r.balance.batt_charge_grid_kwh > 0.0, "{coupling:?}: expected a gain");
    }
}

#[test]
fn optimised_dispatch_respects_the_export_limit_and_soc_window() {
    let days = 10;
    let prices = tou_prices(days, |h| if (17..21).contains(&h) { 0.5 } else { 0.2 }, |_| 0.1);
    let (mut p, _) = coupled(Coupling::AcCoupled { battery_inverter_id: "ac".into() });
    p.grid.export_limit_kw = Some(1.5);
    p.storage.as_mut().unwrap().strategy.optimized = Some(OptimizedDispatch::default());
    let r = simulate_days(&p, false, days, 5.0, day_load, Some(&prices));
    assert!(r.flows.export.iter().all(|&e| e <= 1500.5));
    assert!(r.flows.soc_pct.iter().all(|&s| (4.999..=100.001).contains(&s)));
    assert!(r.balance.max_abs_residual_wh < 1e-6);
}

#[test]
fn optimised_dispatch_without_prices_is_an_error() {
    let (mut p, _) = coupled(Coupling::AcCoupled { battery_inverter_id: "ac".into() });
    p.storage.as_mut().unwrap().strategy.optimized = Some(OptimizedDispatch::default());
    let loads = vec![500.0; 24];
    let hours: Vec<u32> = (0..24).collect();
    assert!(dispatch(&p, &[], &loads, &hours, 1.0).is_err());
}

#[test]
fn strategy_fields_are_validated_and_round_trip_without_changing_old_files() {
    use solarcraft_model::validate::validate;
    let (mut p, _) = coupled(Coupling::AcCoupled { battery_inverter_id: "ac".into() });
    let plain = serde_json::to_string(&p.storage).unwrap();
    assert!(!plain.contains("strategy"));
    let st = p.storage.as_mut().unwrap();
    st.strategy.maintenance = Some(maintenance(MaintenanceKind::Boost, true, 0));
    st.strategy.optimized = Some(OptimizedDispatch::default());
    let back: Storage = serde_json::from_str(&serde_json::to_string(&p.storage).unwrap()).unwrap();
    assert_eq!(Some(back), p.storage);
    let codes = |p: &Project| validate(p).into_iter().filter(|i| i.severity == solarcraft_model::validate::Severity::Error).map(|i| i.code).collect::<Vec<_>>();
    assert!(!codes(&p).iter().any(|c| c.starts_with("STORAGE_M") || c.starts_with("STORAGE_O") || c.starts_with("STORAGE_STRATEGY")), "{:?}", codes(&p));
    let st = p.storage.as_mut().unwrap();
    st.strategy.maintenance.as_mut().unwrap().interval_days = 0;
    st.strategy.optimized.as_mut().unwrap().horizon_hours = 5;
    st.strategy.delayed_charge = Some(DelayedCharge { threshold_kw: 0.0, threshold_pct_of_export_limit: None, fallback_hour: 12 });
    let c = codes(&p);
    for code in ["STORAGE_MAINTENANCE", "STORAGE_OPTIMIZED", "STORAGE_STRATEGY_CONFLICT"] { assert!(c.contains(&code), "{code} in {c:?}"); }
}



// ------------------------------------------------------------------ full simulation path

#[test]
fn optimised_dispatch_runs_through_the_annual_simulation_with_the_project_tariff() {
    use solarcraft_model::plant::{LoadProfile, SyntheticProfile, TouPeriod};
    use solarcraft_pv::{irradiance as irr, spa};
    use solarcraft_weather::{Hour, Provenance, Weather};
    let (lat, lon) = (40.4, -3.7);
    let obs = spa::Observer::new(lat, lon, 0.0);
    let start = solarcraft_pv::days_from_civil(2025, 1, 1) * 86400;
    let hours = (0..8760).map(|h| {
        let t = start + h * 3600 + 1800;
        let sp = spa::solar_position(t as f64, &obs, 69.0);
        let ghi = irr::clearsky_haurwitz(sp.apparent_zenith) * if h % 6 == 0 { 0.3 } else { 1.0 };
        let (dni, dhi) = irr::erbs(ghi, sp.apparent_zenith, irr::dni_extra(solarcraft_pv::day_of_year_utc(t as f64) as f64, 1366.1));
        Hour { unix_mid: t, unix_start: None, ghi, dni, dhi, temp_air: 18.0, wind: 2.0, pressure: 101325.0 }
    }).collect();
    let weather = Weather { latitude: lat, longitude: lon, elevation: 0.0, horizon_applied: false,
        provenance: Provenance { provider: "synthetic".into(), dataset: "Haurwitz".into(), url: String::new(), retrieved_unix: 0, licence: "test".into(), notes: vec![] }, hours };
    let (mut p, _) = coupled(Coupling::AcCoupled { battery_inverter_id: "ac".into() });
    p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(4.0)).unwrap();
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
    p.loads.profile = LoadProfile::Synthetic { profile: SyntheticProfile::Residential };
    p.loads.annual_kwh = 4500.0;
    p.tariff.tou = vec![
        TouPeriod { name: "night".into(), price: 0.08, start_hour: 0, end_hour: 6, weekdays: true, weekends: true, months: vec![] },
        TouPeriod { name: "peak".into(), price: 0.55, start_hour: 17, end_hour: 22, weekdays: true, weekends: true, months: vec![] },
    ];
    let rule = solarcraft_engine::simulate(&p, &weather, "h", None, |_| true).unwrap();
    p.storage.as_mut().unwrap().strategy.optimized = Some(OptimizedDispatch::default());
    let opt = solarcraft_engine::simulate(&p, &weather, "h", None, |_| true).unwrap();
    assert!(opt.manifest.ledger_closure_error_kwh.abs() < 1e-6 && opt.balance.max_abs_residual_wh < 1e-3);
    let (a, b) = (rule.finance.as_ref().unwrap().bill_with.total, opt.finance.as_ref().unwrap().bill_with.total);
    println!("annual bill: rule-based {a:.2}, optimised {b:.2}; grid charging {:.0} kWh", opt.balance.batt_charge_grid_kwh);
    assert!(b <= a + 1e-9, "optimised {b} vs rule-based {a}");
    assert!(opt.balance.batt_charge_grid_kwh > 100.0);
    assert_ne!(rule.manifest.inputs_hash, opt.manifest.inputs_hash);
}
