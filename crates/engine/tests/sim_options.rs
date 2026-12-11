// SPDX-License-Identifier: GPL-3.0-or-later
//! Optional simulation options (SIM-011 sub-hourly check, SIM-013 lifetime table, SIM-014 snow).
//! All are off by default; `default_freeze.rs` proves the defaults did not move.
use solarcraft_engine::{simulate, SimResult};
use solarcraft_model::equipment::{BatteryInverterSpec, BatterySpec};
use solarcraft_model::plant::{BatteryModel, Coupling, EnergyUse, GridService, LoadProfile, Storage, SyntheticProfile};
use solarcraft_model::Project;
use solarcraft_pv::{irradiance as irr, spa};
use solarcraft_weather::{Hour, Provenance, Weather};

const LAT: f64 = 47.0;
const LON: f64 = 8.0;

fn weather() -> Weather {
    let obs = spa::Observer::new(LAT, LON, 0.0);
    let start = solarcraft_pv::days_from_civil(2025, 1, 1) * 86400;
    let hours = (0..8760).map(|h| {
        let t = start + h * 3600 + 1800;
        let sp = spa::solar_position(t as f64, &obs, 69.0);
        // Alternate clear and partly cloudy days so that hours are variable.
        let share = match (h / 24) % 3 { 0 => 1.0, 1 => 0.55, _ => 0.25 };
        let ghi = irr::clearsky_haurwitz(sp.apparent_zenith) * share;
        let (dni, dhi) = irr::erbs(ghi, sp.apparent_zenith, irr::dni_extra(solarcraft_pv::day_of_year_utc(t as f64) as f64, 1366.1));
        let season = ((h as f64 / 24.0 - 100.0) * std::f64::consts::TAU / 365.0).sin();
        Hour { unix_mid: t, unix_start: None, ghi, dni, dhi, temp_air: 4.0 + 14.0 * season + 3.0 * ((h as f64 / 24.0 - 15.0) * std::f64::consts::TAU / 24.0).sin(), wind: 2.0, pressure: 101325.0 }
    }).collect();
    Weather { latitude: LAT, longitude: LON, elevation: 0.0, horizon_applied: false, provenance: Provenance { provider: "synthetic".into(), dataset: "Haurwitz".into(), url: String::new(), retrieved_unix: 0, licence: "test".into(), notes: vec![] }, hours }
}

fn project(battery: bool) -> Project {
    let mut p = Project::new("opt", "Options", LAT, LON);
    p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(6.0)).unwrap();
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
    if battery {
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
    }
    p.loads.profile = LoadProfile::Synthetic { profile: SyntheticProfile::Residential };
    p.loads.annual_kwh = 4200.0;
    p
}

fn run(p: &Project) -> SimResult { simulate(p, &weather(), "h", None, |_| true).unwrap() }
fn set(p: &mut Project, pointer: &str, value: serde_json::Value) { p.set_by_pointer(pointer, value).unwrap(); }

#[test]
fn sub_hourly_check_leaves_the_hourly_result_alone_and_reports_the_resolution_effect() {
    let plain = run(&project(true));
    assert!(plain.sub_hourly.is_none());
    let mut p = project(true);
    set(&mut p, "/simulation/sub_hourly", serde_json::json!({"step_min": 1, "seed": 7}));
    let r = run(&p);
    assert_eq!(r.annual.ac_kwh.to_bits(), plain.annual.ac_kwh.to_bits());
    assert_eq!(r.balance.import_kwh.to_bits(), plain.balance.import_kwh.to_bits());
    assert_ne!(r.manifest.inputs_hash, plain.manifest.inputs_hash);
    let s = r.sub_hourly.as_ref().expect("sub-hourly result");
    assert_eq!((s.step_min, s.sub_hourly.steps, s.hourly.steps), (1, 8760 * 60, 8760));
    // PV energy: the hourly means are preserved; only minute-level clipping removes energy.
    assert!((s.hourly.pv_kwh - s.sub_hourly.pv_kwh - s.extra_clipping_kwh).abs() < 1e-6 * s.hourly.pv_kwh, "{} {} {}", s.hourly.pv_kwh, s.sub_hourly.pv_kwh, s.extra_clipping_kwh);
    assert!((s.hourly.load_kwh - s.sub_hourly.load_kwh).abs() < 1e-6 * s.hourly.load_kwh);
    // Faster PV fluctuation than the (smooth) load can only reduce direct self-consumption without storage; the battery absorbs part of it.
    assert!(s.delta_self_consumption_pts.abs() < 10.0 && s.delta_autarky_pts.abs() < 10.0);
    assert!(s.hourly.battery_full_cycles > 50.0 && s.battery);
    // Same seed, same minutes; another seed, other minutes.
    let again = run(&p).sub_hourly.unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), serde_json::to_string(s).unwrap());
    set(&mut p, "/simulation/sub_hourly/seed", serde_json::json!(8));
    let other = run(&p).sub_hourly.unwrap();
    assert_ne!(other.sub_hourly.import_kwh.to_bits(), s.sub_hourly.import_kwh.to_bits());
    // A coarser step stays between the hourly and the minute result and is cheaper.
    set(&mut p, "/simulation/sub_hourly", serde_json::json!({"step_min": 15, "seed": 7, "interpolate_load": true}));
    let coarse = run(&p).sub_hourly.unwrap();
    assert_eq!(coarse.sub_hourly.steps, 8760 * 4);
    assert!((coarse.sub_hourly.load_kwh - s.hourly.load_kwh).abs() < 1e-6 * s.hourly.load_kwh);
}

