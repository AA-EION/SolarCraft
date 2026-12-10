// SPDX-License-Identifier: GPL-3.0-or-later
#![recursion_limit = "512"]
//! Project services: catalog equipment updates with diff, templates and user defaults, recent and example
//! projects, redo, backup restore. Catalog backups are built with fictional records.
use rusqlite::{params, Connection};
use serde_json::{json, Value};
use solarcraft_app::api::invoke_json;
use std::path::{Path, PathBuf};

fn err(m: &str, p: Value) -> Value { serde_json::from_str::<Value>(&invoke_json(&json!({"method": m, "params": p}).to_string(), &mut |_| true)).unwrap() }
fn ok(m: &str, p: Value) -> Value {
    let r: Value = serde_json::from_str(&invoke_json(&json!({"method": m, "params": p}).to_string(), &mut |_| true)).unwrap();
    assert_eq!(r["ok"], json!(true), "{m}: {r}");
    r["result"].clone()
}

/// Write a backup with the exporter schema: datasets, records (record_json), api_responses, …
fn backup(dir: &Path, name: &str, recs: &[(&str, Value)]) -> PathBuf {
    let p = dir.join(name);
    let _ = std::fs::remove_file(&p);
    let c = Connection::open(&p).unwrap();
    c.execute_batch("CREATE TABLE backup_info(key TEXT PRIMARY KEY, value TEXT NOT NULL);
        CREATE TABLE datasets(id INTEGER PRIMARY KEY, source TEXT NOT NULL, name TEXT NOT NULL UNIQUE, columns_json TEXT NOT NULL, row_count INTEGER NOT NULL);
        CREATE TABLE records(dataset_id INTEGER NOT NULL, row_number INTEGER NOT NULL, entry_id TEXT, entry_version TEXT, name TEXT, record_json TEXT NOT NULL, PRIMARY KEY(dataset_id, row_number));
        CREATE TABLE local_schema(table_name TEXT, position INTEGER, column_name TEXT, sql_type TEXT);
        CREATE TABLE export_log(source TEXT, route_or_table TEXT, dataset_name TEXT, exported INTEGER, catalog_count INTEGER, status TEXT NOT NULL);
        CREATE TABLE api_responses(id INTEGER PRIMARY KEY, route TEXT NOT NULL, body_bytes INTEGER NOT NULL, sha256 TEXT NOT NULL, body BLOB NOT NULL);
        INSERT INTO backup_info VALUES('exported_at', '2026-11-04T20:53:11+00:00');").unwrap();
    let mut names: Vec<&str> = vec![];
    for r in recs { if !names.contains(&r.0) { names.push(r.0); } }
    for (i, n) in names.iter().enumerate() {
        let rows: Vec<&Value> = recs.iter().filter(|r| r.0 == *n).map(|r| &r.1).collect();
        let cols: Vec<String> = rows[0].as_object().unwrap().keys().cloned().collect();
        c.execute("INSERT INTO datasets VALUES(?1, 'Online', ?2, ?3, ?4)", params![i as i64 + 1, n, serde_json::to_string(&cols).unwrap(), rows.len() as i64]).unwrap();
        for (k, r) in rows.iter().enumerate() {
            c.execute("INSERT INTO records VALUES(?1, ?2, ?3, ?4, ?5, ?6)", params![i as i64 + 1, k as i64 + 1, r["id"].as_str(), r["version"].to_string(), r["name"].as_str(), r.to_string()]).unwrap();
        }
    }
    let body = b"{\"archived\":true}";
    c.execute("INSERT INTO api_responses VALUES(1, 'metadata/test', ?1, ?2, ?3)", params![body.len() as i64, solarcraft_store::sha256_hex(body), &body[..]]).unwrap();
    p
}

fn company() -> Value { json!({"id": "c1", "version": 1, "name": "Fictional Solar GmbH", "shortName": "FS", "website": "https://example.invalid", "dbEntryType": 301, "description": "", "publishedAt": "2024-01-01T00:00:00Z", "graphic": null, "dbUserId": null}) }

fn module(version: i64, vmp: f64, voc: f64, height_mm: f64, inc_u0: f64) -> Value {
    json!({"id": "m1", "version": version, "name": format!("FS-450 rev{version}"), "companyId": "c1", "company": company(), "dbUserId": null, "cellType": 0, "cellCount": 72, "diodeCount": 3, "lossVoltagePerBypassDiode": 0.5,
        "isHalfCellModule": false, "standardCellConnection": true, "onlyTransformerInverter": false, "powerOptimizerId": null, "powerOptimizerVersion": null, "powerOptimizer": null,
        "specifiedOutputPower": 450, "mpP_Voltage": vmp, "mpP_Current": 10.87, "openCircuitVoltage": voc, "shortCircuitCurrent": 11.6, "increaseU0": inc_u0, "standardPartLoadOperation": true,
        "g2": 200, "umpp2": vmp - 1.0, "impp2": 2.17, "uoc2": voc - 2.0, "isc2": 2.32, "voltageCoefficient": -134, "currentCoefficient": 5.8, "outputpowerCoefficient": -0.0035, "iam": 0.95,
        "maxSysVoltage": 1000, "bifacialityFactor": null, "width": 1130, "height": height_mm, "depthOfPanel": 35, "widthOfFrame": 11, "weight": 24.5, "productType": 8,
        "isAvailable": true, "isCorrupt": null, "dbEntryType": 108, "description": "fictional", "publishedAt": "2024-02-01T00:00:00Z", "graphic": null})
}


static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn tmp(tag: &str) -> PathBuf { let d = std::env::temp_dir().join(format!("sc-svc-{tag}-{}", std::process::id())); let _ = std::fs::remove_dir_all(&d); std::fs::create_dir_all(&d).unwrap(); d }
fn s(p: &Path) -> String { p.to_str().unwrap().to_string() }

#[test]
fn equipment_update_diff_apply_and_undo() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tmp("upd");
    std::env::set_var("SOLARCRAFT_CONFIG", d.join("config"));
    let b = backup(&d, "b.sqlite", &[("Online pvmodules", module(1, 41.4, 49.6, 1760.0, 0.0)), ("Online pvmodules", module(2, 41.9, 50.1, 1780.0, 0.0))]);
    let c = s(&d.join("c.sqlite"));
    // Import only revision 1 first so the project can pin it, then the full catalog.
    let b1 = backup(&d, "b1.sqlite", &[("Online pvmodules", module(1, 41.4, 49.6, 1760.0, 0.0))]);
    let c1 = s(&d.join("c1.sqlite"));
    ok("catalog_import", json!({"source": b1, "catalog": c1}));
    ok("catalog_import", json!({"source": b, "catalog": c}));
    let f = s(&d.join("p.solarcraft"));
    ok("create_project", json!({"file": f, "name": "upd", "latitude": 4.7, "longitude": -74.0, "target_kwp": 3}));
    ok("use_demo_weather", json!({"file": f}));
    ok("catalog_pin", json!({"catalog": c1, "file": f, "family": "module", "id": "m1"}));
    ok("set_fields", json!({"file": f, "edits": [{"pointer": "/arrays/0/module_id", "value": "cat-m1-v1"}]}));
    let first = ok("simulate", json!({"file": f}));
    assert!(first["annual"]["ac_kwh"].as_f64().unwrap() > 0.0);
    assert!(ok("equipment_updates", json!({"catalog": c1, "file": f}))["updates"].as_array().unwrap().is_empty(), "no newer revision in the old catalog");
    let u = ok("equipment_updates", json!({"catalog": c, "file": f}));
    let up = &u["updates"][0];
    assert_eq!((up["pinned_version"].as_i64(), up["latest_version"].as_i64()), (Some(1), Some(2)));
    assert_eq!(up["new_id"], "cat-m1-v2");
    let paths: Vec<&str> = up["changes"].as_array().unwrap().iter().map(|c| c["path"].as_str().unwrap()).collect();
    for want in ["v_mp", "v_oc", "length_m"] { assert!(paths.contains(&want), "{want} in {paths:?}"); }
    assert!(!paths.contains(&"i_sc") && !paths.contains(&"id"), "{paths:?}");
    let vmp = up["changes"].as_array().unwrap().iter().find(|c| c["path"] == "v_mp").unwrap();
    assert_eq!((vmp["old"].as_f64(), vmp["new"].as_f64()), (Some(41.4), Some(41.9)));
    assert_eq!(up["used_by"], json!(["/arrays/0/module_id/value"]));
    assert_eq!(up["locally_modified"], false, "{}", up["local_changes"]);
    // Nothing changed by listing; results are still current.
    assert!(call_ok_results(&f));
    let r = ok("apply_equipment_update", json!({"catalog": c, "file": f, "kind": "module", "id": "cat-m1-v1"}));
    assert_eq!(r["new_id"], "cat-m1-v2");
    let p = ok("get_project", json!({"file": f}));
    assert_eq!(p["arrays"][0]["module_id"]["value"], "cat-m1-v2");
    let ids: Vec<&str> = p["library"]["modules"].as_array().unwrap().iter().map(|m| m["id"].as_str().unwrap()).collect();
    assert!(ids.contains(&"cat-m1-v2") && !ids.contains(&"cat-m1-v1"), "{ids:?}");
    assert!(!call_ok_results(&f), "results must be invalid after the update");
    assert!(ok("history", json!({"file": f}))["changes"][0]["op"].as_str().unwrap().starts_with("equipment update module cat-m1-v1 v1 -> v2"));
    let second = ok("simulate", json!({"file": f}));
    assert_ne!(first["annual"]["ac_kwh"], second["annual"]["ac_kwh"]);
    assert!(ok("equipment_updates", json!({"catalog": c, "file": f}))["updates"].as_array().unwrap().is_empty());
    assert_eq!(err("apply_equipment_update", json!({"catalog": c, "file": f, "kind": "module", "id": "cat-m1-v2"}))["error"]["code"], "UP_TO_DATE");
    ok("undo", json!({"file": f})); // the simulation stores a blob only; this undoes the update
    assert_eq!(ok("get_project", json!({"file": f}))["arrays"][0]["module_id"]["value"], "cat-m1-v1");
    // Local edits block the update unless forced.
    let p = ok("get_project", json!({"file": f}));
    if p["arrays"][0]["module_id"]["value"] == "cat-m1-v1" {
        let mut rec = p["library"]["modules"].as_array().unwrap().iter().find(|m| m["id"] == "cat-m1-v1").unwrap().clone();
        rec["weight_kg"] = json!(30.0);
        ok("add_equipment", json!({"file": f, "kind": "module", "record": rec}));
        assert_eq!(err("apply_equipment_update", json!({"catalog": c, "file": f, "kind": "module", "id": "cat-m1-v1"}))["error"]["code"], "LOCAL_EDITS");
        assert!(ok("equipment_updates", json!({"catalog": c, "file": f}))["updates"][0]["locally_modified"].as_bool().unwrap());
        ok("apply_equipment_update", json!({"catalog": c, "file": f, "kind": "module", "id": "cat-m1-v1", "force": true}));
    }
    std::fs::remove_dir_all(&d).ok();
}

