// SPDX-License-Identifier: GPL-3.0-or-later
//! Project housekeeping that lives outside any one project file: the per-user configuration
//! folder (recent projects, defaults for new projects, templates), SolarCraft's own example
//! projects, and backup restore.
//!
//! The configuration folder is `SOLARCRAFT_CONFIG` if set, else the platform's per-user
//! configuration directory (`~/.config/solarcraft`, `~/Library/Application Support/SolarCraft`,
//! `%APPDATA%\SolarCraft`). The MCP server points it into its workspace so an agent never
//! touches the user's own files. Writes are best effort: an unwritable folder never blocks
//! opening or creating a project.
use crate::{e, open, Result};
use serde_json::{json, Value};
use solarcraft_model::{Project, SCHEMA_VERSION};
use solarcraft_store::Store;
use std::path::{Path, PathBuf};

fn now() -> i64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) }

pub fn config_dir() -> PathBuf {
    if let Ok(p) = std::env::var("SOLARCRAFT_CONFIG") { return PathBuf::from(p); }
    let home = std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).unwrap_or_else(|_| ".".into());
    if cfg!(target_os = "macos") { PathBuf::from(&home).join("Library/Application Support/SolarCraft") }
    else if cfg!(windows) { std::env::var("APPDATA").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(&home)).join("SolarCraft") }
    else { std::env::var("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(&home).join(".config")).join("solarcraft") }
}

fn read_json(p: &Path) -> Value { std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({})) }

fn write_json(p: &Path, v: &Value) -> Result<()> {
    if let Some(d) = p.parent() { std::fs::create_dir_all(d).map_err(|x| e("FILE_WRITE", format!("{}: {x}", d.display())))?; }
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(v).unwrap_or_default()).map_err(|x| e("FILE_WRITE", format!("{}: {x}", tmp.display())))?;
    std::fs::rename(&tmp, p).map_err(|x| e("FILE_WRITE", format!("{}: {x}", p.display())))
}

// ---------------------------------------------------------------- recent projects (PRJ-009)

const RECENT_MAX: usize = 25;
fn recent_file() -> PathBuf { config_dir().join("recent.json") }

/// Remember a project that was opened or created. Temporary files are not listed unless a
/// configuration folder was chosen explicitly (tests and scripts).
pub fn record_recent(path: &Path, name: &str) {
    let full = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    if std::env::var_os("SOLARCRAFT_CONFIG").is_none() && full.starts_with(std::env::temp_dir().canonicalize().unwrap_or_else(|_| std::env::temp_dir())) { return; }
    let f = recent_file();
    let mut doc = read_json(&f);
    let key = full.display().to_string();
    let mut list: Vec<Value> = doc["projects"].as_array().cloned().unwrap_or_default();
    list.retain(|x| x["path"].as_str() != Some(&key));
    list.insert(0, json!({"path": key, "name": name, "opened_unix": now()}));
    list.truncate(RECENT_MAX);
    doc["projects"] = Value::Array(list);
    let _ = write_json(&f, &doc);
}

/// Most recently opened or created projects, newest first. With `prune`, entries whose file is gone are removed.
pub fn recent_projects(limit: usize, prune: bool) -> Result<Value> {
    let f = recent_file();
    let mut doc = read_json(&f);
    let mut list: Vec<Value> = doc["projects"].as_array().cloned().unwrap_or_default();
    for x in &mut list { let exists = x["path"].as_str().is_some_and(|p| Path::new(p).is_file()); x["exists"] = json!(exists); }
    if prune && list.iter().any(|x| x["exists"] == json!(false)) {
        list.retain(|x| x["exists"] == json!(true));
        let stored: Vec<Value> = list.iter().map(|x| json!({"path": x["path"], "name": x["name"], "opened_unix": x["opened_unix"]})).collect();
        doc["projects"] = Value::Array(stored);
        write_json(&f, &doc)?;
    }
    list.truncate(limit.clamp(1, RECENT_MAX));
    Ok(json!({"projects": list, "file": f}))
}

pub fn clear_recent() -> Result<Value> {
    let f = recent_file();
    let mut doc = read_json(&f);
    doc["projects"] = json!([]);
    write_json(&f, &doc)?;
    Ok(json!({"cleared": true}))
}