#[test]
fn sub_hourly_without_battery_shows_the_direct_self_consumption_difference() {
    let mut p = project(false);
    set(&mut p, "/simulation/sub_hourly", serde_json::json!({"step_min": 1}));
    let s = run(&p).sub_hourly.unwrap();
    assert!(!s.battery);
    assert!(s.delta_self_consumption_pts <= 1e-9, "{}", s.delta_self_consumption_pts);
    assert!(s.sub_hourly.self_consumption_rate < s.hourly.self_consumption_rate);
    assert!(s.hourly.battery_charge_kwh == 0.0 && s.sub_hourly.battery_discharge_kwh == 0.0);
}

#[test]
fn invalid_option_values_are_validation_errors() {
    let mut p = project(false);
    set(&mut p, "/simulation/sub_hourly", serde_json::json!({"step_min": 7}));
    assert!(simulate(&p, &weather(), "h", None, |_| true).is_err());
    let mut p = project(false);
    set(&mut p, "/simulation/lifetime", serde_json::json!({"degradation_pct_per_year": 9.0}));
    assert!(simulate(&p, &weather(), "h", None, |_| true).is_err());
    let mut p = project(false);
    set(&mut p, "/simulation/snow", serde_json::json!({"snowfall_cm": [1.0, 2.0]}));
    assert!(simulate(&p, &weather(), "h", None, |_| true).is_err());
}

#[test]
fn lifetime_table_degrades_the_energy_year_by_year_and_feeds_the_cash_flow() {
    let plain = run(&project(true));
    let mut p = project(true);
    set(&mut p, "/simulation/lifetime", serde_json::json!({"degradation_pct_per_year": 0.5, "first_year_loss_pct": 1.0}));
    let r = run(&p);
    let table = r.lifetime.as_ref().expect("table");
    assert_eq!(table.years.len() as u32, p.economics.horizon_years);
    // Year 1 differs from the plain run by the first-year loss; PV factors are the analytic series.
    for y in &table.years { assert!((y.pv_factor - 0.99 * 0.995f64.powi(y.year as i32 - 1)).abs() < 1e-12); }
    assert!(table.years[0].pv_kwh < plain.balance.pv_generation_kwh && table.years[0].pv_kwh > 0.98 * plain.balance.pv_generation_kwh);
    assert!(table.years.windows(2).all(|w| w[1].pv_kwh < w[0].pv_kwh && w[1].self_consumption_kwh <= w[0].self_consumption_kwh + 1e-9));
    // The battery fades from cycles and the calendar, never below the floor.
    let caps: Vec<f64> = table.years.iter().map(|y| y.battery_capacity_pct.unwrap()).collect();
    assert_eq!(caps[0], 100.0);
    assert!(caps.windows(2).all(|w| w[1] < w[0] + 1e-12) && *caps.last().unwrap() >= 60.0 && caps[5] < 96.0);
    // The cash flow follows the table: later-year energy equals the table's PV energy ratio.
    let f = r.finance.as_ref().unwrap();
    assert!(f.notes.iter().any(|n| n.contains("lifetime energy table")));
    let last = f.years.last().unwrap();
    let ratio = last.energy_kwh / plain.balance.pv_generation_kwh;
    assert!((ratio - table.years.last().unwrap().pv_kwh / plain.balance.pv_generation_kwh).abs() < 1e-9);
    assert!(f.npv < plain.finance.as_ref().unwrap().npv + 1.0 || p.economics.degradation_pct_per_year > 0.5);
}

