//! Category pinning in the BOM and validation, record comparison, three-way merge of shared records,
//! offline help and the opt-in update check, EV vehicles in a fleet, and the options key for the
//! update address, through the JSON API (CAT-013, CAT-001, CAT-003, CAT-012, STO-009, PRJ-018).
//! One test: the configuration folder is process-wide.
use serde_json::{json, Value};
use solarcraft_app::api::invoke_json;

fn call(m: &str, p: Value) -> Value { serde_json::from_str(&invoke_json(&json!({"method": m, "params": p}).to_string(), &mut |_| true)).unwrap() }
fn ok(m: &str, p: Value) -> Value { let r = call(m, p); assert_eq!(r["ok"], json!(true), "{m}: {r}"); r["result"].clone() }
fn code(m: &str, p: Value) -> String { let r = call(m, p); assert_eq!(r["ok"], json!(false), "{m} should fail: {r}"); r["error"]["code"].as_str().unwrap().to_string() }

fn module(model: &str, vmp: f64) -> Value {
    json!({"id": "m-a", "manufacturer": "Acme", "model": model, "technology": "mono", "cells_in_series": 60, "length_m": 1.7, "width_m": 1.0,
        "v_oc": 38.0, "i_sc": 10.0, "v_mp": vmp, "i_mp": 9.5, "alpha_sc": 0.0005, "beta_voc": -0.003, "gamma_pmp": -0.0035})
}

