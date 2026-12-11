// SPDX-License-Identifier: GPL-3.0-or-later
//! Application services. Every user-visible operation is a function here,
//! taking a project path and typed arguments and returning serialisable
//! results or an [`AppError`] with a stable code. The CLI, MCP server and
//! native shells call these functions and nothing else (brief: "one
//! documented computation path").
use serde::Serialize;
use serde_json::Value;
use solarcraft_engine::SimResult;
use solarcraft_model::equipment::{ModuleSpec, Provenance};
use solarcraft_model::validate::{validate, Issue};
use solarcraft_model::{DesignMode, Project, WeatherRef};
use solarcraft_store::Store;
use solarcraft_weather::{QcReport, Weather};
use std::path::Path;

pub mod api;
pub mod autosave;
pub mod categories;
pub mod compare;
pub mod help;
pub mod library_merge;
pub mod consumption;
pub mod diagnostics;
pub mod shared_library;
pub mod bom_ops;
pub mod chart_ops;
pub mod catalog_ops;
pub mod climate_ops;
pub mod curves;
pub mod cec_import;
pub mod equipment_import;
pub mod finance_ops;
pub mod library_exchange;
pub mod map_ops;
mod load_import;
pub mod photo;
pub mod pictures;
pub mod report_ops;
pub mod plant_ops;
pub mod planning;
pub mod projects_ops;
pub mod pvsol_import;
pub mod results_export;
pub mod scene_extras;
pub mod scene_ops;
pub mod single_line_ops;
pub mod site_ops;
pub mod sizing_ops;
pub mod ui_strings;
mod ui_strings_extra;
pub mod userlib;
pub mod weather_corrections;
pub mod workbook_import;

