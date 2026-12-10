// SPDX-License-Identifier: GPL-3.0-or-later
//! Diagnostics, support bundle and app-data migration (CAT-012).
//!
//! * **Error log.** Failing API calls are appended to `logs/errors.log` in the configuration folder
//!   (one JSON object per line, rotated at 256 KiB) unless the options set `diagnostics_level` to
//!   `off`. The log stays on the machine; it is only read by the support bundle.
//! * **Support bundle** (`diagnostics`): a zip written to a path the user chooses with versions,
//!   platform, the saved options without secrets, an integrity check of one project (optional),
//!   library and catalog statistics, the app-data folder listing (names and sizes only) and the
//!   last errors. **By default it holds no customer data**: no project names or paths, no
//!   file contents, no error messages (only code and method) and the home folder is replaced by `~`.
//!   `include_customer_data: true` adds the project name and path and the full error messages.
//! * **App-data layout.** The configuration folder carries `layout.json` with its layout version.
//!   `app_data_migrate` brings an older folder to [`LAYOUT_VERSION`]: files are backed up first
//!   under `migrations/`, unreadable settings are set aside rather than deleted, and a folder written
//!   by a newer SolarCraft is refused untouched.
use crate::projects_ops::config_dir;
use crate::{e, AppError, Result};
use serde_json::{json, Value};
use std::io::Write;
use std::path::{Path, PathBuf};

/// Current layout version of the configuration folder.
pub const LAYOUT_VERSION: u32 = 2;
const LOG_MAX_BYTES: u64 = 256 * 1024;
const LOG_TAIL_LINES: usize = 200;

fn now() -> i64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) }
fn log_file() -> PathBuf { config_dir().join("logs").join("errors.log") }
fn layout_file() -> PathBuf { config_dir().join("layout.json") }
fn read(p: &Path) -> Option<Value> { std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str(&t).ok()) }

// ---------------------------------------------------------------- error log

/// Record a failed call (best effort, never fails). `param_keys` is only kept at level `verbose`.
pub fn log_error(method: &str, error: &AppError, param_keys: &[String]) {
    let level = crate::report_ops::diagnostics_level();
    if level == "off" { return; }
    let mut line = json!({"t": now(), "method": method, "code": error.code, "message": error.message});
    if level == "verbose" { line["param_keys"] = json!(param_keys); }
    let f = log_file();
    if let Some(d) = f.parent() { if std::fs::create_dir_all(d).is_err() { return; } }
    if std::fs::metadata(&f).is_ok_and(|m| m.len() > LOG_MAX_BYTES) { let _ = std::fs::rename(&f, f.with_extension("log.1")); }
    if let Ok(mut file) = std::fs::OpenOptions::new().create(true).append(true).open(&f) { let _ = writeln!(file, "{line}"); }
}

/// The last `limit` logged errors, oldest first.
pub fn last_errors(limit: usize) -> Vec<Value> {
    let text = std::fs::read_to_string(log_file()).unwrap_or_default();
    let all: Vec<Value> = text.lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
    let skip = all.len().saturating_sub(limit);
    all.into_iter().skip(skip).collect()
}

pub fn clear_errors() -> Result<Value> {
    let _ = std::fs::remove_file(log_file());
    let _ = std::fs::remove_file(log_file().with_extension("log.1"));
    Ok(json!({"cleared": true}))
}

// ---------------------------------------------------------------- app-data layout and migration

/// Layout version of the configuration folder: 0 when it is new or empty, 1 for a folder written
/// before `layout.json` existed, else the recorded version.
pub fn layout_version() -> u32 {
    if let Some(v) = read(&layout_file()).and_then(|d| d["layout_version"].as_u64()) { return v as u32; }
    let has_files = std::fs::read_dir(config_dir()).map(|mut d| d.next().is_some()).unwrap_or(false);
    if has_files { 1 } else { 0 }
}

pub fn app_data_status() -> Value {
    let v = layout_version();
    json!({"folder": config_dir(), "layout_version": v, "current": LAYOUT_VERSION, "needs_migration": v < LAYOUT_VERSION, "too_new": v > LAYOUT_VERSION})
}

