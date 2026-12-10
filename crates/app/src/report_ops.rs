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

// ---------------------------------------------------------------- UI settings

/// `ui_settings`: language, unit system and default template, plus what the shells need to build pickers.
pub fn ui_settings() -> Value {
    let saved = read(&settings_file()).unwrap_or_else(|| json!({}));
    json!({
        "settings": {
            "language": saved["language"].as_str().unwrap_or("en"),
            "unit_system": saved["unit_system"].as_str().unwrap_or("metric"),
            "default_template": saved["default_template"],
        },
        "languages": crate::ui_strings::LANGUAGES.iter().map(|(tag, name)| json!({"tag": tag, "name": name})).collect::<Vec<_>>(),
        "unit_systems": ["metric", "imperial"],
        "units": {
            "metric": {"length": "m", "area": "m²", "temperature": "°C", "wind": "m/s", "cable": "mm²"},
            "imperial": {"length": "ft", "area": "ft²", "temperature": "°F", "wind": "mph", "cable": "AWG/kcmil"},
            "factors": {"m_to_ft": solarcraft_report::units::m_to_ft(1.0), "m2_to_ft2": solarcraft_report::units::m2_to_ft2(1.0), "m_s_to_mph": solarcraft_report::units::m_s_to_mph(1.0)},
            "cable_sizes": solarcraft_report::units::CABLE_SIZES.iter().map(|(n, mm2)| json!({"size": n, "mm2": mm2})).collect::<Vec<_>>(),
        },
    })
}

pub fn set_ui_settings(params: &Value) -> Result<Value> {
    let mut saved = read(&settings_file()).unwrap_or_else(|| json!({}));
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
            None if t.is_null() => { saved.as_object_mut().map(|o| o.remove("default_template")); }
            None => return Err(bad("default_template must be a template name or null")),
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
