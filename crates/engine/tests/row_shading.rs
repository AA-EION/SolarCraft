// SPDX-License-Identifier: GPL-3.0-or-later
//! Row-to-row shading of fixed racks: off by default, bookable in the irradiance ledger.
use solarcraft_engine::{simulate, SimResult};
use solarcraft_model::Project;
use solarcraft_pv::{irradiance as irr, spa};
use solarcraft_weather::{Hour, Provenance, Weather};

fn synthetic(lat: f64, lon: f64) -> Weather {
    let obs = spa::Observer::new(lat, lon, 0.0);
    let start = solarcraft_pv::days_from_civil(2025, 1, 1) * 86400;
    let hours = (0..8760).map(|h| {
        let t = start + h * 3600 + 1800;
        let sp = spa::solar_position(t as f64, &obs, 69.0);
        let ghi = irr::clearsky_haurwitz(sp.apparent_zenith);
        let (dni, dhi) = irr::erbs(ghi, sp.apparent_zenith, irr::dni_extra(solarcraft_pv::day_of_year_utc(t as f64) as f64, 1366.1));
        Hour { unix_mid: t, unix_start: None, ghi, dni, dhi, temp_air: 8.0, wind: 2.0, pressure: 101325.0 }
    }).collect();
    Weather { latitude: lat, longitude: lon, elevation: 0.0, horizon_applied: false, provenance: Provenance { provider: "synthetic".into(), dataset: "Haurwitz".into(), url: String::new(), retrieved_unix: 0, licence: "test".into(), notes: vec![] }, hours }
}

fn project(rows: Option<serde_json::Value>) -> Project {
    let mut p = Project::new("t", "t", 47.0, 8.0);
    p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(8.0)).unwrap();
    p.set_by_pointer("/arrays/0/tilt", serde_json::json!(35.0)).unwrap();
    p.weather = Some(solarcraft_model::WeatherRef { hash: "h".into(), provider: "synthetic".into(), summary: String::new() });
    if let Some(rows) = rows { p.set_by_pointer("/arrays/0/row_shading", rows).unwrap(); }
    p
}

fn run(p: &Project) -> SimResult { simulate(p, &synthetic(47.0, 8.0), "h", None, |_| true).unwrap() }
fn december(r: &SimResult) -> f64 { r.monthly[11].ac_kwh }
fn delta(r: &SimResult, key: &str) -> f64 { r.irradiance_ledger.iter().find(|s| s.key == key).unwrap().delta }

#[test]
fn absent_row_shading_changes_nothing() {
    let base = run(&project(None));
    let cleared = run(&project(Some(serde_json::Value::Null)));
    assert_eq!(serde_json::to_string(&base.annual).unwrap(), serde_json::to_string(&cleared.annual).unwrap());
    assert!(base.warnings.iter().all(|n| n.code != "ROW_SHADING"));
    assert_eq!(delta(&base, "shading"), 0.0);
}

#[test]
fn tight_rows_lose_winter_energy_and_book_it_as_shading() {
    let base = run(&project(None));
    let tight = run(&project(Some(serde_json::json!({"slant_width_m": 2.0, "row_pitch_m": 3.0}))));
    assert!(december(&tight) < 0.9 * december(&base), "{} vs {}", december(&tight), december(&base));
    assert!(tight.annual.ac_kwh < base.annual.ac_kwh);
    assert!(delta(&tight, "shading") < 0.0);
    assert!(delta(&tight, "bypass").abs() < 1e-9, "linear rule has no bypass step");
    assert!(tight.warnings.iter().any(|n| n.code == "ROW_SHADING" && n.value == 1.0));
    // Spacious rows cost almost nothing.
    let wide = run(&project(Some(serde_json::json!({"slant_width_m": 2.0, "row_pitch_m": 60.0}))));
    assert!(wide.annual.ac_kwh > 0.995 * base.annual.ac_kwh);
}

#[test]
fn substring_rule_never_beats_linear_and_books_bypass() {
    let linear = run(&project(Some(serde_json::json!({"slant_width_m": 2.0, "row_pitch_m": 4.0}))));
    let steps = run(&project(Some(serde_json::json!({"slant_width_m": 2.0, "row_pitch_m": 4.0,
        "electrical": {"substrings": {"rows_per_module": 3}}}))));
    assert!(steps.annual.ac_kwh < linear.annual.ac_kwh);
    assert!(delta(&steps, "bypass") < 0.0);
    assert!((delta(&steps, "shading") - delta(&linear, "shading")).abs() < 1e-9);
}

#[test]
fn row_shading_is_ignored_for_trackers() {
    let mut p = project(None);
    p.set_by_pointer("/arrays/0/tracking", serde_json::json!({
        "kind": "single_axis", "axis_azimuth_deg": 180.0, "axis_tilt_deg": 0.0, "max_rotation_deg": 55.0, "backtracking_gcr": null })).unwrap();
    p.set_by_pointer("/arrays/0/row_shading", serde_json::json!({"slant_width_m": 2.0, "row_pitch_m": 3.0})).unwrap();
    let r = run(&p);
    assert!(r.warnings.iter().any(|n| n.code == "ROW_SHADING" && n.value == 0.0));
}

#[test]
fn invalid_geometry_is_rejected() {
    let mut p = project(None);
    assert!(p.set_by_pointer("/arrays/0/row_shading", serde_json::json!({"slant_width_m": 5.0, "row_pitch_m": 1.0})).is_err());
    assert!(p.set_by_pointer("/arrays/0/row_shading", serde_json::json!({"slant_width_m": 2.0, "row_pitch_m": 4.0,
        "electrical": {"substrings": {"rows_per_module": 0}}})).is_err());
    assert!(p.arrays[0].row_shading.is_none());
}