#[derive(Debug, Clone, Serialize)]
pub struct AppError { pub code: &'static str, pub message: String }
impl std::fmt::Display for AppError { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { write!(f, "{} ({})", self.message, self.code) } }
impl std::error::Error for AppError {}
pub type Result<T> = std::result::Result<T, AppError>;
pub(crate) fn e(code: &'static str, m: impl std::fmt::Display) -> AppError { AppError { code, message: m.to_string() } }

pub(crate) fn open(path: &Path) -> Result<(Store, Project)> {
    let s = Store::open(path).map_err(|x| e("PROJECT_OPEN", x))?;
    let p = s.load().map_err(|x| e("PROJECT_LOAD", x))?;
    Ok((s, p))
}
pub(crate) fn save(s: &mut Store, p: &Project, op: &str) -> Result<()> { s.save(p, op).map_err(|x| e("PROJECT_SAVE", x)) }

pub fn create_project(path: &Path, name: &str, lat: f64, lon: f64, target_kwp: Option<f64>) -> Result<Project> {
    let id = format!("prj-{:x}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0));
    let mut p = Project::new(&id, name, lat, lon);
    report_ops::apply_new_project_options(&mut p);
    projects_ops::apply_defaults(&mut p, &projects_ops::user_defaults());
    if let Some(k) = target_kwp { p.set_by_pointer("/arrays/0/target_kwp", Value::from(k)).map_err(|m| e("INVALID_VALUE", m))?; }
    Store::create(path, &p).map_err(|x| e("PROJECT_CREATE", x))?;
    projects_ops::record_recent(path, name);
    Ok(p)
}

pub fn get_project(path: &Path) -> Result<Project> { Ok(open(path)?.1) }

/// Set one or more fields by JSON pointer in a single transaction.
pub fn set_fields(path: &Path, edits: &[(String, Value)]) -> Result<Project> {
    let (mut s, mut p) = open(path)?;
    for (ptr, v) in edits { p.set_by_pointer(ptr, v.clone()).map_err(|m| e("INVALID_VALUE", m))?; }
    let op = format!("set {}", edits.iter().map(|(k, _)| k.as_str()).collect::<Vec<_>>().join(", "));
    save(&mut s, &p, &op)?;
    Ok(p)
}

pub fn set_mode(path: &Path, mode: DesignMode) -> Result<Project> {
    let (mut s, mut p) = open(path)?;
    p.set_mode(mode);
    save(&mut s, &p, &format!("mode {mode:?}"))?;
    Ok(p)
}

pub fn validate_project(path: &Path) -> Result<Vec<Issue>> { Ok(validate(&open(path)?.1)) }

#[derive(Debug, Clone, Serialize)]
pub struct WeatherSummary { pub weather_ref: WeatherRef, pub qc: QcReport, pub latitude: f64, pub longitude: f64, pub elevation: f64, pub notes: Vec<String>, pub licence: String }

pub(crate) fn attach_weather(path: &Path, w: Weather) -> Result<WeatherSummary> {
    let (mut s, mut p) = open(path)?;
    let qc = solarcraft_weather::quality_check(&w);
    let bytes = serde_json::to_vec(&w).map_err(|x| e("WEATHER_ENCODE", x))?;
    let hash = s.put_blob("weather", "application/vnd.solarcraft.weather+json", &bytes).map_err(|x| e("PROJECT_SAVE", x))?;
    let wref = WeatherRef { hash, provider: w.provenance.provider.clone(), summary: format!("{} — {:.0} kWh/m²·yr GHI, {} h", w.provenance.dataset, qc.annual_ghi_kwh_m2, qc.hours) };
    p.weather = Some(wref.clone());
    // A new source weather replaces any recorded correction; restore the albedo it overrode.
    if let Some(c) = p.weather_correction.take() { if let Some(a) = c.previous_albedo { p.site.albedo = a; } }
    if w.elevation.is_finite() && !p.site.elevation.is_user() { p.site.elevation.derive(w.elevation); }
    save(&mut s, &p, &format!("weather {}", w.provenance.provider))?;
    Ok(WeatherSummary { weather_ref: wref, qc, latitude: w.latitude, longitude: w.longitude, elevation: w.elevation, notes: w.provenance.notes.clone(), licence: w.provenance.licence.clone() })
}

/// Fetch a PVGIS TMY for the project site (sends only coordinates to PVGIS).
pub fn fetch_weather_pvgis(path: &Path) -> Result<WeatherSummary> {
    let p = get_project(path)?;
    let w = solarcraft_weather::fetch_pvgis_tmy(p.site.latitude.value, p.site.longitude.value).map_err(|x| e("WEATHER_FETCH", x))?;
    attach_weather(path, w)
}

/// Import a weather file (EPW, saved PVGIS JSON, TMY3/NSRDB CSV, hourly CSV or PV*SOL WBV; detected from the content).
pub fn import_weather(path: &Path, file: &Path) -> Result<WeatherSummary> {
    climate_ops::import_weather_with(path, file, &climate_ops::WeatherImportOptions::default())
}

/// Attach offline clear-sky demonstration weather (no network; clearly labelled).
pub fn use_demo_weather(path: &Path) -> Result<WeatherSummary> {
    let p = get_project(path)?;
    attach_weather(path, solarcraft_weather::synthetic_clear_sky(p.site.latitude.value, p.site.longitude.value, 2025))
}

pub fn load_weather(s: &Store, p: &Project) -> Result<(Weather, String)> {
    let r = p.weather.as_ref().ok_or_else(|| e("WEATHER_MISSING", "No weather data. Fetch PVGIS data or import a weather file."))?;
    let bytes = s.get_blob(&r.hash).map_err(|x| e("PROJECT_LOAD", x))?.ok_or_else(|| e("WEATHER_MISSING", "weather blob missing from project file"))?;
    Ok((serde_json::from_slice(&bytes).map_err(|x| e("WEATHER_DECODE", x))?, r.hash.clone()))
}

/// Run the annual simulation and store the results in the project file.
pub fn simulate(path: &Path, progress: impl FnMut(f64) -> bool) -> Result<SimResult> {
    let (mut s, p) = open(path)?;
    let (w, hash) = load_weather(&s, &p)?;
    let series = plant_ops::load_series(&s, &solarcraft_model::workflow::Workflow::active(&p))?;
    let prices = plant_ops::load_prices(&s, &p)?;
    let r = solarcraft_engine::simulate_with_prices(&p, &w, &hash, series.base.as_deref(),
        &series.islands, &series.consumers, prices, progress).map_err(|x| if x.0 == "cancelled" { e("CANCELLED", x) } else { e("SIMULATION", x) })?;
    let bytes = serde_json::to_vec(&r).map_err(|x| e("RESULT_ENCODE", x))?;
    let kind = format!("results:{}", r.manifest.inputs_hash);
    s.put_blob(&kind, "application/vnd.solarcraft.results+json", &bytes).map_err(|x| e("PROJECT_SAVE", x))?;
    Ok(r)
}

/// Latest stored results, if any.
pub fn latest_results(path: &Path) -> Result<Option<SimResult>> {
    let (s, p) = open(path)?;
    current_results(&s, &p)
}

pub(crate) fn current_results(s: &Store, p: &Project) -> Result<Option<SimResult>> {
    let Some(weather) = &p.weather else { return Ok(None) };
    let current_hash = solarcraft_engine::inputs_hash(p, &weather.hash);
    let Some((_, bytes)) = s.latest_blob(&format!("results:{current_hash}")).map_err(|x| e("PROJECT_LOAD", x))? else {
        return Ok(None);
    };
    let result: SimResult = serde_json::from_slice(&bytes).map_err(|x| e("RESULT_DECODE", x))?;
    Ok((result.manifest.inputs_hash == current_hash).then_some(result))
}

#[derive(Debug, Clone, Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
pub struct ModuleInput {
    pub id: String, pub manufacturer: String, pub model: String, pub technology: String,
    pub cells_in_series: u32, pub length_m: f64, pub width_m: f64,
    pub v_oc: f64, pub i_sc: f64, pub v_mp: f64, pub i_mp: f64, pub alpha_sc: f64, pub beta_voc: f64, pub gamma_pmp: f64,
}

/// Add (or replace) a user-authored module in the project library; returns the fitted record.
pub fn add_module(path: &Path, m: ModuleInput) -> Result<ModuleSpec> {
    let (mut s, mut p) = open(path)?;
    let mut spec = ModuleSpec {
        id: m.id, manufacturer: m.manufacturer, model: m.model, provenance: Provenance::User, technology: m.technology,
        cells_in_series: m.cells_in_series, length_m: m.length_m, width_m: m.width_m, v_oc: m.v_oc, i_sc: m.i_sc, v_mp: m.v_mp, i_mp: m.i_mp,
        alpha_sc: m.alpha_sc, beta_voc: m.beta_voc, gamma_pmp: m.gamma_pmp, model_params: None,
        max_system_voltage_v: None, bypass_diodes: None, bypass_diode_voltage_v: None, half_cell: false, bifaciality: None, low_light: None,
        thickness_m: None, weight_kg: None, unverified: Default::default(), datasheet_ref: String::new(),
        catalog_ref: None, voc_initial_increase: None, requires_transformer_inverter: false, nameplate_w: None, description: String::new(), max_series_fuse_a: None, iam: None,
    };
    spec.fit().map_err(|x| e("MODULE_FIT", x))?;
    p.library.modules.retain(|x| x.id != spec.id);
    p.library.modules.push(spec.clone());
    solarcraft_model::derive::derive(&mut p);
    save(&mut s, &p, &format!("add module {}", spec.id))?;
    Ok(spec)
}

pub fn undo(path: &Path) -> Result<Option<Project>> {
    let mut s = Store::open(path).map_err(|x| e("PROJECT_OPEN", x))?;
    s.undo().map_err(|x| e("PROJECT_SAVE", x))
}

/// Re-apply the most recently undone change. Any new edit since the undo clears what can be redone.
pub fn redo(path: &Path) -> Result<Option<Project>> {
    let mut s = Store::open(path).map_err(|x| e("PROJECT_OPEN", x))?;
    s.redo().map_err(|x| e("PROJECT_SAVE", x))
}

/// How many undone changes can be redone.
pub fn redo_depth(path: &Path) -> Result<usize> {
    Store::open(path).map_err(|x| e("PROJECT_OPEN", x))?.redo_depth().map_err(|x| e("PROJECT_LOAD", x))
}

pub fn history(path: &Path, limit: usize) -> Result<Vec<(i64, String, i64)>> {
    let s = Store::open(path).map_err(|x| e("PROJECT_OPEN", x))?;
    Ok(s.history(limit).map_err(|x| e("PROJECT_LOAD", x))?.into_iter().map(|c| (c.seq, c.op, c.at_unix)).collect())
}

pub fn export_copy(path: &Path, dest: &Path) -> Result<()> {
    let s = Store::open(path).map_err(|x| e("PROJECT_OPEN", x))?;
    s.export_copy(dest).map_err(|x| e("EXPORT", x))
}
pub use solarcraft_engine::SimResult as SimResultExt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ReportFormat { Pdf, Docx }
pub use solarcraft_report::ReportType;

#[derive(Debug, Clone, Serialize)]
pub struct ReportOutput { pub path: String, pub bytes: usize, pub format: ReportFormat, pub lang: String, pub report_type: ReportType }

fn today_utc() -> (i32, u8, u8) {
    let days = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64 / 86400).unwrap_or(0);
    let (y, m, d) = solarcraft_pv::civil_from_days(days);
    (y as i32, m as u8, d as u8)
}

/// The report's view model (every value as printed), for previews and traceability checks.
pub fn report_view(path: &Path, lang: &str) -> Result<solarcraft_report::View> {
    report_view_for(path, lang, ReportType::default(), "")
}

pub fn report_view_for(path: &Path, lang: &str, report_type: ReportType, designer: &str) -> Result<solarcraft_report::View> {
    report_view_selected(path, lang, report_type, designer, &[])
}

pub fn report_view_selected(path: &Path, lang: &str, report_type: ReportType, designer: &str,
    exclude_sections: &[String]) -> Result<solarcraft_report::View>
{
    report_view_with(path, lang, report_type, designer, exclude_sections, &report_ops::ReportOpts::default())
}

/// As `report_view_selected`, with a template and unit system chosen for this report.
pub fn report_view_with(path: &Path, lang: &str, report_type: ReportType, designer: &str,
    exclude_sections: &[String], opts: &report_ops::ReportOpts) -> Result<solarcraft_report::View>
{
    let l = solarcraft_report::i18n::Lang::parse(lang).ok_or_else(|| e("INVALID_ARGUMENT", format!("unsupported report language '{lang}'")))?;
    let (s, p) = open(path)?;
    let r = current_results(&s, &p)?.ok_or_else(|| e("NO_RESULTS", "Run the simulation for the current design first."))?;
    let (w, _) = load_weather(&s, &p)?;
    let mut active = solarcraft_model::workflow::Workflow::active(&p);
    // Display units: explicit option > project setting > user setting (metric when neither is set).
    if let Some(units) = opts.units.or(if active.report.unit_system.is_none() { Some(report_ops::user_units()) } else { None }) {
        if units != solarcraft_model::report::UnitSystem::Metric || opts.units.is_some() { active.to_mut().report.unit_system = Some(units); }
    }
    let template = report_ops::resolve(&active, opts)?;
    let input = solarcraft_report::ReportInput { project: &active, result: &r, lang: l, date: today_utc(), designer: designer.into(),
        weather: solarcraft_report::WeatherInfo { provider: w.provenance.provider.clone(), dataset: w.provenance.dataset.clone(), licence: w.provenance.licence.clone(), horizon_applied: w.horizon_applied } };
    let mut view = solarcraft_report::build_view_for(&input, report_type);
    photo::report_figures(&s, &p, &mut view)?;
    pictures::report_figures(&s, &p, &mut view)?;
    for spec in &p.report.charts {
        if let Ok((svg, _)) = chart_ops::render(path, spec, l) {
            let caption = if spec.title.is_empty() { spec.id.clone() } else { spec.title.clone() };
            view.add_custom_chart(caption, svg);
        }
    }
    if let Some(template) = &template { view.apply_template(template).map_err(|x| e("INVALID_TEMPLATE", x))?; }
    view.contents.retain(|section| !exclude_sections.iter().any(|id| id == section.id));
    Ok(view)
}

/// Generate the customer report from the latest stored results.
/// `lang`: en, es, de or pt-BR.
pub fn generate_report(path: &Path, out: &Path, format: ReportFormat, lang: &str, designer: &str) -> Result<ReportOutput> {
    generate_report_for(path, out, format, lang, designer, ReportType::default())
}

pub fn generate_report_for(path: &Path, out: &Path, format: ReportFormat, lang: &str, designer: &str, report_type: ReportType) -> Result<ReportOutput> {
    generate_report_selected(path, out, format, lang, designer, report_type, &[])
}

pub fn generate_report_selected(path: &Path, out: &Path, format: ReportFormat, lang: &str, designer: &str,
    report_type: ReportType, exclude_sections: &[String]) -> Result<ReportOutput>
{
    generate_report_with(path, out, format, lang, designer, report_type, exclude_sections, &report_ops::ReportOpts::default())
}

#[allow(clippy::too_many_arguments)]
pub fn generate_report_with(path: &Path, out: &Path, format: ReportFormat, lang: &str, designer: &str,
    report_type: ReportType, exclude_sections: &[String], opts: &report_ops::ReportOpts) -> Result<ReportOutput>
{
    let view = report_view_with(path, lang, report_type, designer, exclude_sections, opts)?;
    let bytes = match format {
        ReportFormat::Pdf => solarcraft_report::pdf::render(&view, today_utc()),
        ReportFormat::Docx => solarcraft_report::docx::render(&view),
    }.map_err(|x| e("REPORT", x))?;
    std::fs::write(out, &bytes).map_err(|x| e("FILE_WRITE", format!("{}: {x}", out.display())))?;
    Ok(ReportOutput { path: out.display().to_string(), bytes: bytes.len(), format, lang: view.lang, report_type })
}
