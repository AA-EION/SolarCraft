// SPDX-License-Identifier: GPL-3.0-or-later
//! Transformer network study and the opt-in plant models through the JSON API (ELEC-007, ELEC-008,
//! SIM-011): they are plain project sections set with `set_fields`; unused ones leave the inputs
//! hash and the results unchanged.
use serde_json::{json, Value};
use solarcraft_app as app;

fn call(method: &str, args: Value) -> Value {
    app::api::dispatch(method, &args, &mut |_| true).unwrap_or_else(|e| panic!("{method}: {} ({})", e.message, e.code))
}

#[test]
fn transformer_network_study_and_opt_in_sections_round_trip() {
    let dir = std::env::temp_dir().join(format!("sc-premium-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("p.solarcraft");
    call("create_project", json!({"file": file, "name": "Network", "latitude": 48.0, "longitude": 15.0, "target_kwp": 8}));
    call("use_demo_weather", json!({"file": file}));
    let base = call("simulate", json!({"file": file}));
    // Without network data the study is refused with a message, not a crash.
    let e = app::api::dispatch("transformer_network", &json!({"file": file}), &mut |_| true).expect_err("no network data");
    assert!(e.message.contains("network"), "{}", e.message);
    call("set_fields", json!({"file": file, "edits": [
        {"pointer": "/plant_extras", "value": {
            "transformer": {"rated_kva": 630.0, "no_load_loss_w": 600.0, "load_loss_w": 6500.0},
            "network": {"uk_pct": 6.0, "x_over_r": 5.0, "grid_short_circuit_mva": 250.0, "reactive_pct_of_p": 0.0,
                "second": {"transformer": {"rated_kva": 2000.0, "no_load_loss_w": 1500.0, "load_loss_w": 18000.0}, "uk_pct": 8.0}},
            "inverter_threshold_loss": true}},
    ]}));
    let study = call("transformer_network", json!({"file": file, "peak_ac_kw": 400}));
    assert_eq!(study["stages"].as_array().unwrap().len(), 2);
    assert_eq!(study["plant_peak_kw"], 400.0);
    let faults = study["faults"].as_array().unwrap();
    assert_eq!(faults.len(), 3);
    assert!(faults[0]["grid_ka"].as_f64().unwrap() > 0.0 && faults[2]["total_ka"].as_f64().unwrap() > faults[2]["grid_ka"].as_f64().unwrap());
    assert!(study["plant_bus_rise_pct"].as_f64().unwrap() > 0.0);
    // The two transformers' losses are in the simulation; the project validates.
    let with = call("simulate", json!({"file": file}));
    assert_ne!(with["manifest"]["inputs_hash"], base["manifest"]["inputs_hash"]);
    let r = app::latest_results(&file).unwrap().unwrap();
    assert!(r.balance.transformer_loss_kwh > 0.0 && r.balance.transformer_no_load_kwh > 0.0);
    // Out-of-range network data is a validation error.
    call("set_fields", json!({"file": file, "edits": [{"pointer": "/plant_extras/network/uk_pct", "value": 80.0}]}));
    let e = app::api::dispatch("simulate", &json!({"file": file}), &mut |_| true).expect_err("uk 80 % is invalid");
    assert!(e.message.contains("TRANSFORMER_NETWORK"), "{}", e.message);
    // Clearing the section returns to the default run bit for bit.
    call("set_fields", json!({"file": file, "edits": [{"pointer": "/plant_extras", "value": {}}]}));
    let again = call("simulate", json!({"file": file}));
    assert_eq!(again["manifest"]["inputs_hash"], base["manifest"]["inputs_hash"]);
    assert_eq!(again["annual"], base["annual"]);
    let _ = std::fs::remove_dir_all(&dir);
}