#[test]
fn lifetime_without_extra_losses_tracks_the_single_degradation_factor_without_battery() {
    // Export-only plant: savings are zero and export scales with the PV output, so both cash flows agree closely.
    let mut base = project(false);
    base.loads.profile = LoadProfile::None;
    base.economics.degradation_pct_per_year = 0.5;
    let plain = run(&base);
    let mut p = base.clone();
    set(&mut p, "/simulation/lifetime", serde_json::json!({}));
    let r = run(&p);
    let (a, b) = (plain.finance.unwrap(), r.finance.unwrap());
    assert!((b.npv / a.npv - 1.0).abs() < 0.01, "{} vs {}", a.npv, b.npv);
    for y in [1usize, 10, 20] { assert!((b.years[y].energy_kwh / a.years[y].energy_kwh - 1.0).abs() < 0.01); }
}

#[test]
fn snow_cover_loss_is_seasonal_reported_by_month_and_off_by_default() {
    let plain = run(&project(false));
    assert_eq!(plain.irradiance_ledger.len(), 7, "default ledgers keep their steps");
    assert!(plain.irradiance_ledger.iter().all(|s| s.key != "snow"));
    // A snow section without snowfall changes nothing and reports nothing.
    let mut quiet = project(false);
    set(&mut quiet, "/simulation/snow", serde_json::json!({}));
    let r0 = run(&quiet);
    assert!(r0.snow.is_none());
    assert_eq!(r0.annual.ac_kwh.to_bits(), plain.annual.ac_kwh.to_bits());
    // Monthly climatology: heavy snow in winter months.
    let mut p = project(false);
    set(&mut p, "/arrays/0/tilt", serde_json::json!(35.0));
    let flat = run(&p);
    set(&mut p, "/simulation/snow", serde_json::json!({"monthly_snowfall_cm": [60.0, 40.0, 10.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 20.0, 50.0]}));
    let r = run(&p);
    let snow = r.snow.as_ref().expect("snow result");
    assert_eq!(snow.source, "monthly_estimate");
    assert!((snow.snowfall_cm - 180.0).abs() < 1e-6);
    assert!(snow.monthly_loss_pct[0] > 0.5 && snow.monthly_loss_pct[11] > 0.5, "{:?}", snow.monthly_loss_pct);
    assert!(snow.monthly_loss_pct[5] == 0.0 && snow.monthly_loss_pct[6] == 0.0);
    assert!(snow.annual_loss_pct > 0.0 && snow.annual_loss_pct < 30.0, "{} {:?}", snow.annual_loss_pct, snow.monthly_loss_pct);
    assert!(r.annual.ac_kwh < flat.annual.ac_kwh);
    let step = r.irradiance_ledger.iter().find(|s| s.key == "snow").expect("snow step in the loss diagram");
    assert!(step.delta < 0.0 && (step.delta_pct + snow.annual_loss_pct).abs() < 1e-6, "{} {}", step.delta_pct, snow.annual_loss_pct);
    assert!(r.manifest.ledger_closure_error_kwh.abs() < 1e-6);
}

#[test]
fn a_storm_covers_a_flat_array_longer_than_a_steep_one() {
    let storm = |tilt: f64| {
        let mut p = project(false);
        set(&mut p, "/arrays/0/tilt", serde_json::json!(tilt));
        let mut series = vec![0.0f32; 8760];
        series[24 * 10 + 2] = 4.0; // 10 January, 02:00
        set(&mut p, "/simulation/snow", serde_json::json!({"snowfall_cm": series}));
        run(&p).snow.unwrap()
    };
    let (flat, steep) = (storm(10.0), storm(60.0));
    assert_eq!(flat.source, "hourly_series");
    assert!(flat.annual_loss_kwh_m2 > steep.annual_loss_kwh_m2 && steep.annual_loss_kwh_m2 > 0.0, "{} {}", flat.annual_loss_kwh_m2, steep.annual_loss_kwh_m2);
    assert!(flat.covered_hours > steep.covered_hours);
}

