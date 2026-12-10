// SPDX-License-Identifier: GPL-3.0-or-later
//! Premium parity gaps closed through the shared JSON API: interactive chart data (RPT-007), weather corrections and
//! the provider mismatch table (SITE-008), leap-year load import (SITE-013), sensitivity by re-simulation (ECO-013).
use serde_json::{json, Value};
use solarcraft_app::api::invoke_json;
use std::path::PathBuf;

fn call(m: &str, p: Value) -> Value { serde_json::from_str(&invoke_json(&json!({"method": m, "params": p}).to_string(), &mut |_| true)).unwrap() }
fn ok(m: &str, p: Value) -> Value {
    let r = call(m, p);
    assert_eq!(r["ok"], json!(true), "{m}: {r}");
    r["result"].clone()
}

struct Fixture { dir: PathBuf, file: String }
impl Drop for Fixture { fn drop(&mut self) { std::fs::remove_dir_all(&self.dir).ok(); } }

fn fixture(name: &str) -> Fixture {
    let dir = std::env::temp_dir().join(format!("sc-gaps-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("p.solarcraft").to_str().unwrap().to_string();
    ok("create_project", json!({"file": file, "name": "Gaps", "latitude": 47.0, "longitude": 8.0, "target_kwp": 5}));
    ok("use_demo_weather", json!({"file": file}));
    ok("set_section", json!({"file": file, "section": "loads", "value": {"profile": {"kind": "synthetic", "profile": "residential"}, "annual_kwh": 4200, "critical_fraction": 0.3}}));
    Fixture { dir, file }
}

fn inputs_hash(f: &str) -> String { ok("simulate", json!({"file": f}))["manifest"]["inputs_hash"].as_str().unwrap().to_string() }

#[test]
fn chart_data_equals_the_stored_results_and_supports_zoom_and_series_toggles() {
    let fx = fixture("chart");
    let f = &fx.file;
    ok("simulate", json!({"file": f}));
    let spec = json!({"id": "c", "channels": ["pv_ac", "inverter_ac_net"], "aggregation": "monthly", "type": "bar"});
    let d = ok("chart", json!({"file": f, "spec": spec, "format": "data"}));
    assert_eq!(d["format"], "data");
    let data = &d["data"];
    assert_eq!(data["x"].as_array().unwrap().len(), 12);
    assert_eq!(data["series"].as_array().unwrap().len(), 2);
    assert!(data["series"].as_array().unwrap().iter().all(|s| s["visible"] == true));
    // The data are the exported monthly values, in kWh.
    let export = ok("export_results", json!({"file": f, "aggregation": "monthly", "channels": ["pv_ac"], "decimals": 9}))["content"].as_str().unwrap().to_string();
    let exported: Vec<f64> = export.lines().skip(1).map(|l| l.split(',').nth(1).unwrap().parse().unwrap()).collect();
    let series: Vec<f64> = data["series"][0]["values"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect();
    assert_eq!(series.len(), exported.len());
    for (a, b) in series.iter().zip(&exported) { assert!((a - b).abs() < 1e-6 * b.abs().max(1.0), "{a} vs {b}"); }
    assert_eq!(data["zoom"], json!({"start_day": 1, "end_day": 365, "min_day": 1, "max_day": 365}));
    // Zoom to July and hide one series for this call: the data narrow, the hidden series stays listed.
    let z = ok("chart", json!({"file": f, "spec": spec, "format": "data", "start_day": 182, "end_day": 212, "hidden_channels": ["inverter_ac_net"]}));
    assert_eq!(z["data"]["x"].as_array().unwrap().len(), 1);
    assert_eq!(z["data"]["series"][1]["visible"], false);
    assert_eq!(z["data"]["series"][0]["values"][0], data["series"][0]["values"][6]);
    // A drawn chart leaves hidden channels out; hiding all is an error; an unknown hidden key is refused.
    let hidden_spec = json!({"id": "c", "channels": ["pv_ac", "inverter_ac_net"], "aggregation": "monthly", "type": "line", "hidden_channels": ["inverter_ac_net"]});
    let svg = ok("chart", json!({"file": f, "spec": hidden_spec}));
    assert_eq!(svg["chart"]["totals"].as_array().unwrap().len(), 1);
    assert_eq!(call("chart", json!({"file": f, "spec": {"id": "c", "channels": ["pv_ac"], "hidden_channels": ["pv_ac"]}}))["error"]["code"], "INVALID_ARGUMENT");
    assert_eq!(call("chart", json!({"file": f, "spec": {"id": "c", "channels": ["pv_ac"], "hidden_channels": ["nope"]}}))["error"]["code"], "INVALID_ARGUMENT");
    // Saved charts keep their toggles; specs without them serialize unchanged.
    ok("chart_save", json!({"file": f, "spec": hidden_spec}));
    let listed = ok("chart_list", json!({"file": f}));
    assert_eq!(listed["charts"][0]["spec"]["hidden_channels"], json!(["inverter_ac_net"]));
    ok("chart_delete", json!({"file": f, "id": "c"}));
    ok("chart_save", json!({"file": f, "spec": spec}));
    assert!(ok("chart_list", json!({"file": f}))["charts"][0]["spec"].get("hidden_channels").is_none());
}

#[test]
fn weather_correction_is_recorded_reversible_and_changes_the_run() {
    let fx = fixture("weather");
    let f = &fx.file;
    let base_hash = inputs_hash(f);
    let base_kwh = ok("simulate", json!({"file": f}))["annual"]["ac_kwh"].as_f64().unwrap();
    assert_eq!(ok("weather_correction_get", json!({"file": f})), json!({"corrected": false}));
    // Preview changes nothing.
    let mut targets = vec![Value::Null; 12];
    targets[5] = json!(100.0);
    let preview = ok("weather_correct", json!({"file": f, "ghi_monthly_kwh_m2": targets, "temperature_offset_c": 1.0, "albedo": 0.35, "preview": true}));
    assert_eq!(preview["preview"], true);
    assert!((preview["months"][5]["ghi_after_kwh_m2"].as_f64().unwrap() - 100.0).abs() < 1e-6);
    assert_eq!(inputs_hash(f), base_hash);
    // Apply: June is exactly the target, the other months are untouched, the albedo is overridden and results move.
    let applied = ok("weather_correct", json!({"file": f, "ghi_monthly_kwh_m2": targets, "temperature_offset_c": 1.0, "albedo": 0.35}));
    assert_eq!(applied["applied"], true);
    assert!((applied["months"][5]["ghi_after_kwh_m2"].as_f64().unwrap() - 100.0).abs() < 1e-6);
    assert_eq!(applied["months"][2]["factor"], 1.0);
    let project = ok("get_project", json!({"file": f}));
    assert_eq!(project["site"]["albedo"]["value"], 0.35);
    assert_eq!(project["site"]["albedo"]["origin"], "user");
    assert!(project["weather"]["summary"].as_str().unwrap().contains("corrected"));
    assert_eq!(project["weather_correction"]["temperature_offset_c"], 1.0);
    assert_ne!(inputs_hash(f), base_hash);
    let status = ok("weather_correction_get", json!({"file": f}));
    assert_eq!(status["corrected"], true);
    assert!(status["provenance_notes"].to_string().contains("Correction:"));
    // Editing starts again from the source: factors do not stack.
    let again = ok("weather_correct", json!({"file": f, "ghi_monthly_kwh_m2": targets}));
    assert_eq!(again["months"][5]["factor"], applied["months"][5]["factor"]);
    assert_eq!(ok("get_project", json!({"file": f}))["site"]["albedo"]["value"], base_albedo(f, &base_hash));
    // An empty edit is refused; invalid targets are refused.
    assert_eq!(call("weather_correct", json!({"file": f}))["error"]["code"], "INVALID_ARGUMENT");
    assert_eq!(call("weather_correct", json!({"file": f, "temperature_offset_c": 99}))["error"]["code"], "INVALID_ARGUMENT");
    // Reverting restores weather, albedo and the exact result.
    let r = ok("weather_correct", json!({"file": f, "albedo": 0.5}));
    assert_eq!(r["applied"], true);
    ok("weather_correction_revert", json!({"file": f}));
    assert_eq!(inputs_hash(f), base_hash);
    assert_eq!(ok("simulate", json!({"file": f}))["annual"]["ac_kwh"].as_f64().unwrap(), base_kwh);
    assert_eq!(call("weather_correction_revert", json!({"file": f}))["error"]["code"], "NO_CORRECTION");
    // Importing a new weather file drops the record and restores the albedo.
    ok("weather_correct", json!({"file": f, "albedo": 0.45, "temperature_offset_c": 0.5}));
    ok("use_demo_weather", json!({"file": f}));
    let project = ok("get_project", json!({"file": f}));
    assert!(project.get("weather_correction").is_none());
    assert_eq!(project["site"]["albedo"]["value"], 0.2);
}

fn base_albedo(_f: &str, _hash: &str) -> Value { json!(0.2) }

#[test]
fn provider_mismatch_table_compares_two_datasets_for_one_site() {
    let fx = fixture("compare");
    let f = &fx.file;
    // A second dataset: the project's weather with July raised by 12 %, saved as PVGIS-like JSON through a corrected copy.
    let w = solarcraft_weather::synthetic_clear_sky(47.0, 8.0, 2025);
    let (ghi, _) = solarcraft_weather::correction::monthly(&w, 1.0);
    let mut t = [None; 12];
    t[6] = Some(ghi[6] * 1.12);
    let (other, _) = solarcraft_weather::correction::apply(&w, &solarcraft_weather::correction::CorrectionSpec { ghi_monthly_kwh_m2: Some(t), ..Default::default() }, 1.0).unwrap();
    let other_file = fx.dir.join("other.json");
    // An hourly CSV with year, month, day and hour columns; the stamps are read as the site's standard time.
    let mut csv = String::from("year,month,day,hour,ghi,dni,dhi,temp_air,wind_speed\n");
    for h in &other.hours {
        let local = h.unix_mid;
        let (y, m, d) = solarcraft_pv::civil_from_days(local.div_euclid(86400));
        csv.push_str(&format!("{y},{m},{d},{},{},{},{},{},{}\n", local.rem_euclid(86400) / 3600, h.ghi, h.dni, h.dhi, h.temp_air, h.wind));
    }
    std::fs::write(&other_file, csv).unwrap();
    let table = ok("weather_compare", json!({"file": f, "source": other_file.to_str().unwrap(), "threshold_pct": 5}));
    assert_eq!(table["months"].as_array().unwrap().len(), 12);
    assert_eq!(table["flagged_months"], 1, "{table}");
    assert!(table["months"][6]["flagged"].as_bool().unwrap());
    assert!((table["months"][6]["ghi_ratio"].as_f64().unwrap() - 1.12).abs() < 0.01, "{table}");
    assert!((table["months"][0]["ghi_ratio"].as_f64().unwrap() - 1.0).abs() < 0.01);
    assert!(table["a"]["label"].as_str().unwrap().starts_with("project weather"));
    assert_eq!(call("weather_compare", json!({"file": f}))["error"]["code"], "INVALID_ARGUMENT");
    assert_eq!(call("weather_compare", json!({"file": f, "source": "x", "threshold_pct": 0}))["error"]["code"], "INVALID_ARGUMENT");
}

#[test]
fn leap_year_load_import_reports_the_leap_day_and_keeps_the_native_series() {
    let fx = fixture("leap");
    let f = &fx.file;
    // 366 days of quarter-hour data, 29 February at 2 kWh per interval, other days 0.1.
    let mut csv = String::new();
    for i in 0..35136 { csv.push_str(&format!("{}\n", if (59 * 96..60 * 96).contains(&i) { 2.0 } else { 0.1 })); }
    let src = fx.dir.join("leap.csv");
    std::fs::write(&src, &csv).unwrap();
    let dropped = ok("import_load", json!({"file": f, "source": src.to_str().unwrap(), "unit": "kwh"}));
    assert_eq!((dropped["values"].as_u64(), dropped["step_minutes"].as_u64()), (Some(35040), Some(15)));
    assert_eq!(dropped["leap_day"]["handling"], "drop");
    assert!((dropped["leap_day"]["leap_day_energy"].as_f64().unwrap() - 192.0).abs() < 1e-9);
    assert!((dropped["annual_kwh"].as_f64().unwrap() - 35040.0 * 0.1).abs() < 1e-6);
    let folded = ok("import_load", json!({"file": f, "source": src.to_str().unwrap(), "unit": "kwh", "leap_day": "fold"}));
    assert_eq!(folded["leap_day"]["handling"], "fold");
    assert!((folded["annual_kwh"].as_f64().unwrap() - (35040.0 * 0.1 + 192.0)).abs() < 1e-6, "energy conserved");
    assert_eq!(call("import_load", json!({"file": f, "source": src.to_str().unwrap(), "leap_day": "sideways"}))["error"]["code"], "LOAD_LEAP");
    // The stored profile keeps the 15-minute values; the simulation aggregates them to hours.
    let project = ok("get_project", json!({"file": f}));
    assert_eq!(project["loads"]["profile"]["step_minutes"], 15);
    assert_eq!(project["loads"]["profile"]["values"], 35040);
    let r = ok("simulate", json!({"file": f}));
    assert!((r["balance"]["load_kwh"].as_f64().unwrap() - folded["annual_kwh"].as_f64().unwrap()).abs() < 1e-3 * folded["annual_kwh"].as_f64().unwrap());
    // A regular year reports no leap day.
    let regular = fx.dir.join("regular.csv");
    std::fs::write(&regular, "0.1\n".repeat(35040)).unwrap();
    assert!(ok("import_load", json!({"file": f, "source": regular.to_str().unwrap()})).get("leap_day").is_none());
}

#[test]
fn resimulated_yield_sensitivity_differs_from_scaling_and_leaves_the_default_alone() {
    let fx = fixture("resim");
    let f = &fx.file;
    ok("simulate", json!({"file": f}));
    let spec = json!({"file": f, "variables": ["yield", "electricity_price"], "steps": [-20, 20]});
    let scaled = ok("sensitivity", spec.clone());
    let mut with = spec.clone();
    with["resimulate"] = json!(true);
    let mut seen = vec![];
    let r: Value = serde_json::from_str(&invoke_json(&json!({"method": "sensitivity", "params": with}).to_string(), &mut |p| { seen.push(p); true })).unwrap();
    assert_eq!(r["ok"], true, "{r}");
    assert!(seen.len() >= 4 && seen.windows(2).all(|w| w[1] >= w[0]), "progress is reported: {seen:?}");
    let resim = &r["result"];
    let curve = |v: &Value, name: &str| v["curves"].as_array().unwrap().iter().find(|c| c["variable"] == name).unwrap().clone();
    let (a, b) = (curve(&scaled, "yield"), curve(&resim, "yield"));
    let npv = |c: &Value, step: f64| c["points"].as_array().unwrap().iter().find(|p| p["step"] == step).unwrap()["npv"].as_f64().unwrap();
    // Base points and the other curves are identical; the yield points come from real runs and differ from proportional scaling.
    assert_eq!(npv(&a, 0.0), npv(&b, 0.0));
    assert_eq!(curve(&scaled, "electricity_price"), curve(&resim, "electricity_price"));
    assert!(npv(&b, 20.0) > npv(&b, 0.0) && npv(&b, -20.0) < npv(&b, 0.0));
    assert_ne!(npv(&a, 20.0), npv(&b, 20.0));
    assert!(resim["notes"].to_string().contains("re-runs the simulation"));
    // Nothing was stored: the stored result is still the unscaled one.
    assert_eq!(ok("sensitivity", spec)["base"]["npv"], scaled["base"]["npv"]);
    assert_eq!(call("sensitivity", json!({"file": f, "resimulate": "yes"}))["ok"], json!(true), "a non-boolean flag is read as false");
}