fn call_ok_results(f: &str) -> bool { err("results_summary", json!({"file": f}))["ok"] == json!(true) }

#[test]
fn redo_through_the_api_and_backup_restore_round_trip() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tmp("redo");
    std::env::set_var("SOLARCRAFT_CONFIG", d.join("config"));
    let f = s(&d.join("p.solarcraft"));
    ok("create_project", json!({"file": f, "name": "redo", "latitude": 4.7, "longitude": -74.0}));
    ok("set_fields", json!({"file": f, "edits": [{"pointer": "/arrays/0/tilt", "value": 11}]}));
    ok("set_fields", json!({"file": f, "edits": [{"pointer": "/arrays/0/tilt", "value": 22}]}));
    assert_eq!(ok("undo", json!({"file": f}))["redo_available"], 1);
    ok("undo", json!({"file": f}));
    assert_eq!(ok("history", json!({"file": f}))["redo_available"], 2);
    assert_eq!(ok("redo", json!({"file": f}))["redone"], true);
    assert_eq!(ok("get_project", json!({"file": f}))["arrays"][0]["tilt"]["value"], 11.0);
    ok("set_fields", json!({"file": f, "edits": [{"pointer": "/arrays/0/tilt", "value": 33}]}));
    assert_eq!(ok("redo", json!({"file": f}))["redone"], false, "a new edit clears redo");
    ok("undo", json!({"file": f}));
    assert_eq!(ok("redo", json!({"file": f}))["redone"], true);
    assert_eq!(ok("get_project", json!({"file": f}))["arrays"][0]["tilt"]["value"], 33.0);

    // Backup and restore: identical project, history and stored results.
    ok("use_demo_weather", json!({"file": f}));
    ok("simulate", json!({"file": f}));
    let bk = d.join("backup.solarcraft");
    solarcraft_app::export_copy(Path::new(&f), &bk).unwrap();
    let dest = s(&d.join("restored/r.solarcraft"));
    let r = ok("restore_backup", json!({"source": s(&bk), "file": dest}));
    assert_eq!(r["schema_version"], 2);
    for m in ["get_project", "history", "results_summary"] { assert_eq!(ok(m, json!({"file": f})), ok(m, json!({"file": dest})), "{m}"); }
    assert_eq!(err("restore_backup", json!({"source": s(&bk), "file": dest}))["error"]["code"], "DEST_EXISTS");
    assert_eq!(ok("restore_backup", json!({"source": s(&bk), "file": dest, "overwrite": true}))["file"], json!(dest));
    assert_eq!(err("restore_backup", json!({"source": s(&bk), "file": s(&bk), "overwrite": true}))["error"]["code"], "INVALID_ARGUMENT");
    // A newer project schema is refused, and so is a file that is not a project.
    let newer = d.join("newer.solarcraft");
    std::fs::copy(&bk, &newer).unwrap();
    let c = Connection::open(&newer).unwrap();
    let body: String = c.query_row("SELECT body FROM project", [], |r| r.get(0)).unwrap();
    let mut v: Value = serde_json::from_str(&body).unwrap();
    v["schema_version"] = json!(99);
    c.execute("UPDATE project SET body=?1", params![v.to_string()]).unwrap();
    drop(c);
    let target = s(&d.join("n.solarcraft"));
    assert_eq!(err("restore_backup", json!({"source": s(&newer), "file": target}))["error"]["code"], "BACKUP_TOO_NEW");
    assert!(!Path::new(&target).exists());
    std::fs::write(d.join("junk.solarcraft"), b"not a database at all, just some text").unwrap();
    assert_eq!(err("restore_backup", json!({"source": s(&d.join("junk.solarcraft")), "file": target}))["error"]["code"], "BACKUP_INVALID");
    std::fs::remove_dir_all(&d).ok();
}

