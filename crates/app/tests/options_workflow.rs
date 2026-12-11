//! Options document, autosave and recovery, shared libraries, catalog categories, diagnostics with
//! app-data migration, and the consumption database through the JSON API (PRJ-018, PRJ-007, CAT-003,
//! CAT-013, CAT-012, STO-015). One test: the configuration folder is process-wide.
use serde_json::{json, Value};
use solarcraft_app::api::invoke_json;
use std::io::Read;

fn call(m: &str, p: Value) -> Value { serde_json::from_str(&invoke_json(&json!({"method": m, "params": p}).to_string(), &mut |_| true)).unwrap() }
fn ok(m: &str, p: Value) -> Value { let r = call(m, p); assert_eq!(r["ok"], json!(true), "{m}: {r}"); r["result"].clone() }
fn code(m: &str, p: Value) -> String { let r = call(m, p); assert_eq!(r["ok"], json!(false), "{m} should fail: {r}"); r["error"]["code"].as_str().unwrap().to_string() }

fn zip_entries(path: &std::path::Path) -> std::collections::BTreeMap<String, String> {
    let mut z = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    (0..z.len()).map(|i| { let mut f = z.by_index(i).unwrap(); let mut s = String::new(); f.read_to_string(&mut s).unwrap(); (f.name().unwrap().to_string(), s) }).collect()
}

fn heat_pump(id: &str, model: &str, kw: f64) -> Value {
    json!({"id": id, "manufacturer": "Acme", "model": model, "hp_type": "air_water", "rated_heating_kw": kw, "cop_a7w35": 4.1, "cop_curve": [[-7.0, 2.8], [7.0, 4.1]]})
}