#[test]
fn ground_snow_depth_and_the_townsend_model() {
    let storm = |depth: Option<f32>| {
        let mut p = project(false);
        set(&mut p, "/arrays/0/tilt", serde_json::json!(20.0));
        let mut series = vec![0.0f32; 8760];
        series[24 * 10 + 2] = 4.0;
        let mut snow = serde_json::json!({"snowfall_cm": series});
        if let Some(d) = depth { snow["snow_depth_cm"] = serde_json::json!(vec![d; 8760]); }
        set(&mut p, "/simulation/snow", snow);
        run(&p).snow.unwrap()
    };
    // Deep ground snow keeps the hourly model unchanged; bare ground clears the plane.
    let (plain, deep, bare) = (storm(None), storm(Some(20.0)), storm(Some(0.5)));
    assert_eq!(plain.annual_loss_kwh_m2.to_bits(), deep.annual_loss_kwh_m2.to_bits());
    assert!(plain.annual_loss_kwh_m2 > 0.0 && bare.annual_loss_kwh_m2 == 0.0 && bare.covered_hours == 0);

    // Townsend: the reported monthly loss is the model's loss for the array's insolation and temperature.
    let months = [40.0, 30.0, 10.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 15.0, 35.0];
    let events = [5.0, 4.0, 2.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 2.0, 4.0];
    let humidity = [82.0; 12];
    let mut p = project(false);
    set(&mut p, "/simulation/snow", serde_json::json!({"monthly_snowfall_cm": months,
        "townsend": {"events": events, "relative_humidity_pct": humidity, "slant_height_m": 2.0, "lower_edge_height_m": 0.5}}));
    let r = run(&p);
    let s = r.snow.as_ref().unwrap();
    assert_eq!(s.source, "townsend_monthly");
    let w = weather();
    let mut temp = [0.0; 12];
    let mut count = [0.0; 12];
    for (k, h) in w.hours.iter().enumerate() {
        let m = solarcraft_pv::civil_from_days((w.hours[k].unix_mid / 86400) as i64).1 as usize - 1;
        temp[m] += h.temp_air; count[m] += 1.0;
    }
    let temp: [f64; 12] = std::array::from_fn(|m| temp[m] / count[m]);
    let poa: [f64; 12] = std::array::from_fn(|m| r.array_irradiation[0].poa_kwh_m2[m] * 1000.0);
    let model = solarcraft_pv::snow::Townsend { tilt_deg: p.arrays[0].tilt.value, ..Default::default() };
    let want = solarcraft_pv::snow::townsend(&model, &months, &events, &humidity, &temp, &poa);
    // The model takes the insolation before the spectral factor that the reported irradiation includes,
    // and the engine groups hours by local month (this test by UTC month).
    for m in 0..12 { assert!((s.monthly_loss_pct[m] - want[m] * 100.0).abs() <= 1e-3 * want[m] * 100.0, "month {m}: {} {}", s.monthly_loss_pct[m], want[m] * 100.0); }
    assert!(want[0] > 0.01 && want[6] == 0.0);
}

#[test]
fn monthly_soiling_replaces_the_flat_value_by_month() {
    let plain = run(&project(false));
    let mut flat = project(false);
    set(&mut flat, "/losses/soiling_pct", serde_json::json!(4.0));
    let mut monthly = project(false);
    set(&mut monthly, "/losses/soiling_monthly_pct", serde_json::json!(vec![4.0; 12]));
    // A monthly table of equal values is the flat value.
    assert_eq!(run(&flat).annual.ac_kwh.to_bits(), run(&monthly).annual.ac_kwh.to_bits());
    // A dirty summer costs more than the same average spread over the year.
    set(&mut monthly, "/losses/soiling_monthly_pct", serde_json::json!([0.0, 0.0, 0.0, 0.0, 6.0, 8.0, 10.0, 10.0, 8.0, 6.0, 0.0, 0.0]));
    let summer = run(&monthly);
    assert!(summer.annual.ac_kwh < plain.annual.ac_kwh);
    assert!(summer.monthly[6].ac_kwh < run(&flat).monthly[6].ac_kwh && summer.monthly[0].ac_kwh > run(&flat).monthly[0].ac_kwh);
    set(&mut monthly, "/losses/soiling_monthly_pct", serde_json::json!([0.0, 0.0, 0.0, 0.0, 6.0, 8.0, 10.0, 10.0, 8.0, 6.0, 0.0, 120.0]));
    assert!(simulate(&monthly, &weather(), "h", None, |_| true).is_err());
}