#[test]
fn config_recent_defaults_templates_and_examples() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let d = tmp("cfg");
    std::env::set_var("SOLARCRAFT_CONFIG", d.join("config"));
    let f = s(&d.join("a.solarcraft"));
    // Recent list: created and opened projects, newest first, no duplicates.
    ok("create_project", json!({"file": f, "name": "Alpha", "latitude": 4.7, "longitude": -74.0}));
    let g = s(&d.join("b.solarcraft"));
    ok("create_project", json!({"file": g, "name": "Beta", "latitude": 4.7, "longitude": -74.0}));
    ok("open_project", json!({"file": f}));
    let r = ok("recent_projects", json!({}));
    let names: Vec<&str> = r["projects"].as_array().unwrap().iter().map(|p| p["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["Alpha", "Beta"]);
    std::fs::remove_file(&g).unwrap();
    assert_eq!(ok("recent_projects", json!({}))["projects"][1]["exists"], false);
    assert_eq!(ok("recent_projects", json!({"prune": true}))["projects"].as_array().unwrap().len(), 1);

    // User defaults apply to new projects only; bad values are rejected before saving.
    assert_eq!(err("set_user_defaults", json!({"defaults": {"albedo": "x"}}))["error"]["code"], "INVALID_ARGUMENT");
    assert_eq!(err("set_user_defaults", json!({"defaults": {"losses": {"nonsense": 1}}}))["error"]["code"], "INVALID_VALUE");
    ok("set_user_defaults", json!({"defaults": {"albedo": 0.31, "losses": {"soiling_pct": 4.5}, "economics": {"discount_rate_pct": 7.5}, "report_language": "es", "mode": "detailed"}}));
    ok("set_user_defaults", json!({"defaults": {"losses": {"lid_pct": 0.5}}}));
    let dflt = ok("user_defaults", json!({}))["defaults"].clone();
    assert_eq!(dflt["losses"], json!({"soiling_pct": 4.5, "lid_pct": 0.5}));
    let h = s(&d.join("c.solarcraft"));
    let p = ok("create_project", json!({"file": h, "name": "Gamma", "latitude": 40.0, "longitude": -3.7}));
    assert_eq!(p["site"]["albedo"]["value"], 0.31);
    assert_eq!(p["losses"]["soiling_pct"]["value"], 4.5);
    assert_eq!(p["economics"]["discount_rate_pct"], 7.5);
    assert_eq!(p["mode"], "detailed");
    assert_eq!(ok("get_project", json!({"file": f}))["site"]["albedo"]["value"], 0.2, "existing projects are untouched");
    ok("set_user_defaults", json!({"defaults": {"albedo": null, "report_language": null}}));
    assert!(ok("user_defaults", json!({}))["defaults"].get("albedo").is_none());

    // Templates: design only, no weather / customer / results; the new project matches the design.
    ok("use_demo_weather", json!({"file": h}));
    ok("set_fields", json!({"file": h, "edits": [{"pointer": "/customer/name", "value": "Private Person"}, {"pointer": "/arrays/0/tilt", "value": 17}, {"pointer": "/tariff/import_price", "value": 0.41}]}));
    ok("set_section", json!({"file": h, "section": "loads", "value": {"profile": {"kind": "synthetic", "profile": "office"}, "annual_kwh": 9000, "critical_fraction": 0.2}}));
    ok("simulate", json!({"file": h}));
    let t = ok("save_template", json!({"file": h, "name": "Company standard", "description": "17 degree office roof"}));
    assert!(Path::new(t["file"].as_str().unwrap()).starts_with(d.join("config/templates")));
    let text = std::fs::read_to_string(t["file"].as_str().unwrap()).unwrap();
    assert!(!text.contains("Private Person"), "no customer data");
    assert_eq!(err("save_template", json!({"file": h, "name": "Company standard"}))["error"]["code"], "TEMPLATE_EXISTS");
    let list = ok("list_templates", json!({}));
    assert_eq!(list["templates"][0]["name"], "Company standard");
    assert_eq!(list["templates"][0]["usable"], true);
    let n = s(&d.join("n.solarcraft"));
    let created = ok("create_from_template", json!({"template": "company-standard", "file": n, "name": "From template", "latitude": 6.2, "longitude": -75.6}));
    let np = &created["project"];
    assert_eq!(np["name"]["value"], "From template");
    assert_eq!(np["site"]["latitude"]["value"], 6.2);
    assert_eq!(np["arrays"][0]["tilt"]["value"], 17.0);
    assert_eq!(np["tariff"]["import_price"], 0.41);
    assert_eq!(np["loads"]["annual_kwh"], 9000.0);
    assert!(np["weather"].is_null() && np["customer"]["name"] == "");
    assert_ne!(np["id"], ok("get_project", json!({"file": h}))["id"]);
    assert_eq!(err("simulate", json!({"file": n}))["error"]["code"], "WEATHER_MISSING");
    assert_eq!(ok("recent_projects", json!({}))["projects"][0]["name"], "From template");
    // Custom folder, a newer template is refused, delete.
    let custom = s(&d.join("shared"));
    ok("save_template", json!({"file": h, "name": "Shared", "dir": custom}));
    let tf = d.join("shared/shared.sctemplate.json");
    let mut doc: Value = serde_json::from_str(&std::fs::read_to_string(&tf).unwrap()).unwrap();
    doc["template_version"] = json!(9);
    std::fs::write(&tf, doc.to_string()).unwrap();
    assert_eq!(ok("list_templates", json!({"dir": custom}))["templates"][0]["usable"], false);
    assert_eq!(err("create_from_template", json!({"template": "shared", "dir": custom, "file": s(&d.join("z.solarcraft")), "name": "z", "latitude": 1, "longitude": 1}))["error"]["code"], "TEMPLATE_TOO_NEW");
    ok("delete_template", json!({"id": "company-standard"}));
    assert!(ok("list_templates", json!({}))["templates"].as_array().unwrap().is_empty());

    // Examples: listed, created from code, valid and simulatable offline.
    assert_eq!(ok("example_projects", json!({}))["examples"].as_array().unwrap().len(), 3);
    let ex = s(&d.join("examples"));
    let made = ok("example_projects", json!({"dir": ex}));
    assert_eq!(made["created"].as_array().unwrap().len(), 3);
    assert_eq!(err("example_projects", json!({"dir": ex}))["error"]["code"], "DEST_EXISTS");
    for c in made["created"].as_array().unwrap() {
        assert_eq!(c["errors"], 0, "{c}");
        let r = ok("simulate", json!({"file": c["file"]}));
        assert!(r["annual"]["ac_kwh"].as_f64().unwrap() > 1000.0, "{c}: {r}");
    }
    std::fs::remove_dir_all(&d).ok();
}
