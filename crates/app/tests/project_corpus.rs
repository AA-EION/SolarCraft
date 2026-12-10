// SPDX-License-Identifier: GPL-3.0-or-later
//! PRJ-011: one project file per released schema revision. Each opens, migrates, simulates and gives the yield of the
//! current default project within tolerance, and the next save writes the current revision.
use serde_json::{json, Value};
use solarcraft_app::api::invoke_json;

fn call(m: &str, p: Value) -> Value { serde_json::from_str(&invoke_json(&json!({"method": m, "params": p}).to_string(), &mut |_| true)).unwrap() }
fn ok(m: &str, p: Value) -> Value {
    let r = call(m, p);
    assert_eq!(r["ok"], json!(true), "{m}: {r}");
    r["result"].clone()
}

fn corpus() -> Vec<(u32, &'static str)> {
    vec![(1, include_str!("fixtures/projects/schema1.json")), (2, include_str!("fixtures/projects/schema2.json"))]
}

#[test]
fn every_released_schema_revision_migrates_and_simulates_within_tolerance() {
    let dir = std::env::temp_dir().join(format!("sc-corpus-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut yields = vec![];
    for (rev, body) in corpus() {
        let v: Value = serde_json::from_str(body).unwrap();
        assert_eq!(v["schema_version"], json!(rev), "the fixture is of revision {rev}");
        let file = dir.join(format!("rev{rev}.solarcraft")).to_str().unwrap().to_string();
        // A current file provides the container; its project body is replaced by the archived revision.
        ok("create_project", json!({"file": file, "name": "Corpus house", "latitude": 47.0, "longitude": 8.0, "target_kwp": 5}));
        {
            let conn = rusqlite::Connection::open(&file).unwrap();
            conn.execute("UPDATE project SET body=?1 WHERE id=1", [body]).unwrap();
        }
        ok("use_demo_weather", json!({"file": file}));
        let r = ok("simulate", json!({"file": file}));
        let kwh = r["annual"]["ac_kwh"].as_f64().unwrap();
        assert!(kwh > 1000.0, "revision {rev} yields {kwh} kWh");
        yields.push(kwh);
        let conn = rusqlite::Connection::open(&file).unwrap();
        let saved: String = conn.query_row("SELECT body FROM project WHERE id=1", [], |r| r.get(0)).unwrap();
        let saved: Value = serde_json::from_str(&saved).unwrap();
        assert_eq!(saved["schema_version"], json!(solarcraft_model::SCHEMA_VERSION), "revision {rev} is saved as the current one");
        assert_eq!(saved["name"]["value"], json!("Corpus house"));
    }
    let spread = (yields[0] - yields[1]).abs() / yields[1];
    assert!(spread < 0.05 && yields[0] > yields[1], "revision 1 (open-rack thermal coefficients, cooler than the roof-mounted default) is within 5% above revision 2: {yields:?}");
    std::fs::remove_dir_all(&dir).ok();
}
