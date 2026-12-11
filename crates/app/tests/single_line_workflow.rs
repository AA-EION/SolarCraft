// SPDX-License-Identifier: GPL-3.0-or-later
//! Editable single-line diagram through the JSON API: generated from the plant, edited, saved with the
//! project, regenerated without losing edits, rendered to SVG and PDF.
use serde_json::{json, Value};
use solarcraft_app::api::invoke_json;

fn call(m: &str, p: Value) -> Value { serde_json::from_str(&invoke_json(&json!({"method": m, "params": p}).to_string(), &mut |_| true)).unwrap() }
fn ok(m: &str, p: Value) -> Value { let r = call(m, p); assert_eq!(r["ok"], json!(true), "{m}: {r}"); r["result"].clone() }

#[test]
fn single_line_is_generated_edited_saved_regenerated_and_rendered() {
    let dir = std::env::temp_dir().join(format!("sc-sld-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let f = dir.join("p.solarcraft");
    let _ = std::fs::remove_file(&f);
    let fs = f.to_str().unwrap().to_string();
    ok("create_project", json!({"file": fs, "name": "SLD", "latitude": 4.7, "longitude": -74.0, "target_kwp": 10.0}));
    let g = ok("single_line_get", json!({"file": fs}));
    assert_eq!(g["saved"], json!(false));
    let nodes = g["single_line"]["nodes"].as_array().unwrap();
    let kinds: Vec<&str> = nodes.iter().map(|n| n["kind"].as_str().unwrap()).collect();
    for k in ["pv_array", "inverter", "meter", "grid_point"] { assert!(kinds.contains(&k), "{k} in {kinds:?}"); }
    let inv = nodes.iter().find(|n| n["kind"] == "inverter").unwrap()["id"].as_str().unwrap().to_string();
    // Move and relabel the inverter, add a user node and connection; the diagram is saved with the project.
    let u = ok("single_line_update", json!({"file": fs, "nodes": [{"id": inv, "x": 701.0, "y": 33.0, "label": "Wechselrichter Nord"}],
        "add_nodes": [{"id": "load-1", "kind": "meter", "x": 1000.0, "y": 150.0, "label": "Sub-meter"}], "add_edges": [{"from": "meter", "to": "load-1"}]}));
    assert_eq!(u["saved"], json!(true));
    let g = ok("single_line_get", json!({"file": fs}));
    let n = g["single_line"]["nodes"].as_array().unwrap().iter().find(|n| n["id"] == json!(inv)).unwrap().clone();
    assert_eq!((n["x"].as_f64(), n["label"].as_str()), (Some(701.0), Some("Wechselrichter Nord")));
    // Regenerate keeps the edits and the user-added elements.
    ok("single_line_update", json!({"file": fs, "mode": "regenerate"}));
    let g = ok("single_line_get", json!({"file": fs}));
    let ns = g["single_line"]["nodes"].as_array().unwrap();
    assert!(ns.iter().any(|n| n["id"] == json!(inv) && n["label"] == "Wechselrichter Nord"));
    assert!(ns.iter().any(|n| n["id"] == "load-1") && g["single_line"]["edges"].as_array().unwrap().iter().any(|e| e["to"] == "load-1"));
    // The saved file carries it; invalid edits are refused and change nothing.
    assert!(call("single_line_update", json!({"file": fs, "add_edges": [{"from": "meter", "to": "nowhere"}]}))["ok"] == json!(false));
    assert!(call("single_line_update", json!({"file": fs, "mode": "bogus"}))["ok"] == json!(false));
    let svg = ok("single_line_render", json!({"file": fs, "lang": "de"}));
    let text = svg["svg"].as_str().unwrap();
    assert!(text.contains("Wechselrichter Nord") && text.contains("Netzanschlusspunkt") && text.contains("<circle"));
    let pdf = dir.join("sld.pdf");
    ok("single_line_render", json!({"file": fs, "format": "pdf", "output": pdf.to_str().unwrap()}));
    assert!(std::fs::read(&pdf).unwrap().starts_with(b"%PDF-"));
    // Reset returns to the generated diagram.
    ok("single_line_update", json!({"file": fs, "mode": "reset"}));
    assert_eq!(ok("single_line_get", json!({"file": fs}))["saved"], json!(false));
    assert!(ok("version", json!({}))["methods"].as_array().unwrap().iter().any(|m| m == "single_line_render"));
}
