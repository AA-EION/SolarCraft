// SPDX-License-Identifier: GPL-3.0-or-later
//! Roof types, object library, elevated racks, fire rules, shade frames and cable
//! routes through the JSON API (LAY-005, 007, 009, 012, 015, 019).
use serde_json::{json, Value};
use solarcraft_app::api::invoke_json;

fn call(m: &str, p: Value) -> Value { serde_json::from_str(&invoke_json(&json!({"method": m, "params": p}).to_string(), &mut |_| true)).unwrap() }
fn ok(m: &str, p: Value) -> Value { let r = call(m, p); assert_eq!(r["ok"], json!(true), "{m}: {r}"); r["result"].clone() }

#[test]
fn layout_parity_workflow() {
    let dir = std::env::temp_dir().join(format!("sc-layout-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("p.solarcraft");
    let _ = std::fs::remove_file(&f);
    let fs = f.to_str().unwrap();
    ok("create_project", json!({"file": fs, "name": "Layout", "latitude": 48.0, "longitude": 11.0}));
    ok("set_mode", json!({"file": fs, "mode": "detailed"}));
    ok("use_demo_weather", json!({"file": fs}));

    let lib = ok("scene_library", json!({}));
    assert!(lib["items"].as_array().unwrap().iter().any(|i| i["name"] == "chimney"));
    assert_eq!(lib["rule_presets"].as_array().unwrap().len(), 2);

    // Flat roof with a library chimney, an elevated south-row rack (auto pitch) with the large-roof rules.
    let r = ok("scene_edit", json!({"file": fs, "edits": [
        {"op": "add_object", "name": "Hall", "kind": {"type": "building", "footprint": [[0,0],[40,0],[40,20],[0,20]], "eave_height": 8.0, "roof": {"type": "flat"}}},
        {"op": "add_from_library", "item": "hvac_unit", "at": [20.0, 10.0], "base_z": 8.0},
        {"op": "add_object", "name": "Wohnhaus", "kind": {"type": "building", "footprint": [[60,0],[69,0],[69,6],[63,6],[63,12],[60,12]], "eave_height": 3.0, "roof": {"type": "cross", "pitch_deg": 30, "cross_pitch_deg": 30}}},
        {"op": "add_field", "name": "Rack", "mount": {"type": "roof_rack", "face": "bld-1/roof-0", "tilt_deg": 15, "spacing": {"type": "winter_noon"}},
            "layout": {"orientation": "portrait", "gap_x": 0.02, "gap_y": 0.02, "setback": 0.4, "obstacle_clearance": 0.3, "rules": {"preset": "generic_large_roof_access"}}},
        {"op": "place_modules", "field": "fld-4"},
    ]}));
    assert!(r["issues"].as_array().unwrap().iter().all(|i| i["severity"] != "error"), "{}", r["issues"]);
    assert!(r["counts"]["modules"].as_u64().unwrap() > 20);
    assert!(r["roof_faces"].as_array().unwrap().iter().any(|f| f["id"] == "bld-3/roof-3"), "cross-wing faces are listed");
    let rules = ok("scene_rules", json!({"file": fs}));
    assert_eq!(rules["fields"][0]["compliant"], json!(true), "{rules}");

    // Shade animation: noon frame has the sun in the south; the hall's HVAC unit shades roof modules at low sun.
    let fr = ok("scene_shade_frames", json!({"file": fs, "month": 12, "day": 21, "step_minutes": 120}));
    let frames = fr["frames"].as_array().unwrap();
    assert!(frames.len() >= 3 && frames.iter().all(|f| f["elevation_deg"].as_f64().unwrap() > 0.0));
    assert!(frames.iter().any(|f| !f["shadows"].as_array().unwrap().is_empty()));
    let img = ok("scene_image", json!({"file": fs, "sun": {"month": 12, "day": 21, "hour": 10.0}, "camera": {"yaw_deg": 200, "pitch_deg": 40, "width": 320, "height": 240}}));
    assert!(img["png_base64"].as_str().unwrap().len() > 100);
    let fq = ok("scene_shade_frequency", json!({"file": fs}));
    let m = &fq["modules"].as_array().unwrap()[0];
    assert_eq!(m["shaded_hours"].as_array().unwrap().len(), 12);

    // Cable route linked into the cable plan and the bill of materials.
    ok("scene_edit", json!({"file": fs, "edits": [
        {"op": "route_strings", "field": "fld-4", "modules_per_string": 10, "inverter_at": [2.0, 2.0, 8.0]},
        {"op": "add_cable_route", "route": {"name": "AC to grid", "kind": "ac", "slack_m": 2.0, "auto": {"from": [2.0, 2.0, 8.0], "to": [-5.0, 2.0, 0.0], "rise_m": 1.0}}},
        {"op": "add_cable_route", "route": {"name": "Tray A", "kind": "tray", "width_m": 0.2, "path": [[0,0,9],[30,0,9]]}},
    ]}));
    let c = ok("scene_cables", json!({"file": fs}));
    let ac = c["routes"].as_array().unwrap().iter().find(|r| r["kind"] == "ac").unwrap().clone();
    // Up 1 m, 7 m across (y does not change), down 9 m, plus 2 m slack.
    assert_eq!(ac["length_m"].as_f64().unwrap(), 19.0);
    let plan = ok("cable_plan", json!({"file": fs, "mode": "sync_routes"}));
    let row = plan["circuits"].as_array().unwrap().iter().find(|c| c["source_route"] == ac["id"]).expect("AC route imported");
    assert_eq!(row["length_m"].as_f64().unwrap(), 19.0);
    ok("cable_plan", json!({"file": fs, "mode": "save", "circuits": plan["circuits"]}));
    let bom = ok("bill_of_materials", json!({"file": fs}));
    let tray: f64 = bom["lines"].as_array().unwrap().iter().filter(|l| l["category"] == "cable_tray").map(|l| l["quantity"].as_f64().unwrap()).sum();
    assert_eq!(tray, 30.0);
    std::fs::remove_dir_all(&dir).ok();
}