#[test]
fn options_recovery_libraries_categories_diagnostics_and_consumption() {
    let dir = std::env::temp_dir().join(format!("sc-options-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("config");
    std::env::set_var("SOLARCRAFT_CONFIG", &config);
    std::env::set_var("SOLARCRAFT_LIBRARY", dir.join("mine.sqlite"));
    let before = dir.join("before.solarcraft");
    ok("create_project", json!({"file": before, "name": "Before options", "latitude": 3.4516, "longitude": -76.532, "target_kwp": 3}));

    // ---- PRJ-018: one options document, validated, persisted, seeding new projects only.
    let s = ok("ui_settings", json!({}));
    assert_eq!(s["settings"]["autosave_interval_s"], 60);
    assert_eq!(s["settings"]["diagnostics_level"], "errors");
    assert_eq!(s["settings"]["library_folders"], json!([]));
    for (p, what) in [(json!({"autosave_interval_s": 3}), "interval"), (json!({"autosave_interval_s": 4000}), "interval"), (json!({"currency": "EURO"}), "currency"), (json!({"diagnostics_level": "loud"}), "level"),
        (json!({"default_models": {"iam": {"type": "nonsense"}}}), "model"), (json!({"default_models": {"bogus": 1}}), "model key"), (json!({"library_folders": "x"}), "folders"),
        (json!({"shared_library_path": ""}), "path"), (json!({"colour": "blue"}), "unknown key")] {
        assert_eq!(code("set_ui_settings", p), "INVALID_ARGUMENT", "{what}");
    }
    let libs_a = dir.join("team-a");
    let shared = dir.join("shared");
    let s = ok("set_ui_settings", json!({"language": "de", "unit_system": "imperial", "currency": "usd", "autosave_interval_s": 5, "diagnostics_level": "verbose",
        "default_models": {"diffuse_model": "erbs", "iam": {"type": "martin_ruiz"}, "cell_temperature": {"type": "noct"}},
        "library_folders": [libs_a, libs_a], "shared_library_path": shared, "shared_library_writable": false}));
    assert_eq!(s["settings"]["currency"], "USD");
    assert_eq!(s["settings"]["library_folders"].as_array().unwrap().len(), 1, "duplicates collapse");
    assert!(s["saved_keys"].as_array().unwrap().contains(&json!("language")));
    assert_eq!(ok("ui_settings", json!({}))["settings"]["default_models"]["diffuse_model"], "erbs");
    let after = dir.join("after.solarcraft");
    ok("create_project", json!({"file": after, "name": "After options", "latitude": 3.4516, "longitude": -76.532, "target_kwp": 3}));
    let (pb, pa) = (ok("get_project", json!({"file": before})), ok("get_project", json!({"file": after})));
    assert_eq!(pa["tariff"]["currency"], "USD");
    assert_ne!(pb["tariff"]["currency"], "USD", "existing projects are not touched");
    assert_eq!(pa["simulation"]["diffuse_model"], "erbs");
    assert_eq!(pb["simulation"].get("diffuse_model"), None);
    ok("set_ui_settings", json!({"currency": null, "default_models": null, "diagnostics_level": "errors"}));
    assert_eq!(ok("ui_settings", json!({}))["settings"]["currency"], Value::Null);

    // ---- PRJ-007: session markers, snapshots, unclean-exit recovery.
    let session = ok("autosave_session_open", json!({"file": before}));
    assert_eq!(session["autosave_interval_s"], 5);
    let sid = session["session"].as_str().unwrap().to_string();
    ok("set_fields", json!({"file": before, "edits": [{"pointer": "/arrays/0/tilt", "value": 11.0}]}));
    let t1 = ok("autosave_tick", json!({"session": sid, "force": true}));
    assert!(t1["snapshot"]["id"].is_string());
    let first_snapshot = t1["snapshot"]["id"].as_str().unwrap().to_string();
    assert!(ok("autosave_tick", json!({"session": sid, "force": true}))["snapshot"].is_null(), "no new snapshot for an unchanged project");
    ok("set_fields", json!({"file": before, "edits": [{"pointer": "/arrays/0/tilt", "value": 22.0}]}));
    assert!(ok("autosave_tick", json!({"session": sid, "force": true}))["snapshot"]["id"].is_string());
    assert_eq!(ok("recovery_list", json!({}))["recoverable"].as_array().unwrap().len(), 0, "this process is alive");
    // Simulate an unclean exit: the marker's process is gone.
    let marker = config.join("sessions").join(format!("{sid}.json"));
    let mut m: Value = serde_json::from_str(&std::fs::read_to_string(&marker).unwrap()).unwrap();
    m["pid"] = json!(2_147_483_000u32);
    std::fs::write(&marker, m.to_string()).unwrap();
    let rec = ok("recovery_list", json!({"stale_after_s": 1}));
    let row = &rec["recoverable"][0];
    assert_eq!(row["integrity"], "ok");
    assert_eq!(row["opens"], true);
    assert_eq!(row["snapshots"].as_array().unwrap().len(), 2);
    assert!(row["last_change"]["op"].as_str().unwrap().contains("/arrays/0/tilt"));
    let recovered = dir.join("recovered.solarcraft");
    let r = ok("recovery_restore", json!({"session": sid, "snapshot": first_snapshot, "dest": recovered}));
    assert_eq!(r["restored"], "snapshot");
    assert_eq!(ok("get_project", json!({"file": recovered}))["arrays"][0]["tilt"]["value"], 11.0);
    assert_eq!(ok("get_project", json!({"file": before}))["arrays"][0]["tilt"]["value"], 22.0, "the project file keeps its last committed state");
    assert_eq!(ok("recovery_list", json!({}))["recoverable"].as_array().unwrap().len(), 0);
    let s2 = ok("autosave_session_open", json!({"file": before}))["session"].as_str().unwrap().to_string();
    ok("autosave_session_close", json!({"session": s2}));
    assert!(!config.join("sessions").join(format!("{s2}.json")).exists());
    assert_eq!(code("autosave_tick", json!({"session": "../x"})), "INVALID_ARGUMENT");

    // ---- CAT-013: categories through the library, search, and both exchange formats.
    let schemas = ok("category_schemas", json!({}));
    assert_eq!(schemas["categories"].as_array().unwrap().len(), 10);
    assert_eq!(code("library_save", json!({"kind": "heat_pump", "record": {"id": "bad", "model": "x", "hp_type": "air_water", "rated_heating_kw": -1, "cop_a7w35": 4}})), "EQUIPMENT_INVALID");
    ok("library_save", json!({"kind": "heat_pump", "record": heat_pump("hp-8", "AW 8", 8.0)}));
    ok("library_save", json!({"kind": "heat_pump", "record": heat_pump("hp-14", "AW 14", 14.0)}));
    ok("library_save", json!({"kind": "fuse", "record": {"id": "fu-15", "manufacturer": "Acme", "model": "PV 15", "rated_current_a": 15, "rated_voltage_v": 1500, "fuse_class": "gPV"}}));
    ok("library_save", json!({"kind": "cable", "record": {"id": "cb-6", "manufacturer": "Acme", "model": "Solar 6", "conductor": "copper", "cross_section_mm2": 6}}));
    let big = ok("category_search", json!({"category": "heat_pump", "filters": {"rated_heating_kw": {"min": 10}}}));
    assert_eq!(big["items"].as_array().unwrap().len(), 1);
    assert_eq!(big["items"][0]["id"], "hp-14");
    assert_eq!(ok("category_search", json!({"filters": {"conductor": "COPPER"}}))["items"].as_array().unwrap().len(), 1);
    assert_eq!(ok("category_search", json!({"query": "acme"}))["items"].as_array().unwrap().len(), 4);
    assert_eq!(code("category_search", json!({"category": "module"})), "INVALID_ARGUMENT");
    assert_eq!(code("library_pin", json!({"file": before, "kind": "heat_pump", "id": "hp-8"})), "NOT_PINNABLE");
    for (fmt, kind) in [("json", None), ("csv", Some("heat_pump"))] {
        let out = dir.join(format!("export.{fmt}"));
        ok("library_export", json!({"output": out, "format": fmt, "kind": kind}));
        let other = dir.join(format!("other-{fmt}.sqlite"));
        let imp = ok("library_import_data", json!({"library": other, "source": out}));
        assert!(imp["errors"].as_array().unwrap().is_empty(), "{fmt}: {imp}");
        let got = ok("library_get", json!({"library": other, "kind": "heat_pump", "id": "hp-14"}));
        assert_eq!(got["record"]["rated_heating_kw"], 14.0, "{fmt}");
        assert_eq!(got["record"]["cop_curve"], json!([[-7.0, 2.8], [7.0, 4.1]]), "{fmt}");
        assert_eq!(got["record"]["hp_type"], "air_water");
        assert_eq!(ok("library_count", json!({"library": other}))["kinds"].as_array().unwrap().iter().filter(|k| k["kind"] == "heat_pump").count(), 1);
    }

    // ---- CAT-003: two library folders and a shared library, source tags, conflicts, publish rules.
    let team_lib = libs_a.join("colleague.sqlite");
    ok("library_save", json!({"library": team_lib, "kind": "heat_pump", "record": heat_pump("hp-8", "AW 8 colleague edit", 8.0)}));
    ok("library_save", json!({"library": team_lib, "kind": "boiler", "record": {"id": "bo-1", "manufacturer": "Acme", "model": "Gas 20", "fuel": "gas", "rated_kw": 20, "efficiency": 0.97}}));
    let shared_lib = shared.join("library.sqlite");
    ok("library_save", json!({"library": shared_lib, "kind": "hot_water_tank", "record": {"id": "t-300", "manufacturer": "Acme", "model": "DHW 300", "volume_l": 300}}));
    ok("set_ui_settings", json!({"library_folders": [libs_a], "shared_library_path": shared, "shared_library_writable": false}));
    let merged = ok("library_search_merged", json!({"query": "acme"}));
    let tags: Vec<String> = merged["items"].as_array().unwrap().iter().map(|i| i["source_tag"].as_str().unwrap().to_string()).collect();
    assert!(tags.contains(&"local".to_string()) && tags.contains(&"shared".to_string()) && tags.iter().any(|t| t.starts_with("folder:")), "{tags:?}");
    let hp8 = merged["items"].as_array().unwrap().iter().find(|i| i["id"] == "hp-8").unwrap();
    assert_eq!(hp8["conflict"], true, "same id, different content in two libraries is flagged");
    assert_eq!(hp8["alternatives"].as_array().unwrap().len(), 1);
    assert!(ok("category_search", json!({"category": "boiler"}))["items"][0]["library"].as_str().unwrap().starts_with("folder:"));
    assert_eq!(code("shared_library_publish", json!({"kind": "heat_pump", "id": "hp-14"})), "SHARED_READ_ONLY");
    ok("set_ui_settings", json!({"shared_library_writable": true}));
    assert_eq!(ok("shared_library_publish", json!({"kind": "heat_pump", "id": "hp-14"}))["published"], true);
    assert_eq!(ok("shared_library_publish", json!({"kind": "heat_pump", "id": "hp-14"}))["published"], false, "unchanged records are not republished");
    assert_eq!(ok("shared_library_status", json!({}))["shared"]["writable"], true);
    assert!(ok("shared_library_pull", json!({"kind": "boiler", "id": "bo-1"}))["pulled_from"].as_str().unwrap().starts_with("folder:"));
    assert_eq!(ok("library_get", json!({"kind": "boiler", "id": "bo-1"}))["source"], "shared");
    // A newer, different shared record blocks a plain publish.
    ok("library_save", json!({"library": shared_lib, "kind": "heat_pump", "record": heat_pump("hp-14", "AW 14 edited by a colleague", 14.0)}));
    let c = rusqlite::Connection::open(&shared_lib).unwrap();
    c.execute("UPDATE item SET updated_unix = updated_unix + 1000 WHERE id='hp-14'", []).unwrap();
    drop(c);
    assert_eq!(code("shared_library_publish", json!({"kind": "heat_pump", "id": "hp-14"})), "CONFLICT");
    assert_eq!(ok("shared_library_publish", json!({"kind": "heat_pump", "id": "hp-14", "force": true}))["forced"], true);

    // ---- STO-015: consumption profiles, built-in and user, through one API.
    let csv = dir.join("house.csv");
    std::fs::write(&csv, (0..8760).map(|h| format!("{}\n", 0.2 + (h % 24) as f64 / 40.0)).collect::<String>()).unwrap();
    let prof = ok("consumption_import", json!({"source": csv, "name": "House A", "category": "residential", "country": "CO", "tags": "metered, weekday"}));
    let pid = prof["id"].as_str().unwrap().to_string();
    let list = ok("consumption_list", json!({"query": "metered"}));
    assert_eq!(list["profiles"].as_array().unwrap().len(), 1);
    assert_eq!(ok("consumption_list", json!({"category": "residential"}))["profiles"].as_array().unwrap().len(), 2, "built-in residential and the user profile");
    let applied = ok("consumption_apply", json!({"file": before, "id": pid}));
    assert_eq!(applied["values"], 8760);
    assert_eq!(ok("get_project", json!({"file": before}))["loads"]["profile"]["kind"], "series");
    let built = ok("consumption_apply", json!({"file": before, "id": "builtin:office", "annual_kwh": 12000}));
    assert_eq!(built["kind"], "synthetic");
    assert_eq!(ok("get_project", json!({"file": before}))["loads"]["profile"]["profile"], "office");
    assert_eq!(code("consumption_delete", json!({"id": "builtin:flat"})), "INVALID_ARGUMENT");
    let out = dir.join("house-export.csv");
    ok("consumption_export", json!({"id": pid, "output": out}));
    let again = ok("consumption_import", json!({"source": out, "profiles": dir.join("second.sqlite")}));
    assert_eq!(again["sha256"], prof["sha256"]);
    assert_eq!(again["name"], "House A");

    // ---- CAT-012: error log, support bundle without customer data, then with.
    ok("set_ui_settings", json!({"diagnostics_level": "errors"}));
    let _ = call("get_project", json!({"file": dir.join("Secret Customer.solarcraft")}));
    let errs = ok("diagnostics_errors", json!({}));
    assert!(errs["errors"].as_array().unwrap().iter().any(|e| e["method"] == "get_project"));
    let bundle = dir.join("support.zip");
    let r = ok("diagnostics", json!({"output": bundle, "file": before}));
    assert_eq!(r["includes_customer_data"], false);
    let files = zip_entries(&bundle);
    for name in ["manifest.json", "settings.json", "library.json", "catalog.json", "app_data.json", "store.json", "errors.json"] { assert!(files.contains_key(name), "{name}"); }
    let all: String = files.values().cloned().collect();
    assert!(!all.contains("Secret Customer") && !all.contains("Before options") && !all.contains("before.solarcraft"), "no customer data by default");
    let store: Value = serde_json::from_str(&files["store.json"]).unwrap();
    assert_eq!(store["integrity"], "ok");
    let manifest: Value = serde_json::from_str(&files["manifest.json"]).unwrap();
    assert_eq!(manifest["versions"]["project_schema"], solarcraft_model::SCHEMA_VERSION);
    assert_eq!(code("diagnostics", json!({"output": bundle})), "FILE_EXISTS");
    let full = dir.join("support-full.zip");
    ok("diagnostics", json!({"output": full, "file": before, "include_customer_data": true}));
    let all_full: String = zip_entries(&full).values().cloned().collect();
    assert!(all_full.contains("Before options") && all_full.contains("Secret Customer"));
    ok("set_ui_settings", json!({"diagnostics_level": "off"}));
    ok("diagnostics_clear_errors", json!({}));
    let _ = call("get_project", json!({"file": dir.join("nowhere.solarcraft")}));
    assert!(ok("diagnostics_errors", json!({}))["errors"].as_array().unwrap().is_empty(), "level off records nothing");

    // App-data migration from layout 1 (a folder without layout.json) and refusal of a newer layout.
    let old = dir.join("old-config");
    std::fs::create_dir_all(old.join("report_templates")).unwrap();
    std::fs::write(old.join("ui_settings.json"), r#"{"language": "fr", "unit_system": "imperial", "autosave_interval_s": "often"}"#).unwrap();
    std::fs::write(old.join("recent.json"), r#"{"projects": []}"#).unwrap();
    std::fs::write(old.join("report_templates/acme.json"), "{}").unwrap();
    std::env::set_var("SOLARCRAFT_CONFIG", &old);
    let st = ok("app_data_status", json!({}));
    assert_eq!((st["layout_version"].as_u64(), st["needs_migration"].as_bool()), (Some(1), Some(true)));
    let mig = ok("app_data_migrate", json!({}));
    assert_eq!((mig["from"].as_u64(), mig["to"].as_u64(), mig["migrated"].as_bool()), (Some(1), Some(2), Some(true)));
    assert!(std::path::Path::new(mig["backup"].as_str().unwrap()).join("ui_settings.json").is_file());
    assert!(std::path::Path::new(mig["backup"].as_str().unwrap()).join("report_templates/acme.json").is_file());
    let s = ok("ui_settings", json!({}));
    assert_eq!(s["settings"]["language"], "fr");
    assert_eq!(s["settings"]["unit_system"], "imperial");
    assert_eq!(s["settings"]["autosave_interval_s"], 60, "an invalid value was set aside, not kept");
    assert!(old.join("ui_settings.json.invalid").is_file());
    assert!(old.join("logs").is_dir() && old.join("sessions").is_dir() && old.join("autosave").is_dir());
    assert_eq!(ok("app_data_status", json!({}))["layout_version"], 2);
    assert_eq!(ok("app_data_migrate", json!({}))["migrated"], false);
    std::fs::write(old.join("layout.json"), r#"{"layout_version": 99}"#).unwrap();
    assert_eq!(code("app_data_migrate", json!({})), "APP_DATA_TOO_NEW");
    std::fs::remove_dir_all(&dir).ok();
}