/// Open a project (loads it and updates the recent list).
pub fn open_project(path: &Path) -> Result<Project> {
    let p = crate::get_project(path)?;
    record_recent(path, &p.name.value);
    Ok(p)
}

// ---------------------------------------------------------------- user defaults (PRJ-004)

fn defaults_file() -> PathBuf { config_dir().join("defaults.json") }
const DEFAULT_KEYS: [&str; 10] = ["albedo", "losses", "economics", "tariff", "simulation", "grid", "fields", "mode", "report_language", "templates_dir"];

pub fn user_defaults() -> Value { read_json(&defaults_file()) }

/// Project field edits (JSON pointer, value) a defaults document stands for.
fn default_edits(d: &Value) -> Vec<(String, Value)> {
    let mut out = vec![];
    if let Some(a) = d.get("albedo").filter(|v| v.is_number()) { out.push(("/site/albedo".into(), a.clone())); }
    for (section, prefix) in [("losses", "/losses"), ("economics", "/economics"), ("tariff", "/tariff"), ("simulation", "/simulation"), ("grid", "/grid")] {
        if let Some(m) = d.get(section).and_then(Value::as_object) { for (k, v) in m { out.push((format!("{prefix}/{k}"), v.clone())); } }
    }
    if let Some(m) = d.get("fields").and_then(Value::as_object) { for (k, v) in m { out.push((k.clone(), v.clone())); } }
    out
}

/// Apply the user's defaults to a new project; returns the pointers that were applied.
/// A default that no longer fits the model is skipped rather than blocking the new project.
pub fn apply_defaults(p: &mut Project, d: &Value) -> Vec<String> {
    let mut applied = vec![];
    for (ptr, v) in default_edits(d) { if p.set_by_pointer(&ptr, v).is_ok() { applied.push(ptr); } }
    if let Some(m) = d.get("mode").and_then(Value::as_str) {
        match m { "easy" => p.set_mode(solarcraft_model::DesignMode::Easy), "detailed" => p.set_mode(solarcraft_model::DesignMode::Detailed), _ => {} }
        applied.push("mode".into());
    }
    applied
}

/// Merge `patch` into the stored defaults (a `null` value removes a key; `replace` starts empty).
/// Every default is checked against a scratch project before anything is saved.
pub fn set_user_defaults(patch: &Value, replace: bool) -> Result<Value> {
    let obj = patch.as_object().ok_or_else(|| e("INVALID_ARGUMENT", "defaults must be an object"))?;
    if let Some(k) = obj.keys().find(|k| !DEFAULT_KEYS.contains(&k.as_str())) { return Err(e("INVALID_ARGUMENT", format!("unknown default '{k}'; use {}", DEFAULT_KEYS.join(", ")))); }
    let mut cur = if replace { json!({}) } else { user_defaults() };
    let m = cur.as_object_mut().unwrap();
    for (k, v) in obj {
        if v.is_null() { m.remove(k); continue; }
        match k.as_str() {
            "albedo" if !v.is_number() => return Err(e("INVALID_ARGUMENT", "albedo must be a number")),
            "losses" | "economics" | "tariff" | "simulation" | "grid" | "fields" if !v.is_object() => return Err(e("INVALID_ARGUMENT", format!("{k} must be an object"))),
            "mode" if !matches!(v.as_str(), Some("easy" | "detailed")) => return Err(e("INVALID_ARGUMENT", "mode must be easy or detailed")),
            "report_language" if solarcraft_report::i18n::Lang::parse(v.as_str().unwrap_or("")).is_none() => return Err(e("INVALID_ARGUMENT", "report_language must be en, es, de, pt-BR, fr, it, pl, cs or tr")),
            "templates_dir" if !v.is_string() => return Err(e("INVALID_ARGUMENT", "templates_dir must be a path")),
            _ => {}
        }
        // Object sections merge key by key so a patch can change one loss without restating the rest.
        match (m.get_mut(k), v) {
            (Some(Value::Object(old)), Value::Object(new)) if k != "fields" || !replace => { for (kk, vv) in new { if vv.is_null() { old.remove(kk); } else { old.insert(kk.clone(), vv.clone()); } } }
            _ => { m.insert(k.clone(), v.clone()); }
        }
    }
    let mut scratch = Project::new("scratch", "scratch", 4.711, -74.072);
    for (ptr, v) in default_edits(&cur) { scratch.set_by_pointer(&ptr, v).map_err(|x| e("INVALID_VALUE", format!("{ptr}: {x}")))?; }
    write_json(&defaults_file(), &cur)?;
    Ok(json!({"defaults": cur, "file": defaults_file()}))
}

