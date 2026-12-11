// SPDX-License-Identifier: GPL-3.0-or-later
//! Report template settings (RPT-005) and display settings (PRJ-006): company templates stored in the
//! user's configuration folder (or embedded in the project), the language and unit system the shells use.
//! Nothing here touches simulation inputs; the project's `/report` node is excluded from `inputs_hash`.
use crate::projects_ops::config_dir;
use crate::{e, open, save, Result};
use serde_json::{json, Value};
use solarcraft_model::report::{ReportTemplate, UnitSystem};
use std::path::{Path, PathBuf};

/// Options that shape one report beyond the project's own report settings.
#[derive(Debug, Clone, Default)]
pub struct ReportOpts {
    /// Name of a saved user template; overrides the project's embedded template.
    pub template: Option<String>,
    /// Overrides the project's and the user's unit system.
    pub units: Option<UnitSystem>,
}

fn bad(message: impl std::fmt::Display) -> crate::AppError { e("INVALID_ARGUMENT", message) }
fn templates_dir() -> PathBuf { config_dir().join("report_templates") }
fn settings_file() -> PathBuf { config_dir().join("ui_settings.json") }

fn slug(name: &str) -> String {
    name.chars().map(|c| if c.is_alphanumeric() { c.to_lowercase().next().unwrap_or('-') } else { '-' }).collect::<String>()
        .split('-').filter(|x| !x.is_empty()).collect::<Vec<_>>().join("-")
}

fn read(p: &Path) -> Option<Value> { std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str(&t).ok()) }

fn write(p: &Path, v: &Value) -> Result<()> {
    if let Some(d) = p.parent() { std::fs::create_dir_all(d).map_err(|x| e("FILE_WRITE", format!("{}: {x}", d.display())))?; }
    std::fs::write(p, serde_json::to_vec_pretty(v).unwrap_or_default()).map_err(|x| e("FILE_WRITE", format!("{}: {x}", p.display())))
}

// ---------------------------------------------------------------- UI settings and options (PRJ-006, PRJ-018)

/// Diagnostics levels: what the local error log records (CAT-012).
pub const DIAGNOSTICS_LEVELS: [&str; 3] = ["off", "errors", "verbose"];
/// Autosave snapshot interval bounds in seconds (0 turns snapshots off).
pub const AUTOSAVE_MIN_S: u64 = 5;
pub const AUTOSAVE_MAX_S: u64 = 3600;
pub const AUTOSAVE_DEFAULT_S: u64 = 60;
const MAX_LIBRARY_FOLDERS: usize = 16;
/// Simulation model choices a user can make a default for new projects.
pub const DEFAULT_MODEL_KEYS: [&str; 4] = ["diffuse_model", "transposition", "iam", "cell_temperature"];
/// Currencies offered by the pickers; any ISO 4217 style code (three capital letters) is accepted.
const COMMON_CURRENCIES: [&str; 12] = ["EUR", "USD", "GBP", "CHF", "BRL", "COP", "MXN", "CLP", "PLN", "CZK", "TRY", "AUD"];

pub(crate) fn saved_settings() -> Value { read(&settings_file()).unwrap_or_else(|| json!({})) }

/// Library folders chosen in the options (extra user-library folders searched with the personal library).
pub fn library_folders() -> Vec<PathBuf> {
    saved_settings()["library_folders"].as_array().map(|a| a.iter().filter_map(Value::as_str).map(PathBuf::from).collect()).unwrap_or_default()
}

/// The company-shared library folder and whether the user may write to it.
pub fn shared_library() -> Option<(PathBuf, bool)> {
    let s = saved_settings();
    let path = s["shared_library_path"].as_str().filter(|p| !p.is_empty())?;
    Some((PathBuf::from(path), s["shared_library_writable"].as_bool().unwrap_or(false)))
}

pub fn diagnostics_level() -> String {
    saved_settings()["diagnostics_level"].as_str().filter(|l| DIAGNOSTICS_LEVELS.contains(l)).unwrap_or("errors").to_string()
}

/// The user-configured update manifest address; there is no default.
pub fn update_manifest_url() -> Option<String> { saved_settings()["update_manifest_url"].as_str().filter(|u| !u.is_empty()).map(str::to_string) }

pub fn autosave_interval_s() -> u64 { saved_settings()["autosave_interval_s"].as_u64().unwrap_or(AUTOSAVE_DEFAULT_S) }

