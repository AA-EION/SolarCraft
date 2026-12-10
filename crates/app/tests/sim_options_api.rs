// SPDX-License-Identifier: GPL-3.0-or-later
//! The sub-hourly, lifetime and snow options are plain simulation settings: they are set through
//! `set_fields` (API, CLI `call`, MCP) and their results come back with the run (SIM-011, SIM-013, SIM-014).
use serde_json::{json, Value};
use solarcraft_app as app;

fn call(method: &str, args: Value) -> Value {
    app::api::dispatch(method, &args, &mut |_| true).unwrap_or_else(|e| panic!("{method}: {} ({})", e.message, e.code))
}

#[test]
fn simulation_options_round_trip_through_the_api() {
    let dir = std::env::temp_dir().join(format!("sc-simopt-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("p.solarcraft");
    call("create_project", json!({"file": file, "name": "Options", "latitude": 48.0, "longitude": 15.0, "target_kwp": 5}));
    call("use_demo_weather", json!({"file": file}));
    call("set_fields", json!({"file": file, "edits": [{"pointer": "/loads/annual_kwh", "value": 3500}]}));
    let base = call("simulate", json!({"file": file}));
    let stored = app::latest_results(&file).unwrap().unwrap();
    assert!(stored.sub_hourly.is_none() && stored.lifetime.is_none() && stored.snow.is_none());
    call("set_fields", json!({"file": file, "edits": [
        {"pointer": "/simulation/sub_hourly", "value": {"step_min": 5, "seed": 3}},
        {"pointer": "/simulation/lifetime", "value": {"degradation_pct_per_year": 0.6}},
        {"pointer": "/simulation/snow", "value": {"monthly_snowfall_cm": [30, 20, 0, 0, 0, 0, 0, 0, 0, 0, 10, 30]}},
        {"pointer": "/losses/soiling_monthly_pct", "value": [1, 1, 1, 2, 3, 3, 3, 3, 2, 2, 1, 1]},
    ]}));
    let summary = call("simulate", json!({"file": file}));
    let r = app::latest_results(&file).unwrap().unwrap();
    assert_eq!(r.sub_hourly.as_ref().unwrap().step_min, 5);
    assert_eq!(r.lifetime.as_ref().unwrap().years.len(), 20);
    assert!(r.snow.is_some(), "demo weather may be too warm for any snowfall hours");
    assert!(r.irradiance_ledger.iter().any(|s| s.key == "snow"));
    assert_ne!(summary["manifest"]["inputs_hash"], base["manifest"]["inputs_hash"]);
    // Invalid values are rejected by validation with a stable code.
    call("set_fields", json!({"file": file, "edits": [{"pointer": "/simulation/sub_hourly", "value": {"step_min": 7}}]}));
    let e = app::api::dispatch("simulate", &json!({"file": file}), &mut |_| true).expect_err("step 7 is invalid");
    assert!(e.message.contains("SUB_HOURLY_INVALID"), "{}", e.message);
    // Clearing a section returns to the default run bit for bit.
    call("set_fields", json!({"file": file, "edits": [
        {"pointer": "/simulation/sub_hourly", "value": null}, {"pointer": "/simulation/lifetime", "value": null},
        {"pointer": "/simulation/snow", "value": null}, {"pointer": "/losses/soiling_monthly_pct", "value": null},
    ]}));
    let again = call("simulate", json!({"file": file}));
    assert_eq!(again["manifest"]["inputs_hash"], base["manifest"]["inputs_hash"]);
    assert_eq!(again["annual"], base["annual"]);
    let _ = std::fs::remove_dir_all(&dir);
}