/// The report language to use when none is given: the user's default, else English.
pub fn default_report_language() -> String { user_defaults()["report_language"].as_str().unwrap_or("en").to_string() }

// ---------------------------------------------------------------- templates (PRJ-004)

pub const TEMPLATE_SCHEMA: &str = "solarcraft-template/1";
const TEMPLATE_VERSION: u32 = 1;

/// Folder holding templates: the `dir` argument, `SOLARCRAFT_TEMPLATES`, the defaults' `templates_dir`, else `<config>/templates`.
pub fn templates_dir(dir: Option<&Path>) -> PathBuf {
    if let Some(d) = dir { return d.to_path_buf(); }
    if let Ok(p) = std::env::var("SOLARCRAFT_TEMPLATES") { return PathBuf::from(p); }
    if let Some(p) = user_defaults()["templates_dir"].as_str() { return PathBuf::from(p); }
    config_dir().join("templates")
}

fn slug(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_alphanumeric() { c.to_lowercase().next().unwrap_or(c) } else { '-' }).collect();
    let t = t.split('-').filter(|x| !x.is_empty()).collect::<Vec<_>>().join("-");
    if t.is_empty() { "template".into() } else { t }
}

fn is_hash(s: &str) -> bool { s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()) }

/// Remove every reference to a project blob (imported load or price series) and return where they were.
fn scrub_blobs(v: &mut Value, path: &str, scrubbed: &mut Vec<String>) -> bool {
    match v {
        Value::Object(m) => {
            if m.get("blob").and_then(Value::as_str).is_some_and(is_hash) { return true; }
            let keys: Vec<String> = m.keys().cloned().collect();
            for k in keys {
                let child = format!("{path}/{k}");
                if scrub_blobs(m.get_mut(&k).unwrap(), &child, scrubbed) {
                    scrubbed.push(child);
                    m.insert(k.clone(), if k == "profile" { json!({"kind": "none"}) } else { Value::Null });
                }
            }
            false
        }
        Value::Array(a) => {
            let mut i = 0;
            let mut idx = 0;
            while i < a.len() {
                let child = format!("{path}/{idx}");
                let before = scrubbed.len();
                scrub_blobs(&mut a[i], &child, scrubbed);
                // A list entry whose own series was removed (consumer loads) is dropped with it.
                if scrubbed.len() > before && a[i].get("profile").is_some_and(|p| p["kind"] == "none") && a[i].get("annual_kwh").is_some() && path.ends_with("consumer_loads") { a.remove(i); } else { i += 1; }
                idx += 1;
            }
            false
        }
        _ => false,
    }
}

/// The design of a project without results, weather, customer data, photos or site-specific
/// geometry: what a template carries.
fn design_only(p: &Project, include_scene: bool) -> Result<(Value, Vec<String>)> {
    let mut q = p.clone();
    q.weather = None;
    q.weather_years.clear();
    q.customer = Default::default();
    q.roof_photos.clear();
    q.report.pictures.clear();
    q.variants.clear();
    q.site.horizon = None;
    for a in &mut q.arrays { a.archived_shading = None; a.site_shade = None; }
    if !include_scene { q.scene = None; q.use_archived_scene_shading = false; for a in &mut q.arrays { a.roof = None; } }
    let mut v = serde_json::to_value(&q).map_err(|x| e("TEMPLATE", x))?;
    let mut scrubbed = vec![];
    scrub_blobs(&mut v, "", &mut scrubbed);
    let _: Project = serde_json::from_value(v.clone()).map_err(|x| e("TEMPLATE", format!("the design cannot be stored as a template: {x}")))?;
    Ok((v, scrubbed))
}