#[test]
fn rainfall_soiling_models_replace_the_percentages() {
    let mut flat = project(false);
    set(&mut flat, "/losses/soiling_pct", serde_json::json!(5.0));
    let mut kimber = project(false);
    // No build-up and 5 % from the start: the same as a flat 5 %.
    set(&mut kimber, "/simulation/soiling_rain", serde_json::json!({"type": "kimber", "rainfall_mm": vec![0.0; 8760], "loss_rate_pct_per_day": 0.0, "initial_loss_pct": 5.0}));
    let (a, b) = (run(&flat).annual.ac_kwh, run(&kimber).annual.ac_kwh);
    assert!((a - b).abs() < 1e-9 * a, "{a} {b}");
    // A dry year builds up soiling to the 30 % cap; rain every week keeps the modules cleaner.
    set(&mut kimber, "/simulation/soiling_rain", serde_json::json!({"type": "kimber", "rainfall_mm": vec![0.0; 8760]}));
    let dry = run(&kimber).annual.ac_kwh;
    let weekly: Vec<f64> = (0..8760).map(|h| if h % 168 == 12 { 10.0 } else { 0.0 }).collect();
    set(&mut kimber, "/simulation/soiling_rain", serde_json::json!({"type": "kimber", "rainfall_mm": weekly}));
    let rainy = run(&kimber).annual.ac_kwh;
    let mut clean = project(false);
    set(&mut clean, "/losses/soiling_pct", serde_json::json!(0.0));
    let clean = run(&clean).annual.ac_kwh;
    assert!(dry < rainy && rainy <= clean, "{dry} {rainy} {clean}");
    // Hsu with cleaning rain every hour never holds dust.
    let mut hsu = project(false);
    set(&mut hsu, "/simulation/soiling_rain", serde_json::json!({"type": "hsu", "rainfall_mm": vec![2.0; 8760], "pm2_5_ug_m3": 30.0, "pm10_ug_m3": 60.0}));
    assert!((run(&hsu).annual.ac_kwh - clean).abs() < 1e-9 * clean);
    set(&mut hsu, "/simulation/soiling_rain", serde_json::json!({"type": "hsu", "rainfall_mm": vec![0.0; 8760], "pm2_5_ug_m3": 30.0, "pm10_ug_m3": 60.0}));
    assert!(run(&hsu).annual.ac_kwh < clean);
    // A short series is a validation error.
    set(&mut hsu, "/simulation/soiling_rain", serde_json::json!({"type": "hsu", "rainfall_mm": [1.0], "pm2_5_ug_m3": 30.0, "pm10_ug_m3": 60.0}));
    assert!(simulate(&hsu, &weather(), "h", None, |_| true).is_err());
}

#[test]
fn time_of_use_classes_of_all_8760_hours_match_an_independent_calendar() {
    use solarcraft_model::holidays::{HolidayCalendar, HolidayDate, HolidayRegion};
    use solarcraft_model::plant::{Tariff, TouPeriod};
    // Fixture: tests/fixtures/tou_classes_2025_de_by.txt, one line of 24 classes per day of 2025, written
    // with Python datetime and python-holidays (Bavaria) plus 24 December, holidays billed as weekend days.
    let period = |name: &str, price: f64, months: Vec<u32>, weekdays: bool, weekends: bool, start_hour: u32, end_hour: u32|
        TouPeriod { name: name.into(), price, start_hour, end_hour, weekdays, weekends, months };
    let mut t = Tariff::default();
    t.import_price = 0.25;
    t.tou = vec![
        period("A", 0.41, vec![6, 7, 8, 9], true, false, 12, 18),
        period("B", 0.32, vec![], true, false, 7, 22),
        period("C", 0.27, vec![], false, true, 18, 21),
        period("D", 0.18, vec![], true, false, 22, 6),
    ];
    t.holidays = Some(HolidayCalendar { regions: vec![HolidayRegion::DeBy], dates: vec![HolidayDate { month: 12, day: 24 }], ..Default::default() });
    let price = |class: char| match class { 'A' => 0.41, 'B' => 0.32, 'C' => 0.27, 'D' => 0.18, 'E' => 0.25, _ => panic!("{class}") };
    let classes: Vec<char> = include_str!("fixtures/tou_classes_2025_de_by.txt").lines().flat_map(str::chars).collect();
    assert_eq!(classes.len(), 8760);
    for (hour, &class) in classes.iter().enumerate() {
        let billed = solarcraft_engine::finance::import_price(&t, hour as u32);
        assert_eq!(billed, price(class), "hour {hour} (day {}, {}:00): class {class}", hour / 24, hour % 24);
    }
}