type TypeCheck = (&'static str, fn(&Value) -> bool);
const MIGRATED_FILES: [&str; 3] = ["ui_settings.json", "defaults.json", "recent.json"];

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() { copy_tree(&entry.path(), &target)?; } else { std::fs::copy(entry.path(), target)?; }
    }
    Ok(())
}

/// Bring the configuration folder to [`LAYOUT_VERSION`]. Idempotent. Returns what was done.
///
/// Layout 1 (no `layout.json`): flat user files only. Layout 2 adds `layout.json`, the options
/// document in `ui_settings.json`, `logs/`, `sessions/` and `autosave/`. The step keeps every
/// existing value; a settings file that is not valid JSON (or not an object) is moved to
/// `ui_settings.json.invalid`, and option values of the wrong type are set aside in the same way.
pub fn app_data_migrate() -> Result<Value> {
    let from = layout_version();
    if from > LAYOUT_VERSION { return Err(e("APP_DATA_TOO_NEW", format!("the configuration folder uses layout {from}; this SolarCraft supports up to {LAYOUT_VERSION}. Update SolarCraft"))); }
    let dir = config_dir();
    if from == LAYOUT_VERSION { return Ok(json!({"from": from, "to": LAYOUT_VERSION, "migrated": false, "actions": []})); }
    let mut actions: Vec<String> = vec![];
    let mut backup = Value::Null;
    if from == 1 {
        let b = dir.join("migrations").join(format!("layout-1-{}", now()));
        for name in MIGRATED_FILES.iter().copied().chain(["report_templates"]) {
            let src = dir.join(name);
            if !src.exists() { continue; }
            std::fs::create_dir_all(&b).map_err(|x| e("FILE_WRITE", format!("{}: {x}", b.display())))?;
            if src.is_dir() { copy_tree(&src, &b.join(name)) } else { std::fs::copy(&src, b.join(name)).map(|_| ()) }.map_err(|x| e("FILE_WRITE", format!("{}: {x}", src.display())))?;
            actions.push(format!("backed up {name}"));
        }
        if b.exists() { backup = json!(b); }
        let settings = dir.join("ui_settings.json");
        if settings.is_file() {
            match read(&settings) {
                Some(Value::Object(mut obj)) => {
                    let mut aside = serde_json::Map::new();
                    let typed: [TypeCheck; 8] = [("language", Value::is_string), ("unit_system", Value::is_string), ("currency", Value::is_string), ("autosave_interval_s", Value::is_u64),
                        ("default_models", Value::is_object), ("library_folders", Value::is_array), ("shared_library_path", Value::is_string), ("diagnostics_level", Value::is_string)];
                    for (k, ok) in typed { if obj.get(k).is_some_and(|v| !ok(v)) { if let Some(v) = obj.remove(k) { aside.insert(k.into(), v); actions.push(format!("set aside invalid option {k}")); } } }
                    if !aside.is_empty() {
                        std::fs::write(dir.join("ui_settings.json.invalid"), serde_json::to_vec_pretty(&Value::Object(aside)).unwrap_or_default()).map_err(|x| e("FILE_WRITE", x))?;
                        std::fs::write(&settings, serde_json::to_vec_pretty(&Value::Object(obj)).unwrap_or_default()).map_err(|x| e("FILE_WRITE", x))?;
                    }
                }
                _ => {
                    std::fs::rename(&settings, dir.join("ui_settings.json.invalid")).map_err(|x| e("FILE_WRITE", x))?;
                    actions.push("moved unreadable ui_settings.json to ui_settings.json.invalid".into());
                }
            }
        }
    }
    for sub in ["logs", "sessions", "autosave"] { std::fs::create_dir_all(dir.join(sub)).map_err(|x| e("FILE_WRITE", format!("{}: {x}", dir.join(sub).display())))?; }
    actions.push("created logs, sessions and autosave folders".into());
    let mut doc = read(&layout_file()).unwrap_or_else(|| json!({}));
    let mut history = doc["history"].as_array().cloned().unwrap_or_default();
    history.push(json!({"from": from, "to": LAYOUT_VERSION, "at_unix": now(), "app": env!("CARGO_PKG_VERSION")}));
    doc = json!({"layout_version": LAYOUT_VERSION, "history": history});
    std::fs::write(layout_file(), serde_json::to_vec_pretty(&doc).unwrap_or_default()).map_err(|x| e("FILE_WRITE", x))?;
    Ok(json!({"from": from, "to": LAYOUT_VERSION, "migrated": true, "backup": backup, "actions": actions}))
}