/// Options that only seed new projects (currency, default simulation models). Never touches an existing
/// project, so stored results and `inputs_hash` are unaffected.
pub(crate) fn apply_new_project_options(p: &mut solarcraft_model::Project) {
    let s = saved_settings();
    if let Some(c) = s["currency"].as_str() { let _ = p.set_by_pointer("/tariff/currency", json!(c)); }
    if let Some(m) = s["default_models"].as_object() { for (k, v) in m { let _ = p.set_by_pointer(&format!("/simulation/{k}"), v.clone()); } }
}

/// `ui_settings`: the per-user options document (language, units, currency, default template, autosave
/// interval, default simulation models, library folders, company-shared library, diagnostics level), plus
/// what the shells need to build pickers.
pub fn ui_settings() -> Value {
    let saved = saved_settings();
    let folders: Vec<Value> = library_folders().iter().map(|f| json!({"path": f, "exists": f.is_dir()})).collect();
    json!({
        "settings": {
            "language": saved["language"].as_str().unwrap_or("en"),
            "unit_system": saved["unit_system"].as_str().unwrap_or("metric"),
            "default_template": saved["default_template"],
            "currency": saved["currency"],
            "autosave_interval_s": saved["autosave_interval_s"].as_u64().unwrap_or(AUTOSAVE_DEFAULT_S),
            "default_models": saved.get("default_models").filter(|m| m.is_object()).cloned().unwrap_or_else(|| json!({})),
            "library_folders": saved.get("library_folders").filter(|m| m.is_array()).cloned().unwrap_or_else(|| json!([])),
            "shared_library_path": saved["shared_library_path"],
            "shared_library_writable": saved["shared_library_writable"].as_bool().unwrap_or(false),
            "diagnostics_level": diagnostics_level(),
            "update_manifest_url": saved["update_manifest_url"],
        },
        "languages": crate::ui_strings::LANGUAGES.iter().map(|(tag, name)| json!({"tag": tag, "name": name})).collect::<Vec<_>>(),
        "unit_systems": ["metric", "imperial"],
        "saved_keys": saved.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()).unwrap_or_default(),
        "currencies": COMMON_CURRENCIES,
        "diagnostics_levels": DIAGNOSTICS_LEVELS,
        "limits": {"autosave_interval_s": {"off": 0, "min": AUTOSAVE_MIN_S, "max": AUTOSAVE_MAX_S, "default": AUTOSAVE_DEFAULT_S}, "library_folders": MAX_LIBRARY_FOLDERS},
        "default_model_keys": DEFAULT_MODEL_KEYS,
        "library_folder_status": folders,
        "settings_file": settings_file(),
        "units": {
            "metric": {"length": "m", "area": "m²", "temperature": "°C", "wind": "m/s", "cable": "mm²"},
            "imperial": {"length": "ft", "area": "ft²", "temperature": "°F", "wind": "mph", "cable": "AWG/kcmil"},
            "factors": {"m_to_ft": solarcraft_report::units::m_to_ft(1.0), "m2_to_ft2": solarcraft_report::units::m2_to_ft2(1.0), "m_s_to_mph": solarcraft_report::units::m_s_to_mph(1.0)},
            "cable_sizes": solarcraft_report::units::CABLE_SIZES.iter().map(|(n, mm2)| json!({"size": n, "mm2": mm2})).collect::<Vec<_>>(),
        },
    })
}

fn path_string(v: &Value, what: &str) -> Result<String> {
    let s = v.as_str().map(str::trim).filter(|s| !s.is_empty()).ok_or_else(|| bad(format!("{what} must be a non-empty path")))?;
    if s.contains('\0') { return Err(bad(format!("{what} contains an invalid character"))); }
    Ok(s.to_string())
}