/// Save the project's design as a template in the templates folder.
pub fn save_template(project: &Path, name: &str, description: &str, dir: Option<&Path>, include_scene: bool, overwrite: bool) -> Result<Value> {
    if name.trim().is_empty() { return Err(e("INVALID_ARGUMENT", "a template needs a name")); }
    let (_, p) = open(project)?;
    let (design, scrubbed) = design_only(&p, include_scene)?;
    let folder = templates_dir(dir);
    std::fs::create_dir_all(&folder).map_err(|x| e("FILE_WRITE", format!("{}: {x}", folder.display())))?;
    let id = slug(name);
    let file = folder.join(format!("{id}.sctemplate.json"));
    if file.exists() && !overwrite { return Err(e("TEMPLATE_EXISTS", format!("template '{id}' exists; pass overwrite=true to replace it"))); }
    let doc = json!({"schema": TEMPLATE_SCHEMA, "template_version": TEMPLATE_VERSION, "name": name.trim(), "description": description, "created_unix": now(), "solarcraft_schema_version": SCHEMA_VERSION,
        "includes_scene": include_scene && p.scene.is_some(), "removed_series": scrubbed, "project": design});
    write_json(&file, &doc)?;
    Ok(json!({"id": id, "name": name.trim(), "file": file, "removed_series": doc["removed_series"], "includes_scene": doc["includes_scene"]}))
}

pub fn list_templates(dir: Option<&Path>) -> Result<Value> {
    let folder = templates_dir(dir);
    let mut out = vec![];
    if let Ok(rd) = std::fs::read_dir(&folder) {
        for f in rd.filter_map(|x| x.ok()).map(|x| x.path()) {
            let Some(id) = f.file_name().and_then(|n| n.to_str()).and_then(|n| n.strip_suffix(".sctemplate.json")).map(str::to_string) else { continue };
            let d = read_json(&f);
            let usable = d["schema"] == TEMPLATE_SCHEMA && d["solarcraft_schema_version"].as_u64().is_some_and(|v| v <= u64::from(SCHEMA_VERSION)) && d["template_version"].as_u64().is_some_and(|v| v <= u64::from(TEMPLATE_VERSION));
            out.push(json!({"id": id, "name": d["name"], "description": d["description"], "created_unix": d["created_unix"], "file": f, "usable": usable,
                "arrays": d["project"]["arrays"].as_array().map_or(0, Vec::len), "includes_scene": d["includes_scene"]}));
        }
    }
    out.sort_by(|a, b| a["name"].as_str().unwrap_or("").to_lowercase().cmp(&b["name"].as_str().unwrap_or("").to_lowercase()));
    Ok(json!({"templates": out, "dir": folder}))
}

pub fn delete_template(id: &str, dir: Option<&Path>) -> Result<Value> {
    let f = templates_dir(dir).join(format!("{}.sctemplate.json", slug(id)));
    if !f.is_file() { return Err(e("NOT_FOUND", format!("template '{id}' not found"))); }
    std::fs::remove_file(&f).map_err(|x| e("FILE_WRITE", x))?;
    Ok(json!({"deleted": id}))
}