// ---------------------------------------------------------------- support bundle

#[derive(Debug, Clone, Default)]
pub struct BundleOptions {
    /// Project whose store gets an integrity check (its name and path stay out unless `include_customer_data`).
    pub project: Option<PathBuf>,
    pub include_customer_data: bool,
    pub overwrite: bool,
    pub library: Option<PathBuf>,
    pub catalog: Option<PathBuf>,
}

fn is_secret_key(k: &str) -> bool {
    let k = k.to_ascii_lowercase();
    ["token", "secret", "password", "passwd", "api_key", "apikey", "credential", "authorization", "private_key"].iter().any(|s| k.contains(s))
}

fn home() -> Option<String> { std::env::var("HOME").or_else(|_| std::env::var("USERPROFILE")).ok().filter(|h| h.len() > 1) }

/// Copy of `v` without secret values and with the home folder written as `~`.
pub fn redact(v: &Value) -> Value {
    match v {
        Value::Object(m) => Value::Object(m.iter().map(|(k, x)| (k.clone(), if is_secret_key(k) { json!("<redacted>") } else { redact(x) })).collect()),
        Value::Array(a) => Value::Array(a.iter().map(redact).collect()),
        Value::String(s) => Value::String(match home() { Some(h) => s.replace(&h, "~"), None => s.clone() }),
        other => other.clone(),
    }
}

fn dir_listing(dir: &Path, depth: usize) -> Vec<Value> {
    let mut out = vec![];
    for d in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = d.file_name().to_string_lossy().to_string();
        let Ok(meta) = d.metadata() else { continue };
        if meta.is_dir() {
            out.push(json!({"name": name, "dir": true, "entries": if depth > 0 { dir_listing(&d.path(), depth - 1) } else { vec![] }}));
        } else { out.push(json!({"name": name, "bytes": meta.len()})); }
    }
    out.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    out
}

fn catalog_stats(catalog: &Path) -> Value {
    if !catalog.is_file() { return json!({"present": false}); }
    let Ok(c) = rusqlite::Connection::open_with_flags(catalog, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY) else { return json!({"present": true, "readable": false}) };
    let mut fam = serde_json::Map::new();
    if let Ok(mut st) = c.prepare("SELECT family, COUNT(*) FROM entity GROUP BY family ORDER BY family") {
        if let Ok(rows) = st.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))) { for (f, n) in rows.flatten() { fam.insert(f, json!(n)); } }
    }
    let sources: Option<i64> = c.query_row("SELECT COUNT(*) FROM source", [], |r| r.get(0)).ok();
    json!({"present": true, "readable": true, "entities_by_family": fam, "sources": sources})
}

fn store_report(project: &Path, customer: bool) -> Value {
    let mut out = json!({"checked": true});
    match solarcraft_store::Store::open(project) {
        Ok(s) => {
            out["opens"] = json!(true);
            out["store_schema"] = json!(solarcraft_store::STORE_SCHEMA);
            out["integrity"] = match s.integrity_check() { Ok(()) => json!("ok"), Err(x) => json!(x.to_string()) };
            out["project_schema_version"] = s.project_schema_version().map_or(Value::Null, |v| json!(v));
            out["loads"] = json!(s.load().is_ok());
            if let Ok((blobs, changes)) = s.counts() { out["blobs"] = json!(blobs); out["changes"] = json!(changes); }
            out["redo_depth"] = s.redo_depth().map_or(Value::Null, |v| json!(v));
        }
        Err(x) => { out["opens"] = json!(false); out["error"] = json!(if customer { x.to_string() } else { "could not be opened as a SolarCraft project".to_string() }); }
    }
    if customer {
        out["path"] = json!(project);
        if let Ok(p) = crate::get_project(project) { out["name"] = json!(p.name.value); }
    }
    out
}