/// Save options; every key is optional, `null` clears a key. Unknown keys are refused so a typo cannot be lost silently.
pub fn set_ui_settings(params: &Value) -> Result<Value> {
    const KEYS: [&str; 11] = ["language", "unit_system", "default_template", "currency", "autosave_interval_s", "default_models", "library_folders", "shared_library_path", "shared_library_writable", "diagnostics_level", "update_manifest_url"];
    if let Some(obj) = params.as_object() {
        if let Some(k) = obj.keys().find(|k| !KEYS.contains(&k.as_str()) && !matches!(k.as_str(), "idempotency_key")) { return Err(bad(format!("unknown option '{k}'; use {}", KEYS.join(", ")))); }
    }
    let mut saved = saved_settings();
    let remove = |saved: &mut Value, k: &str| { saved.as_object_mut().map(|o| o.remove(k)); };
    if let Some(lang) = params.get("language") {
        let tag = lang.as_str().unwrap_or("");
        if !crate::ui_strings::LANGUAGES.iter().any(|(t, _)| t.eq_ignore_ascii_case(tag)) { return Err(bad("language must be one of en, es, de, pt-BR, fr, it, pl, cs, tr")); }
        saved["language"] = json!(tag);
    }
    if let Some(u) = params.get("unit_system") {
        let system = UnitSystem::parse(u.as_str().unwrap_or("")).ok_or_else(|| bad("unit_system must be metric or imperial"))?;
        saved["unit_system"] = json!(system.name());
    }
    if let Some(t) = params.get("default_template") {
        match t.as_str() {
            Some(name) => { get_template(name)?; saved["default_template"] = json!(name); }
            None if t.is_null() => remove(&mut saved, "default_template"),
            None => return Err(bad("default_template must be a template name or null")),
        }
    }
    if let Some(c) = params.get("currency") {
        if c.is_null() { remove(&mut saved, "currency"); } else {
            let code = c.as_str().unwrap_or("").trim().to_ascii_uppercase();
            if code.len() != 3 || !code.chars().all(|ch| ch.is_ascii_uppercase()) { return Err(bad("currency must be a three-letter code such as EUR or USD")); }
            saved["currency"] = json!(code);
        }
    }
    if let Some(a) = params.get("autosave_interval_s") {
        if a.is_null() { remove(&mut saved, "autosave_interval_s"); } else {
            let n = a.as_u64().ok_or_else(|| bad("autosave_interval_s must be a whole number of seconds"))?;
            if n != 0 && !(AUTOSAVE_MIN_S..=AUTOSAVE_MAX_S).contains(&n) { return Err(bad(format!("autosave_interval_s must be 0 (off) or {AUTOSAVE_MIN_S} to {AUTOSAVE_MAX_S} seconds"))); }
            saved["autosave_interval_s"] = json!(n);
        }
    }
    if let Some(m) = params.get("default_models") {
        if m.is_null() { remove(&mut saved, "default_models"); } else {
            let obj = m.as_object().ok_or_else(|| bad("default_models must be an object"))?;
            let mut scratch = solarcraft_model::Project::new("scratch", "scratch", 4.711, -74.072);
            let mut clean = serde_json::Map::new();
            for (k, v) in obj {
                if !DEFAULT_MODEL_KEYS.contains(&k.as_str()) { return Err(bad(format!("unknown model choice '{k}'; use {}", DEFAULT_MODEL_KEYS.join(", ")))); }
                if v.is_null() { continue; }
                scratch.set_by_pointer(&format!("/simulation/{k}"), v.clone()).map_err(|x| bad(format!("default_models.{k}: {x}")))?;
                clean.insert(k.clone(), v.clone());
            }
            saved["default_models"] = Value::Object(clean);
        }
    }
    if let Some(f) = params.get("library_folders") {
        if f.is_null() { remove(&mut saved, "library_folders"); } else {
            let arr = f.as_array().ok_or_else(|| bad("library_folders must be a list of folder paths"))?;
            if arr.len() > MAX_LIBRARY_FOLDERS { return Err(bad(format!("at most {MAX_LIBRARY_FOLDERS} library folders"))); }
            let mut out: Vec<String> = vec![];
            for x in arr { let s = path_string(x, "library folder")?; if !out.contains(&s) { out.push(s); } }
            saved["library_folders"] = json!(out);
        }
    }
    if let Some(p) = params.get("shared_library_path") {
        if p.is_null() { remove(&mut saved, "shared_library_path"); remove(&mut saved, "shared_library_writable"); } else { saved["shared_library_path"] = json!(path_string(p, "shared_library_path")?); }
    }
    if let Some(w) = params.get("shared_library_writable") {
        saved["shared_library_writable"] = json!(w.as_bool().ok_or_else(|| bad("shared_library_writable must be true or false"))?);
    }
    if let Some(d) = params.get("diagnostics_level") {
        if d.is_null() { remove(&mut saved, "diagnostics_level"); } else {
            let level = d.as_str().filter(|l| DIAGNOSTICS_LEVELS.contains(l)).ok_or_else(|| bad("diagnostics_level must be off, errors or verbose"))?;
            saved["diagnostics_level"] = json!(level);
        }
    }
    if let Some(u) = params.get("update_manifest_url") {
        if u.is_null() { remove(&mut saved, "update_manifest_url"); } else {
            let url = u.as_str().map(str::trim).filter(|x| ["https://", "http://", "file://"].iter().any(|p| x.starts_with(p)) && x.len() > 8 && !x.contains('\0'))
                .ok_or_else(|| bad("update_manifest_url must be an https://, http:// or file:// address (there is no default; the update check stays off until you set one)"))?;
            saved["update_manifest_url"] = json!(url);
        }
    }
    write(&settings_file(), &saved)?;
    Ok(ui_settings())
}