/// Create a project file from a template (an id in the templates folder, or a template file path).
/// The new project gets a new identity, the given name and site; everything else is the template's design.
pub fn create_from_template(template: &str, file: &Path, name: &str, lat: f64, lon: f64, dir: Option<&Path>) -> Result<Value> {
    let tpath = if Path::new(template).is_file() { PathBuf::from(template) } else { templates_dir(dir).join(format!("{}.sctemplate.json", slug(template))) };
    if !tpath.is_file() { return Err(e("NOT_FOUND", format!("template '{template}' not found in {}", templates_dir(dir).display()))); }
    let doc: Value = serde_json::from_str(&std::fs::read_to_string(&tpath).map_err(|x| e("FILE_READ", x))?).map_err(|x| e("TEMPLATE", format!("{}: {x}", tpath.display())))?;
    if doc["schema"] != TEMPLATE_SCHEMA { return Err(e("TEMPLATE", format!("{} is not a SolarCraft template", tpath.display()))); }
    // Template migrations go here: version 1 is current; newer versions are refused.
    let (tv, sv) = (doc["template_version"].as_u64().unwrap_or(1), doc["solarcraft_schema_version"].as_u64().unwrap_or(1));
    if tv > u64::from(TEMPLATE_VERSION) || sv > u64::from(SCHEMA_VERSION) { return Err(e("TEMPLATE_TOO_NEW", "this template was saved by a newer SolarCraft version")); }
    let mut p: Project = serde_json::from_value(doc["project"].clone()).map_err(|x| e("TEMPLATE", format!("template design: {x}")))?;
    p.schema_version = SCHEMA_VERSION;
    p.id = format!("prj-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    p.name = solarcraft_model::Field::user(name.to_string());
    p.customer = Default::default();
    p.site.latitude = solarcraft_model::Field::user(lat);
    p.site.longitude = solarcraft_model::Field::user(lon);
    p.weather = None;
    solarcraft_model::derive::derive(&mut p);
    Store::create_with_blobs(file, &p, &format!("create from template {}", doc["name"].as_str().unwrap_or("")), &[]).map_err(|x| e("PROJECT_CREATE", x))?;
    record_recent(file, name);
    Ok(json!({"file": file, "template": doc["name"], "project": p}))
}

// ---------------------------------------------------------------- backup restore (PRJ-015)

/// Restore a project file from a backup made with `export`. The backup is checked first (a
/// SolarCraft file, sound database, project schema not newer than this version). An existing
/// destination is kept unless `overwrite`. The copy is written aside and moved into place, so a
/// failure never leaves a half-written project.
pub fn restore_backup(backup: &Path, dest: &Path, overwrite: bool) -> Result<Value> {
    let s = Store::open(backup).map_err(|x| e("BACKUP_INVALID", x))?;
    s.integrity_check().map_err(|x| e("BACKUP_INVALID", x))?;
    let version = s.project_schema_version().map_err(|x| e("BACKUP_INVALID", x))?;
    if version > SCHEMA_VERSION {
        return Err(e("BACKUP_TOO_NEW", format!("the backup uses project schema {version}; this SolarCraft supports up to {SCHEMA_VERSION}. Update SolarCraft to restore it")));
    }
    let project = s.load().map_err(|x| e("BACKUP_INVALID", x))?;
    let same = match (backup.canonicalize(), dest.canonicalize()) { (Ok(a), Ok(b)) => a == b, _ => false };
    if same { return Err(e("INVALID_ARGUMENT", "the backup and the destination are the same file")); }
    if dest.exists() && !overwrite { return Err(e("DEST_EXISTS", format!("{} exists; pass overwrite=true to replace it", dest.display()))); }
    if let Some(d) = dest.parent().filter(|d| !d.as_os_str().is_empty()) { std::fs::create_dir_all(d).map_err(|x| e("FILE_WRITE", format!("{}: {x}", d.display())))?; }
    let tmp = dest.with_extension("restore-tmp");
    let _ = std::fs::remove_file(&tmp);
    s.export_copy(&tmp).map_err(|x| e("BACKUP_INVALID", x))?;
    {
        let check = Store::open(&tmp).map_err(|x| { let _ = std::fs::remove_file(&tmp); e("BACKUP_INVALID", x) })?;
        check.integrity_check().map_err(|x| { let _ = std::fs::remove_file(&tmp); e("BACKUP_INVALID", x) })?;
    }
    for ext in ["-wal", "-shm"] { let _ = std::fs::remove_file(format!("{}{ext}", dest.display())); }
    std::fs::rename(&tmp, dest).map_err(|x| { let _ = std::fs::remove_file(&tmp); e("FILE_WRITE", format!("{}: {x}", dest.display())) })?;
    let restored = Store::open(dest).map_err(|x| e("BACKUP_INVALID", x))?;
    let (blobs, changes) = restored.counts().map_err(|x| e("BACKUP_INVALID", x))?;
    record_recent(dest, &project.name.value);
    Ok(json!({"file": dest, "name": project.name.value, "schema_version": version, "blobs": blobs, "changes": changes, "overwritten": overwrite && dest.exists()}))
}

// ---------------------------------------------------------------- example projects (PRJ-009)

struct Example { id: &'static str, name: &'static str, description: &'static str }
const EXAMPLES: [Example; 3] = [
    Example { id: "residential-rooftop-battery", name: "Residential rooftop with battery", description: "6 kWp pitched roof, AC-coupled 10 kWh battery, household load and a time-independent tariff. Made-up data for learning the workflow." },
    Example { id: "office-carport", name: "Office carport, east-west", description: "Two low-tilt carport arrays (east and west) for an office load; shows several arrays on one plant. Made-up data." },
    Example { id: "ground-mounted-plant", name: "Ground-mounted plant, full export", description: "500 kWp fixed-tilt ground-mount plant that exports everything at a fixed price. Made-up data." },
];

pub fn list_examples() -> Value {
    json!({"examples": EXAMPLES.iter().map(|x| json!({"id": x.id, "name": x.name, "description": x.description})).collect::<Vec<_>>(),
        "note": "Generated from code with made-up data and offline demonstration weather (clear-sky); replace the weather before drawing conclusions."})
}

fn raw_project(path: &Path, name: &str, lat: f64, lon: f64, kwp: f64) -> Result<()> {
    let mut p = Project::new(&format!("prj-example-{}", slug(name)), name, lat, lon);
    p.set_by_pointer("/arrays/0/target_kwp", json!(kwp)).map_err(|m| e("INVALID_VALUE", m))?;
    Store::create(path, &p).map_err(|x| e("PROJECT_CREATE", x))?;
    Ok(())
}

fn call(method: &str, params: Value) -> Result<Value> { crate::api::dispatch(method, &params, &mut |_| true) }

fn build_example(id: &str, file: &Path) -> Result<()> {
    let f = file.to_str().ok_or_else(|| e("INVALID_ARGUMENT", "path is not valid UTF-8"))?;
    match id {
        "residential-rooftop-battery" => {
            raw_project(file, "Example: residential rooftop with battery", 37.39, -5.99, 6.0)?;
            crate::set_mode(file, solarcraft_model::DesignMode::Detailed)?;
            crate::use_demo_weather(file)?;
            call("set_fields", json!({"file": f, "edits": [{"pointer": "/arrays/0/tilt", "value": 30}, {"pointer": "/arrays/0/azimuth", "value": 180},
                {"pointer": "/tariff/import_price", "value": 0.26}, {"pointer": "/tariff/currency", "value": "EUR"}, {"pointer": "/tariff/export", "value": {"kind": "fixed", "price": 0.07}},
                {"pointer": "/economics/cost_per_kwp", "value": 1300}, {"pointer": "/economics/cost_fixed", "value": 1500}]}))?;
            call("set_roof", json!({"file": f, "outline": [[0, 0], [10, 0], [10, 6], [0, 6]], "obstacles": [[[6.5, 3.5], [7.3, 3.5], [7.3, 4.3], [6.5, 4.3]]], "obstacle_heights": [1.2], "params": {"setback": 0.4}}))?;
            call("set_section", json!({"file": f, "section": "loads", "value": {"profile": {"kind": "synthetic", "profile": "residential"}, "annual_kwh": 4800, "critical_fraction": 0.3}}))?;
            let ids = crate::plant_ops::add_generic_storage_equipment(file)?;
            call("set_section", json!({"file": f, "section": "storage", "value": {
                "battery_id": ids[1], "units": 1, "coupling": {"kind": "ac_coupled", "battery_inverter_id": ids[2]}, "model": "simple", "soc_min_pct": 10, "soc_max_pct": 100, "initial_soc_pct": 50,
                "backup_reserve_pct": 0, "grid_services_pct": 0, "charge_priority": ["backup", "self_consumption", "grid_services"], "grid_charge_backup": false, "grid_service": {"kind": "none"}, "outages": []}}))?;
        }
        "office-carport" => {
            raw_project(file, "Example: office carport, east-west", 48.14, 11.58, 8.0)?;
            crate::set_mode(file, solarcraft_model::DesignMode::Detailed)?;
            crate::use_demo_weather(file)?;
            call("set_fields", json!({"file": f, "edits": [{"pointer": "/arrays/0/tilt", "value": 8}, {"pointer": "/arrays/0/azimuth", "value": 90}, {"pointer": "/arrays/0/name", "value": "Carport east"},
                {"pointer": "/tariff/import_price", "value": 0.22}, {"pointer": "/tariff/currency", "value": "EUR"}, {"pointer": "/tariff/export", "value": {"kind": "fixed", "price": 0.06}}]}))?;
            call("add_array", json!({"file": f, "name": "Carport west"}))?;
            call("set_fields", json!({"file": f, "edits": [{"pointer": "/arrays/1/tilt", "value": 8}, {"pointer": "/arrays/1/azimuth", "value": 270}, {"pointer": "/arrays/1/target_kwp", "value": 8.0}]}))?;
            for i in 0..2 {
                call("set_roof", json!({"file": f, "array": i, "outline": [[0, 0], [12, 0], [12, 5.5], [0, 5.5]], "obstacles": [], "params": {"setback": 0.2}}))?;
            }
            call("set_section", json!({"file": f, "section": "loads", "value": {"profile": {"kind": "synthetic", "profile": "office"}, "annual_kwh": 24000, "critical_fraction": 0.1}}))?;
        }
        "ground-mounted-plant" => {
            raw_project(file, "Example: ground-mounted plant", 4.65, -74.1, 500.0)?;
            crate::set_mode(file, solarcraft_model::DesignMode::Detailed)?;
            crate::use_demo_weather(file)?;
            call("set_fields", json!({"file": f, "edits": [{"pointer": "/arrays/0/tilt", "value": 12}, {"pointer": "/arrays/0/azimuth", "value": 0}, {"pointer": "/simulation/mounting", "value": "open_rack"},
                {"pointer": "/grid", "value": {"feed_in": "full", "export_limit_kw": null, "phases": 3, "voltage_v": 400}},
                {"pointer": "/tariff/export", "value": {"kind": "fixed", "price": 0.07}}, {"pointer": "/tariff/currency", "value": "USD"},
                {"pointer": "/economics/cost_per_kwp", "value": 700}, {"pointer": "/economics/cost_fixed", "value": 20000}]}))?;
        }
        other => return Err(e("NOT_FOUND", format!("no example '{other}'; use {}", EXAMPLES.iter().map(|x| x.id).collect::<Vec<_>>().join(", ")))),
    }
    Ok(())
}

/// Create the example projects in `dir` (all, or the listed ids); `dir` None lists them.
pub fn example_projects(dir: Option<&Path>, ids: &[String], overwrite: bool) -> Result<Value> {
    let Some(dir) = dir else { return Ok(list_examples()) };
    std::fs::create_dir_all(dir).map_err(|x| e("FILE_WRITE", format!("{}: {x}", dir.display())))?;
    let wanted: Vec<&str> = if ids.is_empty() { EXAMPLES.iter().map(|x| x.id).collect() } else { ids.iter().map(String::as_str).collect() };
    for w in &wanted { if !EXAMPLES.iter().any(|x| x.id == *w) { return Err(e("NOT_FOUND", format!("no example '{w}'"))); } }
    let mut created = vec![];
    for id in wanted {
        let file = dir.join(format!("{id}.solarcraft"));
        if file.exists() {
            if !overwrite { return Err(e("DEST_EXISTS", format!("{} exists; pass overwrite=true to replace it", file.display()))); }
            std::fs::remove_file(&file).map_err(|x| e("FILE_WRITE", x))?;
            for ext in ["-wal", "-shm"] { let _ = std::fs::remove_file(format!("{}{ext}", file.display())); }
        }
        build_example(id, &file).inspect_err(|_| { let _ = std::fs::remove_file(&file); })?;
        let p = crate::get_project(&file)?;
        let issues = solarcraft_model::validate::validate(&p);
        created.push(json!({"id": id, "file": file, "name": p.name.value, "errors": issues.iter().filter(|i| matches!(i.severity, solarcraft_model::validate::Severity::Error)).count()}));
    }
    Ok(json!({"created": created, "note": list_examples()["note"]}))
}