/// Write the support bundle to `output` (a `.zip` path the user chose).
pub fn bundle(output: &Path, o: &BundleOptions) -> Result<Value> {
    if !output.extension().is_some_and(|x| x.eq_ignore_ascii_case("zip")) { return Err(e("INVALID_ARGUMENT", "the support bundle path must end in .zip")); }
    if output.exists() && !o.overwrite { return Err(e("FILE_EXISTS", format!("{} exists; pass overwrite to replace it", output.display()))); }
    let customer = o.include_customer_data;
    let settings = redact(&crate::report_ops::saved_settings());
    let errors: Vec<Value> = last_errors(LOG_TAIL_LINES).into_iter().map(|mut l| {
        if !customer { if let Some(m) = l.as_object_mut() { m.remove("message"); } } else { l = redact(&l); }
        l
    }).collect();
    let library = o.library.clone().unwrap_or_else(crate::userlib::default_path);
    let library_counts: Vec<Value> = crate::userlib::count(&library).unwrap_or_default().into_iter().map(|(k, n)| json!({"kind": k, "count": n})).collect();
    let catalog = o.catalog.clone().unwrap_or_else(crate::catalog_ops::default_catalog);
    let mut files: Vec<(String, Vec<u8>)> = vec![];
    let mut add = |name: &str, v: &Value| files.push((name.to_string(), serde_json::to_vec_pretty(v).unwrap_or_default()));
    add("settings.json", &settings);
    add("library.json", &json!({"records_by_kind": library_counts, "shared": crate::shared_library::status(&library).map(|v| if customer { v } else { json!({"configured": v["shared"].is_object(), "folders": v["folders"].as_array().map_or(0, Vec::len)}) }).unwrap_or(Value::Null)}));
    add("catalog.json", &catalog_stats(&catalog));
    add("app_data.json", &json!({"layout": app_data_status(), "files": dir_listing(&config_dir(), 1)}));
    if let Some(p) = &o.project { add("store.json", &store_report(p, customer)); }
    add("errors.json", &json!({"level": crate::report_ops::diagnostics_level(), "errors": errors}));
    let manifest = json!({
        "schema": "solarcraft-diagnostics/1", "generated_unix": now(), "includes_customer_data": customer,
        "versions": {"core": env!("CARGO_PKG_VERSION"), "engine": solarcraft_engine::ENGINE_VERSION, "project_schema": solarcraft_model::SCHEMA_VERSION,
            "store_schema": solarcraft_store::STORE_SCHEMA, "app_data_layout": layout_version(), "library_exchange": crate::library_exchange::SCHEMA},
        "platform": {"os": std::env::consts::OS, "arch": std::env::consts::ARCH, "family": std::env::consts::FAMILY},
        "files": files.iter().map(|(n, b)| json!({"name": n, "bytes": b.len()})).collect::<Vec<_>>(),
        "note": if customer { "includes the project name, paths and full error messages by request" } else { "no project names, paths, file contents or error messages" },
    });
    files.insert(0, ("manifest.json".into(), serde_json::to_vec_pretty(&manifest).unwrap_or_default()));
    if let Some(d) = output.parent().filter(|d| !d.as_os_str().is_empty()) { std::fs::create_dir_all(d).map_err(|x| e("FILE_WRITE", format!("{}: {x}", d.display())))?; }
    let file = std::fs::File::create(output).map_err(|x| e("FILE_WRITE", format!("{}: {x}", output.display())))?;
    let mut zip = zip::ZipWriter::new(file);
    let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for (name, bytes) in &files {
        zip.start_file(name.as_str(), opts).map_err(|x| e("FILE_WRITE", x))?;
        zip.write_all(bytes).map_err(|x| e("FILE_WRITE", x))?;
    }
    zip.finish().map_err(|x| e("FILE_WRITE", x))?;
    Ok(json!({"file": output, "bytes": std::fs::metadata(output).map(|m| m.len()).unwrap_or(0), "includes_customer_data": customer, "files": files.iter().map(|(n, _)| n).collect::<Vec<_>>()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redaction_drops_secrets_and_home_folder() {
        let v = json!({"api_token": "abc", "nested": {"Password": "x", "path": format!("{}/lib", home().unwrap_or_else(|| "/nonexistent-home".into()))}, "keep": 1});
        let r = redact(&v);
        assert_eq!(r["api_token"], "<redacted>");
        assert_eq!(r["nested"]["Password"], "<redacted>");
        assert_eq!(r["keep"], 1);
        if home().is_some() { assert_eq!(r["nested"]["path"], "~/lib"); }
    }
}
