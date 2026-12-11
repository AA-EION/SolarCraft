// SPDX-License-Identifier: GPL-3.0-or-later
//! Simulation-model selections (SIM-002/005/006): defaults are bit-identical to the
//! engine before the selectable models existed, and every selection acts.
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

fn project(lat: f64, lon: f64) -> Project {
    let mut p = Project::new("t", "t", lat, lon);
    p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(10.0)).unwrap();
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
    p
}

fn bits(p: &Project, w: &Weather) -> (u64, u64) {
    let r = simulate(p, w, "h", None, |_| true).unwrap();
    (r.annual.ac_kwh.to_bits(), r.annual.poa_kwh_m2.to_bits())
}

fn run(p: &Project, w: &Weather) -> solarcraft_engine::SimResult { simulate(p, w, "h", None, |_| true).unwrap() }
fn set(p: &mut Project, pointer: &str, value: serde_json::Value) { p.set_by_pointer(pointer, value).unwrap(); }

#[test]
fn defaults_are_bit_identical_and_serialise_unchanged() {
    // Golden annual AC and POA bit patterns recorded before the selectable models existed;
    // re-recorded when the CEC module fit adopted SAM's temperature-equation constant (annual AC −0.005 to −0.008 %).
    const GOLDEN: [(f64, f64, (u64, u64)); 2] = [
        (52.52, 13.405, (4670278310115353612, 4656649681442986907)),
        (-33.87, 151.2, (4670886070210455717, 4657302601393164091)),
    ];
    for (lat, lon, golden) in GOLDEN {
        let p = project(lat, lon);
        let json = serde_json::to_string(&p).unwrap();
        for key in ["diffuse_model", "\"iam\"", "cell_temperature", "thermal_time_constant"] { assert!(!json.contains(key), "{key}"); }
        assert_eq!(bits(&p, &synthetic(lat, lon)), golden, "{lat},{lon}");
        // Explicitly selecting today's behaviour changes nothing either.
        let mut q = p.clone();
        set(&mut q, "/simulation/iam", serde_json::json!({"type": "physical"}));
        set(&mut q, "/simulation/cell_temperature", serde_json::json!({"type": "faiman"}));
        set(&mut q, "/simulation/diffuse_model", serde_json::json!("weather"));
        assert_eq!(bits(&q, &synthetic(lat, lon)), golden);
    }
}

#[test]
fn diffuse_model_applies_to_ghi_derived_weather_only() {
    let (lat, lon) = (52.52, 13.405);
    let measured = synthetic(lat, lon);
    let mut derived = measured.clone();
    derived.provenance.notes.push("DNI and DHI derived from GHI with the Erbs model".into());
    let base = bits(&project(lat, lon), &measured);
    let mut p = project(lat, lon);
    set(&mut p, "/simulation/diffuse_model", serde_json::json!("erbs"));
    // The synthetic weather used a slightly different delta-T for its own Erbs split, hence a tolerance.
    let same = run(&p, &derived);
    assert!((same.annual.ac_kwh / f64::from_bits(base.0) - 1.0).abs() < 1e-6 && (same.annual.poa_kwh_m2 / f64::from_bits(base.1) - 1.0).abs() < 1e-6);
    let skipped = run(&p, &measured);
    assert_eq!((skipped.annual.ac_kwh.to_bits(), skipped.annual.poa_kwh_m2.to_bits()), base);
    assert!(skipped.warnings.iter().any(|n| n.code == "DIFFUSE_MODEL_SKIPPED"));
    let mut seen = vec![base.1];
    for model in ["orgill_hollands", "reindl", "reindl_full", "boland", "brl", "disc", "dirint", "louche", "erbs_driesse"] {
        set(&mut p, "/simulation/diffuse_model", serde_json::json!(model));
        let on_derived = bits(&p, &derived);
        assert!(!seen.contains(&on_derived.1), "{model} must change POA");
        seen.push(on_derived.1);
        assert_eq!(bits(&p, &measured).1, base.1, "{model} leaves measured components alone");
        set(&mut p, "/simulation/diffuse_model_all_sources", serde_json::json!(true));
        assert_eq!(bits(&p, &measured), on_derived, "{model} with all sources");
        set(&mut p, "/simulation/diffuse_model_all_sources", serde_json::json!(false));
    }
}

#[test]
fn iam_models_act_and_the_module_value_wins() {
    let (lat, lon) = (52.52, 13.405);
    let w = synthetic(lat, lon);
    let base = bits(&project(lat, lon), &w);
    let mut results = vec![];
    for iam in [serde_json::json!({"type": "ashrae"}), serde_json::json!({"type": "martin_ruiz"}),
        serde_json::json!({"type": "table", "angles": [0, 50, 70, 80], "values": [1.0, 0.98, 0.9, 0.6]})] {
        let mut p = project(lat, lon);
        set(&mut p, "/simulation/iam", iam);
        let r = bits(&p, &w);
        assert_ne!(r, base);
        assert_eq!(r.1, base.1, "IAM does not change the plane-of-array irradiation");
        results.push(r.0);
        // The module's own model wins over the project setting.
        let mut q = p.clone();
        q.library.modules.iter_mut().for_each(|m| m.iam = Some(solarcraft_model::IamModel::Physical));
        assert_eq!(bits(&q, &w), base);
    }
    results.sort_unstable();
    results.dedup();
    assert_eq!(results.len(), 3);
    let mut bad = project(lat, lon);
    set(&mut bad, "/simulation/iam", serde_json::json!({"type": "table", "angles": [0, 50], "values": [0.9, 0.95]}));
    assert!(solarcraft_model::validate::validate(&bad).iter().any(|i| i.code == "IAM_MODEL_INVALID"));
}

#[test]
fn cell_temperature_models_and_thermal_lag() {
    let (lat, lon) = (52.52, 13.405);
    let w = synthetic(lat, lon);
    let steady = run(&project(lat, lon), &w);
    let peak = |r: &solarcraft_engine::SimResult| r.hourly.t_cell_c.iter().cloned().fold(f32::MIN, f32::max);
    let mut seen = vec![steady.annual.ac_kwh.to_bits()];
    for model in [serde_json::json!({"type": "noct"}), serde_json::json!({"type": "noct", "wind_correction": true}),
        serde_json::json!({"type": "pvsyst"}), serde_json::json!({"type": "sandia"})] {
        let mut p = project(lat, lon);
        set(&mut p, "/simulation/cell_temperature", model.clone());
        let r = run(&p, &w);
        assert_eq!(r.annual.poa_kwh_m2.to_bits(), steady.annual.poa_kwh_m2.to_bits());
        assert!(!seen.contains(&r.annual.ac_kwh.to_bits()), "{model}");
        seen.push(r.annual.ac_kwh.to_bits());
    }
    let mut p = project(lat, lon);
    set(&mut p, "/simulation/thermal_time_constant_min", serde_json::json!(240.0));
    let lagged = run(&p, &w);
    assert!(peak(&lagged) < peak(&steady) - 1.0, "a thermal mass lowers the hourly peak");
    set(&mut p, "/simulation/thermal_time_constant_min", serde_json::json!(0.01));
    let tiny = run(&p, &w);
    assert!(tiny.hourly.t_cell_c.iter().zip(&steady.hourly.t_cell_c).all(|(a, b)| (a - b).abs() < 1e-3));
    set(&mut p, "/simulation/thermal_time_constant_min", serde_json::json!(-5.0));
    assert!(solarcraft_model::validate::validate(&p).iter().any(|i| i.code == "THERMAL_TIME_CONSTANT"));
}