/// The user's preferred unit system (metric when nothing is saved).
pub fn user_units() -> UnitSystem {
    read(&settings_file()).and_then(|v| v["unit_system"].as_str().and_then(UnitSystem::parse)).unwrap_or_default()
}

fn default_template_name() -> Option<String> { read(&settings_file()).and_then(|v| v["default_template"].as_str().map(str::to_string)) }

// ---------------------------------------------------------------- templates

pub fn get_template(name: &str) -> Result<ReportTemplate> {
    let file = templates_dir().join(format!("{}.json", slug(name)));
    let doc = read(&file).ok_or_else(|| e("NOT_FOUND", format!("no report template '{name}'")))?;
    serde_json::from_value(doc).map_err(|x| e("INVALID_TEMPLATE", format!("{}: {x}", file.display())))
}

pub fn list_templates() -> Value {
    let default = default_template_name();
    let mut rows: Vec<Value> = std::fs::read_dir(templates_dir()).into_iter().flatten().flatten()
        .filter_map(|f| read(&f.path()).and_then(|d| serde_json::from_value::<ReportTemplate>(d).ok()))
        .map(|t| json!({"name": t.name, "company_name": t.company_name, "has_logo": t.logo.is_some(), "default": default.as_deref() == Some(t.name.as_str())}))
        .collect();
    rows.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    json!({"templates": rows, "dir": templates_dir()})
}

/// `report_template_save`: `{template, default?}`.
pub fn save_template(params: &Value) -> Result<Value> {
    let template: ReportTemplate = serde_json::from_value(params.get("template").cloned().ok_or_else(|| bad("missing parameter 'template'"))?).map_err(|x| bad(format!("template: {x}")))?;
    template.validate().map_err(bad)?;
    if slug(&template.name).is_empty() { return Err(bad("template name needs letters or digits")); }
    write(&templates_dir().join(format!("{}.json", slug(&template.name))), &serde_json::to_value(&template).unwrap_or_default())?;
    if params.get("default").and_then(Value::as_bool).unwrap_or(false) { set_ui_settings(&json!({"default_template": template.name}))?; }
    Ok(list_templates())
}

pub fn delete_template(name: &str) -> Result<Value> {
    let file = templates_dir().join(format!("{}.json", slug(name)));
    if !file.exists() { return Err(e("NOT_FOUND", format!("no report template '{name}'"))); }
    std::fs::remove_file(&file).map_err(|x| e("FILE_WRITE", format!("{}: {x}", file.display())))?;
    if default_template_name().as_deref() == Some(name) { set_ui_settings(&json!({"default_template": null}))?; }
    Ok(list_templates())
}

/// `report_template_apply`: embed a saved template in the project (`/report/template`) so the project
/// carries its branding; `name` null removes the embedded template. Reports never alter the design snapshot.
pub fn apply_template(path: &Path, name: Option<&str>) -> Result<Value> {
    let template = name.map(get_template).transpose()?;
    let (mut store, mut project) = open(path)?;
    project.report.template = template.clone();
    save(&mut store, &project, "report_template_apply")?;
    Ok(json!({"applied": template.map(|t| t.name)}))
}

/// Template that applies to a report: explicit name > project > user default.
pub fn resolve(project: &solarcraft_model::Project, opts: &ReportOpts) -> Result<Option<ReportTemplate>> {
    if let Some(name) = &opts.template { return get_template(name).map(Some); }
    if let Some(t) = &project.report.template { return Ok(Some(t.clone())); }
    Ok(default_template_name().and_then(|n| get_template(&n).ok()))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slugs_are_file_safe() {
        assert_eq!(slug("Acme Solar / GmbH"), "acme-solar-gmbh");
        assert_eq!(slug("../.."), "");
    }
}