#[test]
fn pinning_compare_merge_help_update_and_vehicles() {
    let dir = std::env::temp_dir().join(format!("sc-premium-gaps-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let (config, lib, team) = (dir.join("config"), dir.join("mine.sqlite"), dir.join("team"));
    std::env::set_var("SOLARCRAFT_CONFIG", &config);
    std::env::set_var("SOLARCRAFT_LIBRARY", &lib);
    let file = dir.join("p.solarcraft");
    ok("create_project", json!({"file": file, "name": "Gaps", "latitude": 48.0, "longitude": 11.0, "target_kwp": 8}));

    // ---- CAT-013: pin a circuit breaker; the BOM names it and an undersized one is flagged.
    ok("library_save", json!({"kind": "circuit_breaker", "record": {"id": "cb-big", "manufacturer": "Acme", "model": "C125", "rated_current_a": 125, "rated_voltage_v": 400, "poles": 4}}));
    ok("library_save", json!({"kind": "circuit_breaker", "record": {"id": "cb-tiny", "manufacturer": "Acme", "model": "C2", "rated_current_a": 2, "rated_voltage_v": 400, "poles": 4}}));
    ok("category_pin", json!({"file": file, "kind": "circuit_breaker", "id": "cb-tiny"}));
    let issues = ok("validate", json!({"file": file}))["issues"].clone();
    assert!(issues.as_array().unwrap().iter().any(|i| i["code"] == "PINNED_BREAKER_RATING"), "{issues}");
    ok("category_pin", json!({"file": file, "kind": "circuit_breaker", "id": "cb-big"}));
    let issues = ok("validate", json!({"file": file}))["issues"].clone();
    assert!(issues.as_array().unwrap().iter().all(|i| i["code"] != "PINNED_BREAKER_RATING"), "{issues}");
    let bom = ok("bill_of_materials", json!({"file": file}));
    assert!(bom["lines"].as_array().unwrap().iter().any(|l| l["category"] == "ac_breaker" && l["model"].as_str().unwrap().starts_with("C125")), "{bom}");
    assert_eq!(ok("category_pinned", json!({"file": file}))["pinned"].as_array().unwrap().len(), 2);
    assert_eq!(code("category_pin", json!({"file": file, "kind": "module", "id": "x"})), "INVALID_ARGUMENT");

    // ---- CAT-001: compare two library modules (derived efficiency and power at 60 degC).
    ok("library_save", json!({"kind": "module", "record": module("A 295", 31.0)}));
    let mut b = module("B 304", 32.0);
    b["id"] = json!("m-b");
    ok("library_save", json!({"kind": "module", "record": b}));
    let r = ok("catalog_compare", json!({"source": "library", "family": "module", "ids": ["m-a", "m-b"]}));
    let eff = r["derived"].as_array().unwrap().iter().find(|x| x["key"] == "efficiency_pct").unwrap().clone();
    assert_eq!(eff["best"], 1);
    assert_eq!(code("catalog_compare", json!({"source": "library", "family": "module", "ids": ["m-a"]})), "INVALID_ARGUMENT");

    // ---- CAT-003: pull, edit both sides, merge field by field.
    std::fs::create_dir_all(&team).unwrap();
    ok("set_ui_settings", json!({"shared_library_path": team, "shared_library_writable": true}));
    ok("shared_library_publish", json!({"kind": "module", "id": "m-a", "force": true}));
    // A colleague changes Vmp in the shared file; I change the model name locally.
    let shared = team.join("library.sqlite");
    let mut theirs = module("A 295", 31.5);
    theirs["id"] = json!("m-a");
    solarcraft_app::userlib::put(&shared, "module", &theirs, "user").unwrap();
    rusqlite::Connection::open(&shared).unwrap().execute("UPDATE item SET updated_unix = updated_unix + 500 WHERE rev = 2", []).unwrap();
    ok("library_save", json!({"kind": "module", "record": module("A 295 (annotated)", 31.0)}));
    let m = ok("shared_library_merge", json!({"kind": "module", "id": "m-a"}));
    assert_eq!(m["state"], "merged", "{m}");
    assert_eq!((m["merged"]["model"].clone(), m["merged"]["v_mp"].clone()), (json!("A 295 (annotated)"), json!(31.5)));
    ok("shared_library_resolve", json!({"kind": "module", "id": "m-a"}));
    assert_eq!(ok("library_get", json!({"kind": "module", "id": "m-a"}))["record"]["v_mp"], 31.5);

    // ---- CAT-012: help and the update check.
    let h = ok("help_search", json!({"query": "shared library conflict"}));
    assert!(h["total"].as_u64().unwrap() >= 1);
    let topic = h["results"][0]["topic"].as_str().unwrap().to_string();
    assert!(ok("help_topic", json!({"id": topic}))["markdown"].as_str().unwrap().starts_with("# "));
    assert_eq!(code("update_check", json!({"confirm_network": true})), "NOT_CONFIGURED");
    let manifest = dir.join("manifest.json");
    std::fs::write(&manifest, r#"{"latest": "99.0.0", "notes": "test"}"#).unwrap();
    assert_eq!(code("set_ui_settings", json!({"update_manifest_url": "ftp://x"})), "INVALID_ARGUMENT");
    ok("set_ui_settings", json!({"update_manifest_url": format!("file://{}", manifest.display())}));
    assert_eq!(ok("ui_settings", json!({}))["settings"]["update_manifest_url"], format!("file://{}", manifest.display()));
    assert_eq!(ok("update_check", json!({}))["update_available"], true);
    ok("set_ui_settings", json!({"update_manifest_url": "https://updates.invalid/m.json"}));
    assert_eq!(code("update_check", json!({})), "CONSENT_REQUIRED");

    // ---- STO-009: generic vehicles into a fleet group.
    assert_eq!(ok("ev_vehicle_generics", json!({"save": true}))["saved"].as_array().unwrap().len(), 4);
    ok("set_section", json!({"file": file, "section": "fleet", "value": {"groups": [{"name": "Staff", "vehicles": 3, "battery_kwh": 50.0, "initial_soc_pct": 50.0, "departure_soc_pct": 80.0, "trip_kwh": 10.0,
        "weekdays": [0, 1, 2, 3, 4], "arrival_hour": 17, "departure_hour": 7, "charge_kw": 3.7, "charge_efficiency": 0.9}], "site_charge_kw": 30.0, "site_discharge_kw": 10.0}}));
    let g = ok("fleet_apply_vehicle", json!({"file": file, "group": 0, "vehicle_id": "generic-ev-suv-80-v2g", "daily_km": 50}));
    assert_eq!((g["group"]["battery_kwh"].clone(), g["group"]["discharge_kw"].clone(), g["group"]["trip_kwh"].clone()), (json!(80.0), json!(10.0), json!(10.0)));
    std::fs::remove_dir_all(&dir).ok();
}
