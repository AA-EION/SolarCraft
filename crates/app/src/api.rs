// SPDX-License-Identifier: GPL-3.0-or-later
//! JSON method dispatch for the native shells (via `sc_invoke` in the C ABI).
//! Method names and parameters match the MCP tools, so every client speaks
//! one contract. Paths here are absolute (chosen in native file dialogs);
//! workspace jailing is the MCP server's job.
use crate::{self as app, AppError, ReportFormat};
use serde_json::{json, Value};
use std::path::PathBuf;

fn report_type(params: &Value) -> app::Result<app::ReportType> {
    match params.get("report_type") {
        Some(value) => serde_json::from_value(value.clone()).map_err(|error| app::e("INVALID_ARGUMENT", format!("report_type: {error}"))),
        None => Ok(app::ReportType::default()),
    }
}

fn arg<'a>(p: &'a Value, k: &str) -> Result<&'a Value, AppError> {
    p.get(k).ok_or_else(|| AppError { code: "INVALID_ARGUMENT", message: format!("missing parameter '{k}'") })
}
fn s(p: &Value, k: &str) -> Result<String, AppError> {
    arg(p, k)?.as_str().map(String::from).ok_or_else(|| AppError { code: "INVALID_ARGUMENT", message: format!("'{k}' must be a string") })
}
fn f(p: &Value, k: &str) -> Result<f64, AppError> {
    arg(p, k)?.as_f64().ok_or_else(|| AppError { code: "INVALID_ARGUMENT", message: format!("'{k}' must be a number") })
}
fn path(p: &Value, k: &str) -> Result<PathBuf, AppError> { Ok(PathBuf::from(s(p, k)?)) }
fn exclude_sections(params: &Value) -> app::Result<Vec<String>> {
    match params.get("exclude_sections") {
        None => Ok(vec![]),
        Some(value) => serde_json::from_value(value.clone()).map_err(|e| bad(format!("exclude_sections: {e}"))),
    }
}

fn v<T: serde::Serialize>(x: &T) -> Value { serde_json::to_value(x).unwrap_or(Value::Null) }

pub const METHODS: &[&str] = &[
    "scene_get", "scene_edit", "scene_place_roof", "scene_bind", "scene_view", "scene_image", "scene_pick", "scene_svg", "scene_shading", "scene_export", "scene_import",
    "scene_library", "scene_rules", "scene_shade_frames", "scene_shade_frequency", "scene_heatmap", "scene_cables",
    "scene_import_dem", "terrain_horizon", "parse_coordinates", "scene_trace_plan", "scene_select", "scene_dxf_sheet", "single_line_get", "single_line_update", "single_line_render",
    "version", "ui_strings", "create_project", "get_project", "import_pvsol", "compare_pvsol", "set_fields", "set_mode", "validate", "fetch_weather_pvgis", "import_weather", "import_weather_years", "simulate_years", "yield_uncertainty", "offgrid_sizing", "import_horizon", "set_horizon", "horizon_from_photo", "set_albedo_monthly",
    "use_demo_weather", "set_roof", "photo_source", "photo_saved", "photo_layout", "add_module", "simulate", "explain", "export_report", "undo", "history",
    "workflow_get", "workflow_set", "add_array", "cable_plan", "network_faults", "transformer_network", "design_schedule", "set_section", "add_equipment", "add_generic_storage_equipment", "import_load", "import_prices", "weather_correct", "weather_correction_get", "weather_correction_revert", "weather_compare", "stringing", "set_stringing", "bill_of_materials", "protection_devices", "phase_report", "results_summary", "results_hours",
    "cash_flow", "sensitivity", "size_debt", "create_variant", "list_variants", "apply_variant", "delete_variant", "compare_variants",
    "export_results", "results_channels", "results_heatmap", "results_environment", "iv_curves",
    "map_providers", "map_provider_set", "map_provider_remove", "map_tile_fetch", "map_tile",
    "report_picture_add", "report_picture_update", "report_picture_remove", "report_picture_list",
    "report_preview", "report_template_list", "report_template_save", "report_template_delete", "report_template_apply", "ui_settings", "set_ui_settings", "chart", "chart_save", "chart_list", "chart_delete", "catalog_audit", "catalog_import", "catalog_search", "catalog_details", "catalog_history", "catalog_pin", "catalog_apply_tariff", "catalog_coverage", "library_list", "library_get", "library_save", "library_delete", "library_history", "library_pin", "library_import", "library_import_workbook", "library_count",
    "import_pan", "import_ond", "import_equipment_file", "library_export", "library_import_data", "equipment_updates", "apply_equipment_update",
    "save_template", "list_templates", "delete_template", "create_from_template", "user_defaults", "set_user_defaults",
    "redo", "restore_backup", "recent_projects", "clear_recent_projects", "open_project", "example_projects",
    "autosave_session_open", "autosave_session_close", "autosave_tick", "recovery_list", "recovery_restore", "recovery_discard",
    "library_search_merged", "shared_library_status", "shared_library_publish", "shared_library_pull", "category_schemas", "category_search", "category_pin", "category_unpin", "category_pinned", "category_apply_tracker", "ev_vehicle_generics", "ev_vehicle_from_catalog", "fleet_apply_vehicle", "catalog_compare", "shared_library_merge", "shared_library_resolve", "help_topics", "help_search", "help_topic", "update_check",
    "diagnostics", "diagnostics_errors", "diagnostics_clear_errors", "app_data_status", "app_data_migrate",
    "catalog_notifications", "consumption_list", "consumption_get", "consumption_import", "consumption_export", "consumption_delete", "consumption_apply", "consumption_monthly",
];

/// Project sections that `set_section` replaces as a whole (validated on save).
pub const SECTIONS: &[&str] = &["ev", "fleet", "imported_ev_groups", "heating", "heat_store", "island_plan", "island_clusters", "hourly_cables", "grid", "loads", "consumer_loads", "storage", "additional_storage", "tariff", "economics", "electrical", "losses", "simulation", "customer", "site", "ac_phases"];

fn opt_path(p: &Value, k: &str) -> Option<PathBuf> { p.get(k).and_then(Value::as_str).map(PathBuf::from) }
fn flag(p: &Value, k: &str) -> bool { p.get(k).and_then(Value::as_bool).unwrap_or(false) }
fn report_opts(p: &Value) -> app::Result<app::report_ops::ReportOpts> {
    let units = match p.get("units").and_then(Value::as_str) {
        Some(u) => Some(solarcraft_model::report::UnitSystem::parse(u).ok_or_else(|| app::e("INVALID_ARGUMENT", "units must be metric or imperial"))?),
        None => None,
    };
    Ok(app::report_ops::ReportOpts { template: p.get("template").and_then(Value::as_str).map(str::to_string), units })
}
fn report_lang(p: &Value) -> String { p.get("lang").and_then(Value::as_str).map(str::to_string).unwrap_or_else(app::projects_ops::default_report_language) }

fn lib_path(p: &Value) -> PathBuf { p.get("library").and_then(Value::as_str).map(PathBuf::from).unwrap_or_else(app::userlib::default_path) }
fn cat_path(p: &Value) -> PathBuf { p.get("catalog").and_then(Value::as_str).map(PathBuf::from).unwrap_or_else(app::catalog_ops::default_catalog) }
fn sel(p: &Value, k: &str) -> Option<(String, String, Option<i64>)> {
    let o = p.get(k)?;
    Some((o.get("family")?.as_str()?.to_string(), o.get("id")?.as_str()?.to_string(), o.get("version").and_then(Value::as_i64)))
}
fn map_store(p: &Value) -> PathBuf { p.get("store").and_then(Value::as_str).map(PathBuf::from).unwrap_or_else(app::map_ops::default_store) }
fn map_cache(p: &Value) -> PathBuf { p.get("cache").and_then(Value::as_str).map(PathBuf::from).unwrap_or_else(app::map_ops::default_cache) }
fn bad(m: impl std::fmt::Display) -> AppError { AppError { code: "INVALID_ARGUMENT", message: m.to_string() } }

/// Dispatch `method` with JSON `params`. `progress(fraction) -> continue?` is used by long methods.
pub fn dispatch(method: &str, params: &Value, progress: &mut dyn FnMut(f64) -> bool) -> Result<Value, AppError> {
    let result = dispatch_inner(method, params, progress);
    if let Err(error) = &result {
        // The local error log (CAT-012) never sees an unknown method name from an arbitrary client.
        if error.code != "UNKNOWN_METHOD" { app::diagnostics::log_error(method, error, &params.as_object().map(|m| m.keys().cloned().collect::<Vec<_>>()).unwrap_or_default()); }
    }
    result
}

fn consumption_path(p: &Value) -> PathBuf { p.get("profiles").and_then(Value::as_str).map(PathBuf::from).unwrap_or_else(app::consumption::default_path) }
fn libraries_for(p: &Value) -> Vec<(String, PathBuf)> {
    let mut libs = vec![("local".to_string(), lib_path(p))];
    if p.get("include_shared").and_then(Value::as_bool).unwrap_or(true) { libs.extend(app::shared_library::configured_libraries().into_iter().map(|l| (l.tag, l.path))); }
    libs
}

fn dispatch_inner(method: &str, params: &Value, progress: &mut dyn FnMut(f64) -> bool) -> Result<Value, AppError> {
    match method {
        "version" => Ok(json!({"core": env!("CARGO_PKG_VERSION"), "engine": solarcraft_engine::ENGINE_VERSION, "methods": METHODS})),
        "ui_strings" => Ok(v(&crate::ui_strings::strings(params.get("lang").and_then(Value::as_str).unwrap_or("en")))),
        "create_project" => Ok(v(&app::create_project(&path(params, "file")?, &s(params, "name")?, f(params, "latitude")?, f(params, "longitude")?, params.get("target_kwp").and_then(Value::as_f64))?)),
        "get_project" => Ok(v(&app::get_project(&path(params, "file")?)?)),
        "import_pvsol" => {
            let source = path(params, "source")?;
            let destination = if params.get("file").is_some() { Some(path(params, "file")?) } else { None };
            app::pvsol_import::import(&source, destination.as_deref())
        }
        "compare_pvsol" => app::pvsol_import::compare(&path(params, "file")?),
        "set_fields" => {
            let file = path(params, "file")?;
            let edits: Vec<(String, Value)> = arg(params, "edits")?.as_array().ok_or_else(|| AppError { code: "INVALID_ARGUMENT", message: "'edits' must be an array".into() })?
                .iter().map(|e| Ok((s(e, "pointer")?, arg(e, "value")?.clone()))).collect::<Result<_, AppError>>()?;
            if params.get("dry_run").and_then(Value::as_bool).unwrap_or(false) {
                let mut p = app::get_project(&file)?;
                for (k, val) in &edits { p.set_by_pointer(k, val.clone()).map_err(|m| AppError { code: "INVALID_VALUE", message: m })?; }
                return Ok(json!({"dry_run": true, "project": p, "issues": solarcraft_model::validate::validate(&p)}));
            }
            let p = app::set_fields(&file, &edits)?;
            Ok(json!({"project": p, "issues": solarcraft_model::validate::validate(&p)}))
        }
        "set_mode" => {
            let m = match s(params, "mode")?.as_str() { "easy" => solarcraft_model::DesignMode::Easy, "detailed" => solarcraft_model::DesignMode::Detailed, _ => return Err(AppError { code: "INVALID_ARGUMENT", message: "mode must be easy or detailed".into() }) };
            Ok(v(&app::set_mode(&path(params, "file")?, m)?))
        }
        "validate" => Ok(json!({"issues": app::validate_project(&path(params, "file")?)?})),
        "fetch_weather_pvgis" => {
            if params.get("confirm_network").and_then(Value::as_bool) != Some(true) { return Err(AppError { code: "CONSENT_REQUIRED", message: "confirm_network must be true: sends the site coordinates to PVGIS".into() }); }
            Ok(v(&app::fetch_weather_pvgis(&path(params, "file")?)?))
        }
        "import_weather" => {
            // {file, source, format?: auto|epw|pvgis|tmy3|csv|wbv, utc_offset_h?, timestamp?: start|mid|end, year?} — options matter for generic CSV.
            let options = app::climate_ops::WeatherImportOptions::from_params(params)?;
            Ok(v(&app::climate_ops::import_weather_with(&path(params, "file")?, &path(params, "source")?, &options)?))
        }
        "import_weather_years" => {
            // {file, sources: [paths], replace?: false, years?: [labels], + the import_weather options}
            let sources: Vec<PathBuf> = arg(params, "sources")?.as_array().ok_or_else(|| bad("'sources' must be an array of paths"))?
                .iter().map(|x| x.as_str().map(PathBuf::from).ok_or_else(|| bad("'sources' must be an array of paths"))).collect::<Result<_, _>>()?;
            let options = app::climate_ops::WeatherImportOptions::from_params(params)?;
            app::climate_ops::import_weather_years(&path(params, "file")?, &sources, &options, params.get("replace").and_then(Value::as_bool).unwrap_or(false))
        }
        "simulate_years" => Ok(v(&app::climate_ops::simulate_years(&path(params, "file")?, params.get("include_primary").and_then(Value::as_bool).unwrap_or(false), progress)?)),
        "yield_uncertainty" => app::climate_ops::yield_uncertainty(&path(params, "file")?, params),
        "offgrid_sizing" => app::sizing_ops::offgrid_sizing(&path(params, "file")?, params, progress),
        "import_horizon" => {
            // {file, source, format?: auto|csv|pvsyst_hor|two_column, azimuth_convention?: auto|north|south, label?}
            app::climate_ops::import_horizon(&path(params, "file")?, &path(params, "source")?, params.get("format").and_then(Value::as_str).unwrap_or("auto"),
                params.get("azimuth_convention").and_then(Value::as_str).unwrap_or("auto"), params.get("label").and_then(Value::as_str))
        }
        "set_horizon" => {
            // {file, points: [[azimuth_deg, elevation_deg], ...] | null, source?}
            let points = match arg(params, "points")? { Value::Null => None, other => Some(serde_json::from_value(other.clone()).map_err(|x| bad(format!("points: {x}")))?) };
            app::climate_ops::set_horizon(&path(params, "file")?, points, params.get("source").and_then(Value::as_str).unwrap_or("manual"))
        }
        "horizon_from_photo" => {
            // {file, trace: [[x_px, y_px], ...], calibration: {x: [[x_px, azimuth], [x_px, azimuth]], y: [[y_px, elevation], [y_px, elevation]]}, label?}
            let trace: Vec<[f64; 2]> = serde_json::from_value(arg(params, "trace")?.clone()).map_err(|x| bad(format!("trace: {x}")))?;
            let calibration = serde_json::from_value(arg(params, "calibration")?.clone()).map_err(|x| bad(format!("calibration: {x}")))?;
            app::climate_ops::horizon_from_photo(&path(params, "file")?, &trace, &calibration, params.get("label").and_then(Value::as_str))
        }
        "set_albedo_monthly" => {
            // {file, values: [12 numbers, January first] | null}
            let values = match arg(params, "values")? { Value::Null => None, other => Some(serde_json::from_value(other.clone()).map_err(|x| bad(format!("values must be 12 numbers: {x}")))?) };
            app::climate_ops::set_albedo_monthly(&path(params, "file")?, values)
        }
        "set_roof" => {
            // {file, array?: 0, outline: [[x,y],...] | null, obstacles?: [[[x,y],...]], params?: {...}}
            let file = path(params, "file")?;
            let idx = params.get("array").map(|value| value.as_u64().and_then(|i| usize::try_from(i).ok())
                .ok_or_else(|| bad("array must be a nonnegative index"))).transpose()?.unwrap_or(0);
            let value = match params.get("outline") {
                None | Some(Value::Null) => Value::Null,
                Some(outline) => {
                    let mut lp = serde_json::to_value(solarcraft_geometry::layout::LayoutParams::default()).unwrap_or(json!({}));
                    if let (Some(over), Some(base)) = (params.get("params").and_then(Value::as_object), lp.as_object_mut()) {
                        for (k, val) in over { base.insert(k.clone(), val.clone()); }
                    }
                    json!({"face": {"outline": outline, "obstacles": params.get("obstacles").cloned().unwrap_or(json!([])), "obstacle_heights": params.get("obstacle_heights").cloned().unwrap_or(json!([]))}, "params": lp, "modules": [], "orientation": "best", "inputs_key": ""})
                }
            };
            let p = app::planning::set_roof(&file, idx, value)?;
            let a = &p.arrays[idx];
            Ok(json!({"modules_fit": a.roof.as_ref().map(|r| r.modules.len()), "orientation": a.roof.as_ref().map(|r| r.orientation), "target_kwp": a.target_kwp.value, "strings": a.strings.value, "modules_per_string": a.modules_per_string.value, "issues": solarcraft_model::validate::validate(&p)}))
        }
        "use_demo_weather" => Ok(v(&app::use_demo_weather(&path(params, "file")?)?)),
        "photo_source" => app::photo::source(&path(params, "source")?),
        "photo_saved" => app::photo::saved(&path(params, "file")?,
            params.get("array").and_then(Value::as_u64).unwrap_or(0) as usize),
        "photo_layout" => {
            let options = serde_json::from_value(arg(params, "options")?.clone()).map_err(|error| app::e("INVALID_ARGUMENT", error))?;
            let file = path(params, "file")?;
            let preview = params.get("preview").and_then(Value::as_bool).unwrap_or(true);
            match params.get("source") {
                None | Some(Value::Null) => app::photo::layout_saved(&file, options, preview),
                Some(_) => app::photo::layout(&file, &path(params, "source")?, options, preview),
            }
        }
        "add_module" => {
            let m: app::ModuleInput = serde_json::from_value(arg(params, "module")?.clone()).map_err(|e| AppError { code: "INVALID_ARGUMENT", message: format!("module: {e}") })?;
            Ok(v(&app::add_module(&path(params, "file")?, m)?))
        }
        "simulate" => { let file = path(params, "file")?; let r = app::simulate(&file, progress)?; Ok(with_environment(&file, &r, summary(&r))) }
        "results_summary" => match app::latest_results(&path(params, "file")?)? { Some(r) => Ok(with_environment(&path(params, "file")?, &r, summary(&r))), None => Err(AppError { code: "NO_RESULTS", message: "No results yet; run the simulation first.".into() }) },
        "results_hours" => app::plant_ops::results_hours(&path(params, "file")?, params),
        "export_results" => app::results_export::export_results(&path(params, "file")?, params),
        "results_channels" => app::results_export::channels(&path(params, "file")?),
        "results_heatmap" => app::results_export::heatmap(&path(params, "file")?, params),
        "results_environment" => app::results_export::environment(&path(params, "file")?),
        "iv_curves" => app::curves::iv_curves(&path(params, "file")?, params),
        "map_providers" => app::map_ops::list(&map_store(params)),
        "map_provider_set" => app::map_ops::set(&map_store(params), params),
        "map_provider_remove" => app::map_ops::remove(&map_store(params), &s(params, "id")?),
        "map_tile_fetch" => app::map_ops::fetch_tiles(&map_store(params), &map_cache(params), params),
        "map_tile" => app::map_ops::render(&map_store(params), &map_cache(params), params),
        "report_picture_add" => app::pictures::add(&path(params, "file")?, params),
        "report_picture_update" => app::pictures::update(&path(params, "file")?, params),
        "report_picture_remove" => app::pictures::remove(&path(params, "file")?, params),
        "report_picture_list" => app::pictures::list(&path(params, "file")?, params),
        "sensitivity" => app::finance_ops::sensitivity(&path(params, "file")?, params, progress),
        "size_debt" => app::finance_ops::size_debt(&path(params, "file")?, params),
        "cash_flow" => match app::latest_results(&path(params, "file")?)? { Some(r) => Ok(v(&r.finance)), None => Err(AppError { code: "NO_RESULTS", message: "No results yet; run the simulation first.".into() }) },
        "workflow_get" => Ok(app::planning::workflow(&app::get_project(&path(params, "file")?)?)),
        "workflow_set" => {
            let value = serde_json::from_value(arg(params, "value")?.clone()).map_err(|error| bad(format!("workflow: {error}")))?;
            app::planning::set_workflow(&path(params, "file")?, value)
        }
        "add_array" => app::planning::add_array(&path(params, "file")?, params.get("name").and_then(Value::as_str)),
        "cable_plan" => {
            let circuits = params.get("circuits").map(|rows| serde_json::from_value(rows.clone()))
                .transpose().map_err(|error| bad(format!("circuits: {error}")))?;
            let mode = params.get("mode").and_then(Value::as_str).unwrap_or("preview");
            if !matches!(mode, "preview" | "import_routes" | "sync_routes" | "save" | "apply" | "apply_hourly" | "apply_routed") { return Err(bad("unknown cable plan mode")); }
            app::planning::cable_plan(&path(params, "file")?, circuits, mode)
        }
        "network_faults" => {
            let studies = params.get("studies").map(|value| serde_json::from_value(value.clone())).transpose()
                .map_err(|error| bad(format!("studies: {error}")))?;
            let save = match params.get("mode") {
                None => false,
                Some(Value::String(mode)) if mode == "preview" => false,
                Some(Value::String(mode)) if mode == "save" => true,
                _ => return Err(bad("use preview or save for a fault study")),
            };
            app::planning::network_faults(&path(params, "file")?, studies, save)
        }
        "transformer_network" => {
            let project = app::get_project(&path(params, "file")?)?;
            let peak = params.get("peak_ac_kw").and_then(Value::as_f64);
            let study = solarcraft_engine::network::study(&project, peak).map_err(bad)?;
            Ok(serde_json::to_value(study).unwrap_or(Value::Null))
        }
        "design_schedule" => {
            let project = app::get_project(&path(params, "file")?)?;
            let routes: Vec<_> = project.scene.as_ref().into_iter().flat_map(|scene| &scene.fields).flat_map(|field| {
                field.strings.iter().map(move |route| json!({"field": field.name, "id": route.id,
                    "modules": route.modules.len(), "jumper_m": route.jumper_m,
                    "home_run_m": field.inverter_at.map(|_| route.home_run_m)}))
            }).collect();
            let active = solarcraft_model::workflow::Workflow::active(&project);
            Ok(json!({"equipment": solarcraft_model::derive::equipment_counts(&active), "routes": routes}))
        }
        "set_section" => {
            let sec = s(params, "section")?;
            if !SECTIONS.contains(&sec.as_str()) { return Err(bad(format!("section must be one of {}", SECTIONS.join(", ")))); }
            let p = app::set_fields(&path(params, "file")?, &[(format!("/{sec}"), arg(params, "value")?.clone())])?;
            let issues = solarcraft_model::validate::validate(&p);
            Ok(json!({"section": sec, "value": serde_json::to_value(&p).ok().and_then(|x| x.get(&sec).cloned()), "issues": issues}))
        }
        "add_equipment" => app::plant_ops::add_equipment(&path(params, "file")?, &s(params, "kind")?, arg(params, "record")?),
        "add_generic_storage_equipment" => Ok(json!({"ids": app::plant_ops::add_generic_storage_equipment(&path(params, "file")?)?})),
        "weather_correct" => app::weather_corrections::correct(&path(params, "file")?, params),
        "weather_correction_get" => app::weather_corrections::get(&path(params, "file")?),
        "weather_correction_revert" => app::weather_corrections::revert(&path(params, "file")?),
        "weather_compare" => app::weather_corrections::compare(&path(params, "file")?, params),
        "import_load" => {
            let file = path(params, "file")?;
            let source = path(params, "source")?;
            let unit = params.get("unit").and_then(Value::as_str).unwrap_or("kwh");
            let island = params.get("island").and_then(Value::as_str);
            if let Some(leap) = params.get("leap_day").and_then(Value::as_str) {
                let consumer = params.get("consumer").and_then(Value::as_str);
                if island.is_some() && consumer.is_some() { return Err(bad("Specify either an island or a consumer.")); }
                return app::plant_ops::import_load_with_leap(&file, &source, unit, island, consumer, leap);
            }
            if let Some(consumer) = params.get("consumer").and_then(Value::as_str) {
                if island.is_some() { return Err(bad("Specify either an island or a consumer.")); }
                app::plant_ops::import_consumer_load(&file, &source, unit, consumer)
            } else {
                app::plant_ops::import_load_for(&file, &source, unit, island)
            }
        },
        "import_prices" => {
            // {file, kind: "import"|"export", source?: csv (omit to remove the series), unit?: "kwh"|"mwh"}
            let source = params.get("source").and_then(Value::as_str).map(PathBuf::from);
            app::plant_ops::import_prices(&path(params, "file")?, source.as_deref(), &s(params, "kind")?, params.get("unit").and_then(Value::as_str).unwrap_or("kwh"))
        }
        "stringing" => app::plant_ops::stringing(&path(params, "file")?),
        "bill_of_materials" => app::bom_ops::bill_of_materials(&path(params, "file")?),
        "protection_devices" => app::bom_ops::protection_devices(&path(params, "file")?),
        "phase_report" => app::bom_ops::phase_report(&path(params, "file")?),
        "set_stringing" => {
            // {file, manual: bool, inverters?: [...]} — manual=false returns to derived stringing.
            let file = path(params, "file")?;
            let manual = params.get("manual").and_then(Value::as_bool).unwrap_or(true);
            let value = if manual { json!({"manual": true, "inverters": arg(params, "inverters")?}) } else { json!({"manual": false, "inverters": []}) };
            app::set_fields(&file, &[("/electrical".into(), value)])?;
            app::plant_ops::stringing(&file)
        }
        "create_variant" => Ok(v(&app::plant_ops::create_variant(&path(params, "file")?, &s(params, "name")?)?)),
        "list_variants" => Ok(json!({"variants": app::get_project(&path(params, "file")?)?.variants.iter().map(|x| json!({"id": x.id, "name": x.name, "created_unix": x.created_unix})).collect::<Vec<_>>()})),
        "apply_variant" => Ok(v(&app::plant_ops::apply_variant(&path(params, "file")?, &s(params, "id")?, params.get("keep_current").and_then(Value::as_bool).unwrap_or(false))?)),
        "delete_variant" => { app::plant_ops::delete_variant(&path(params, "file")?, &s(params, "id")?)?; Ok(json!({"deleted": true})) }
        "compare_variants" => Ok(json!({"variants": app::plant_ops::compare_variants(&path(params, "file")?)?})),
        "library_list" => Ok(json!({"path": lib_path(params), "items": app::userlib::list_limited(&lib_path(params), params.get("kind").and_then(Value::as_str), params.get("query").and_then(Value::as_str), params.get("limit").and_then(Value::as_u64).unwrap_or(200) as usize)?})),
        "library_get" => Ok(v(&app::userlib::get(&lib_path(params), &s(params, "kind")?, &s(params, "id")?)?)),
        "library_history" => Ok(json!({"revisions": app::userlib::history(&lib_path(params), &s(params, "kind")?, &s(params, "id")?)?})),
        "library_save" => Ok(v(&app::userlib::put(&lib_path(params), &s(params, "kind")?, arg(params, "record")?, params.get("source").and_then(Value::as_str).unwrap_or("user"))?)),
        "library_delete" => { app::userlib::delete(&lib_path(params), &s(params, "kind")?, &s(params, "id")?)?; Ok(json!({"deleted": true})) }
        "library_pin" => app::userlib::pin(&lib_path(params), &path(params, "file")?, &s(params, "kind")?, &s(params, "id")?),
        "library_import_workbook" => Ok(v(&app::workbook_import::import_workbook(&lib_path(params), &path(params, "source")?, params.get("limit").and_then(Value::as_u64).unwrap_or(0) as usize)?)),
        "library_count" => Ok(json!({"path": lib_path(params), "kinds": app::userlib::count(&lib_path(params))?.into_iter().map(|(k, n)| json!({"kind": k, "count": n})).collect::<Vec<_>>()})),
        "library_import" => Ok(json!({"items": app::userlib::import_file(&lib_path(params), &path(params, "source")?, params.get("source_kind").and_then(Value::as_str).unwrap_or("imported"))?})),
        "explain" => match app::latest_results(&path(params, "file")?)? {
            Some(r) => Ok(with_environment(&path(params, "file")?, &r, json!({"annual": r.annual, "irradiance_kwh_m2": r.irradiance_ledger, "energy_kwh": r.energy_ledger, "monthly": r.monthly, "manifest": r.manifest, "warnings": r.warnings, "balance": r.balance, "electrical": r.electrical, "array_irradiation": r.array_irradiation}))),
            None => Err(AppError { code: "NO_RESULTS", message: "No results yet; run the simulation first.".into() }),
        },
        "export_report" => {
            let fmt: ReportFormat = serde_json::from_value(arg(params, "format")?.clone()).map_err(|e| AppError { code: "INVALID_ARGUMENT", message: format!("format: {e}") })?;
            let lang = report_lang(params);
            let designer = params.get("designer").and_then(Value::as_str).unwrap_or("");
            Ok(v(&app::generate_report_with(&path(params, "file")?, &path(params, "output")?, fmt, &lang, designer, report_type(params)?, &exclude_sections(params)?, &report_opts(params)?)?))
        }
        "catalog_audit" => app::catalog_ops::audit(&path(params, "source")?),
        "catalog_import" => app::catalog_ops::import(&path(params, "source")?, &cat_path(params)),
        "catalog_search" if flag(params, "include_libraries") => {
            // Catalog hits plus user, shared and folder library records of the matching kind, each tagged with its source.
            let mut out = app::catalog_ops::search(&cat_path(params), params.get("family").and_then(Value::as_str), params.get("query").and_then(Value::as_str).unwrap_or(""), params.get("available_only").and_then(Value::as_bool).unwrap_or(false), params.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize)?;
            let kind = match params.get("family").and_then(Value::as_str) { Some(f) => Some(app::catalog_ops::kind_of(f).ok_or_else(|| bad(format!("family '{f}' has no user-library equivalent")))?), None => None };
            let merged = app::shared_library::merge_sources(&libraries_for(params), kind, params.get("query").and_then(Value::as_str), params.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize)?;
            out["library_hits"] = merged["items"].clone();
            out["library_conflicts"] = merged["conflicts"].clone();
            Ok(out)
        }
        "catalog_search" => app::catalog_ops::search(&cat_path(params), params.get("family").and_then(Value::as_str), params.get("query").and_then(Value::as_str).unwrap_or(""), params.get("available_only").and_then(Value::as_bool).unwrap_or(false), params.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize),
        "catalog_details" => app::catalog_ops::details(&cat_path(params), &s(params, "family")?, &s(params, "id")?, params.get("version").and_then(Value::as_i64)),
        "catalog_notifications" => app::catalog_ops::notifications(&cat_path(params), opt_path(params, "file").as_deref(), flag(params, "acknowledge")),
        "catalog_history" => app::catalog_ops::history(&cat_path(params)),
        "catalog_pin" => app::catalog_ops::pin(&cat_path(params), &path(params, "file")?, &s(params, "family")?, &s(params, "id")?, params.get("version").and_then(Value::as_i64)),
        "catalog_apply_tariff" => {
            let (i, x) = (sel(params, "import"), sel(params, "export"));
            app::catalog_ops::apply_tariff(&cat_path(params), &path(params, "file")?, i.as_ref().map(|(a, b, c)| (a.as_str(), b.as_str(), *c)), x.as_ref().map(|(a, b, c)| (a.as_str(), b.as_str(), *c)))
        }
        "catalog_coverage" => app::catalog_ops::coverage(&path(params, "tsv")?, params.get("catalog").and_then(Value::as_str).map(std::path::Path::new), params.get("output").and_then(Value::as_str).map(std::path::Path::new)),
        "report_template_list" => Ok(app::report_ops::list_templates()),
        "report_template_save" => app::report_ops::save_template(params),
        "report_template_delete" => app::report_ops::delete_template(&s(params, "name")?),
        "report_template_apply" => app::report_ops::apply_template(&path(params, "file")?, params.get("name").and_then(Value::as_str)),
        "ui_settings" => Ok(app::report_ops::ui_settings()),
        "set_ui_settings" => app::report_ops::set_ui_settings(params),
        "chart" => app::chart_ops::chart(&path(params, "file")?, params, &report_lang(params)),
        "chart_save" => app::chart_ops::save_spec(&path(params, "file")?, params),
        "chart_list" => app::chart_ops::list(&path(params, "file")?),
        "chart_delete" => app::chart_ops::delete_spec(&path(params, "file")?, params),
        "report_preview" => {
            let view = app::report_view_with(&path(params, "file")?, &report_lang(params),
                report_type(params)?, params.get("designer").and_then(Value::as_str).unwrap_or(""), &exclude_sections(params)?, &report_opts(params)?)?;
            let mut preview = v(&view);
            if params.get("include_figures").and_then(Value::as_bool).unwrap_or(false) {
                use base64::{engine::general_purpose::STANDARD, Engine};
                for block in preview["contents"].as_array_mut().into_iter().flatten()
                    .flat_map(|section| section["blocks"].as_array_mut().into_iter().flatten()) {
                    if let Some(index) = block["index"].as_u64() {
                        let png = solarcraft_report::figure_png(&view, index as usize).map_err(|error| app::e("REPORT", error))?;
                        block["png_base64"] = json!(STANDARD.encode(png));
                    }
                }
            }
            Ok(preview)
        }
        "scene_library" => Ok(app::scene_extras::library()),
        "scene_rules" => app::scene_extras::rules(&path(params, "file")?),
        "scene_shade_frames" => app::scene_extras::shade_frames(&path(params, "file")?, params),
        "scene_shade_frequency" => app::scene_extras::shade_frequency(&path(params, "file")?, params),
        "scene_heatmap" => app::scene_extras::heatmap(&path(params, "file")?, &path(params, "output")?),
        "scene_cables" => app::scene_extras::cables(&path(params, "file")?),
        "scene_import_dem" => app::site_ops::import_dem(&path(params, "file")?, &path(params, "source")?, params),
        "terrain_horizon" => app::site_ops::terrain_horizon(&path(params, "file")?, params),
        "parse_coordinates" => app::site_ops::parse_coordinates(params),
        "scene_trace_plan" => app::site_ops::trace_plan(&path(params, "file")?, params),
        "scene_select" => app::site_ops::select_modules(&path(params, "file")?, params),
        "single_line_get" => app::single_line_ops::get(&path(params, "file")?, params),
        "single_line_update" => app::single_line_ops::update(&path(params, "file")?, params),
        "single_line_render" => app::single_line_ops::render(&path(params, "file")?, params),
        "scene_dxf_sheet" => app::site_ops::dxf_sheet(&path(params, "file")?, &path(params, "output")?, params.get("options").unwrap_or(&Value::Null)),
        "scene_get" => app::scene_ops::get(&path(params, "file")?),
        "scene_edit" => app::scene_ops::edit(&path(params, "file")?, arg(params, "edits")?, params.get("preview").and_then(Value::as_bool).unwrap_or(false)),
        "scene_place_roof" => app::scene_ops::place_roof(&path(params, "file")?, &s(params, "face")?),
        "scene_bind" => app::scene_ops::bind(&path(params, "file")?, &s(params, "field")?, &s(params, "array_id")?, params.get("match_array").and_then(Value::as_bool).unwrap_or(false)),
        "scene_view" => Ok(v(&app::scene_ops::render(&path(params, "file")?, params)?)),
        "scene_pick" => app::scene_ops::pick(&path(params, "file")?, params),
        "scene_image" => app::scene_ops::image(&path(params, "file")?, params),
        "scene_svg" => {
            let svg = app::scene_ops::svg(&path(params, "file")?, params)?;
            match params.get("output").and_then(Value::as_str) {
                Some(o) => { std::fs::write(o, &svg).map_err(|x| AppError { code: "EXPORT", message: x.to_string() })?; Ok(json!({"file": o, "bytes": svg.len()})) }
                None => Ok(json!({"svg": svg})),
            }
        }
        "scene_shading" => app::scene_ops::shading(&path(params, "file")?),
        "scene_export" => app::scene_ops::export(&path(params, "file")?, &path(params, "output")?, params.get("format").and_then(Value::as_str)),
        "scene_import" => app::scene_ops::import(&path(params, "file")?, &path(params, "source")?, params.get("options").unwrap_or(&Value::Null), params.get("preview").and_then(Value::as_bool).unwrap_or(false)),
        "undo" => { let file = path(params, "file")?; let undone = app::undo(&file)?.is_some(); Ok(json!({"undone": undone, "redo_available": app::redo_depth(&file)?})) }
        "redo" => { let file = path(params, "file")?; let redone = app::redo(&file)?.is_some(); Ok(json!({"redone": redone, "redo_available": app::redo_depth(&file)?})) }
        "history" => { let file = path(params, "file")?; Ok(json!({"changes": app::history(&file, 50)?.into_iter().map(|(seq, op, at)| json!({"seq": seq, "op": op, "at_unix": at})).collect::<Vec<_>>(), "redo_available": app::redo_depth(&file)?})) }
        "import_pan" | "import_ond" | "import_equipment_file" => {
            // {source: file or folder, file?: project to add the records to, library?: user library to save them in, kind?: module|inverter, match?: CEC table rows whose name contains it}
            let kind = match method { "import_pan" => Some("module".to_string()), "import_ond" => Some("inverter".to_string()), _ => params.get("kind").and_then(Value::as_str).map(str::to_string) };
            app::equipment_import::import_files(&path(params, "source")?, kind.as_deref(), opt_path(params, "file").as_deref(), opt_path(params, "library").as_deref(), params.get("match").and_then(Value::as_str))
        }
        "library_export" => {
            let selection: Option<Vec<(String, String)>> = params.get("selection").map(|x| serde_json::from_value::<Vec<Value>>(x.clone()).map_err(|e| bad(format!("selection: {e}")))
                .and_then(|rows| rows.iter().map(|r| Ok((s(r, "kind")?, s(r, "id")?))).collect())).transpose()?;
            app::library_exchange::export(&lib_path(params), &path(params, "output")?, params.get("format").and_then(Value::as_str).unwrap_or("json"), params.get("kind").and_then(Value::as_str), selection.as_deref(), flag(params, "all_revisions"))
        }
        "library_import_data" => app::library_exchange::import(&lib_path(params), &path(params, "source")?, &app::library_exchange::ImportOptions::from_params(params)?),
        "equipment_updates" => app::catalog_ops::equipment_updates(&cat_path(params), &path(params, "file")?),
        "apply_equipment_update" => app::catalog_ops::apply_equipment_update(&cat_path(params), &path(params, "file")?, &s(params, "kind")?, &s(params, "id")?, params.get("to_version").and_then(Value::as_i64), flag(params, "force")),
        "save_template" => app::projects_ops::save_template(&path(params, "file")?, &s(params, "name")?, params.get("description").and_then(Value::as_str).unwrap_or(""), opt_path(params, "dir").as_deref(), flag(params, "include_scene"), flag(params, "overwrite")),
        "list_templates" => app::projects_ops::list_templates(opt_path(params, "dir").as_deref()),
        "delete_template" => app::projects_ops::delete_template(&s(params, "id")?, opt_path(params, "dir").as_deref()),
        "create_from_template" => app::projects_ops::create_from_template(&s(params, "template")?, &path(params, "file")?, &s(params, "name")?, f(params, "latitude")?, f(params, "longitude")?, opt_path(params, "dir").as_deref()),
        "user_defaults" => Ok(json!({"defaults": app::projects_ops::user_defaults(), "file": app::projects_ops::config_dir().join("defaults.json"), "templates_dir": app::projects_ops::templates_dir(None)})),
        "set_user_defaults" => app::projects_ops::set_user_defaults(arg(params, "defaults")?, flag(params, "replace")),
        "restore_backup" => app::projects_ops::restore_backup(&path(params, "source")?, &path(params, "file")?, flag(params, "overwrite")),
        "recent_projects" => app::projects_ops::recent_projects(params.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize, flag(params, "prune")),
        "clear_recent_projects" => app::projects_ops::clear_recent(),
        "open_project" => Ok(v(&app::projects_ops::open_project(&path(params, "file")?)?)),
        "example_projects" => {
            let ids: Vec<String> = params.get("ids").map(|x| serde_json::from_value(x.clone())).transpose().map_err(|e| bad(format!("ids: {e}")))?.unwrap_or_default();
            app::projects_ops::example_projects(opt_path(params, "dir").as_deref(), &ids, flag(params, "overwrite"))
        }
        // Autosave and crash recovery (PRJ-007).
        "autosave_session_open" => app::autosave::session_open(&path(params, "file")?),
        "autosave_session_close" => app::autosave::session_close(&s(params, "session")?),
        "autosave_tick" => app::autosave::tick(&s(params, "session")?, flag(params, "force")),
        "recovery_list" => app::autosave::recovery_list(params.get("stale_after_s").and_then(Value::as_i64)),
        "recovery_restore" => app::autosave::recovery_restore(&s(params, "session")?, params.get("snapshot").and_then(Value::as_str), opt_path(params, "dest").as_deref(), flag(params, "overwrite")),
        "recovery_discard" => app::autosave::recovery_discard(&s(params, "session")?),
        // Company-shared and folder libraries (CAT-003).
        "library_search_merged" => app::shared_library::merge_sources(&libraries_for(params), params.get("kind").and_then(Value::as_str), params.get("query").and_then(Value::as_str), params.get("limit").and_then(Value::as_u64).unwrap_or(200) as usize),
        "shared_library_status" => app::shared_library::status(&lib_path(params)),
        "shared_library_publish" => app::shared_library::publish(&lib_path(params), &s(params, "kind")?, &s(params, "id")?, flag(params, "force")),
        "shared_library_pull" => app::shared_library::pull(&lib_path(params), &s(params, "kind")?, &s(params, "id")?),
        // Catalog categories (CAT-013).
        "category_schemas" => Ok(app::categories::schemas()),
        "category_search" => {
            let hits = app::categories::search(&libraries_for(params), params.get("category").and_then(Value::as_str), params.get("query").and_then(Value::as_str).unwrap_or(""), params.get("filters").unwrap_or(&Value::Null), params.get("limit").and_then(Value::as_u64).unwrap_or(200) as usize)?;
            Ok(json!({"items": hits}))
        }
        "category_pin" => app::categories::pin(&lib_path(params), params.get("library_tag").and_then(Value::as_str).unwrap_or("local"), &path(params, "file")?, &s(params, "kind")?, &s(params, "id")?),
        "category_unpin" => app::categories::unpin(&path(params, "file")?, &s(params, "kind")?, &s(params, "id")?),
        "category_pinned" => app::categories::pinned(&path(params, "file")?),
        "category_apply_tracker" => app::categories::apply_tracker(&path(params, "file")?, params.get("array").and_then(Value::as_u64).unwrap_or(0) as usize, &s(params, "tracker_id")?, params),
        "ev_vehicle_generics" => if flag(params, "save") { app::categories::save_generic_ev_vehicles(&lib_path(params)) } else { Ok(json!({"vehicles": app::categories::generic_ev_vehicles()})) },
        "ev_vehicle_from_catalog" => {
            // {id, version?, catalog?, save?, library?}: map a reference catalog `ev` record to an ev_vehicle.
            let (id, version) = (s(params, "id")?, params.get("version").and_then(Value::as_i64));
            if flag(params, "save") { app::categories::import_catalog_vehicle(&cat_path(params), &lib_path(params), &id, version) }
            else { app::categories::ev_vehicle_from_catalog(&cat_path(params), &id, version).map(|(vehicle, warnings)| json!({"vehicle": vehicle, "warnings": warnings})) }
        }
        "fleet_apply_vehicle" => {
            // {file, vehicle_id | catalog_id (+ version?, catalog?), group?, daily_km?, library?}
            let (vehicle_id, imported) = match params.get("catalog_id").and_then(Value::as_str) {
                Some(cid) => { let r = app::categories::import_catalog_vehicle(&cat_path(params), &lib_path(params), cid, params.get("version").and_then(Value::as_i64))?; (r["vehicle"]["id"].as_str().unwrap_or("").to_string(), Some(r)) }
                None => (s(params, "vehicle_id")?, None),
            };
            let mut r = app::categories::apply_vehicle(&lib_path(params), &path(params, "file")?, params.get("group").and_then(Value::as_u64).unwrap_or(0) as usize, &vehicle_id, params.get("daily_km").and_then(Value::as_f64))?;
            if let Some(i) = imported { r["warnings"] = i["warnings"].clone(); }
            Ok(r)
        }
        "catalog_compare" => {
            let family = s(params, "family")?;
            let items: Vec<(String, Option<i64>)> = match (params.get("items"), params.get("ids")) {
                (Some(list), _) => list.as_array().ok_or_else(|| bad("'items' must be an array of {id, version?}"))?.iter().map(|x| Ok((s(x, "id")?, x.get("version").and_then(Value::as_i64)))).collect::<Result<_, AppError>>()?,
                (None, Some(ids)) => ids.as_array().ok_or_else(|| bad("'ids' must be an array of ids"))?.iter().map(|x| x.as_str().map(|i| (i.to_string(), None)).ok_or_else(|| bad("'ids' must be an array of ids"))).collect::<Result<_, _>>()?,
                _ => return Err(bad("give 'ids' or 'items' (2 to 6 records)")),
            };
            app::compare::compare(params.get("source").and_then(Value::as_str).unwrap_or("catalog"), &cat_path(params), &lib_path(params), &family, &items)
        }
        "shared_library_merge" | "shared_library_resolve" => {
            let libs: Vec<(String, PathBuf)> = app::shared_library::configured_libraries().into_iter().map(|l| (l.tag, l.path)).collect();
            let resolve = method == "shared_library_resolve";
            app::library_merge::merge(&lib_path(params), &libs, &s(params, "kind")?, &s(params, "id")?, params.get("choices").unwrap_or(&Value::Null), resolve || flag(params, "apply"))
        }
        "help_topics" => Ok(app::help::topics()),
        "help_search" => app::help::search(&s(params, "query")?, params.get("limit").and_then(Value::as_u64).unwrap_or(10) as usize),
        "help_topic" => app::help::topic(&s(params, "id")?, params.get("section").and_then(Value::as_str)),
        "update_check" => app::help::update_check(params.get("url").and_then(Value::as_str), flag(params, "confirm_network"), env!("CARGO_PKG_VERSION")),
        // Diagnostics and app data (CAT-012).
        "diagnostics" => app::diagnostics::bundle(&path(params, "output")?, &app::diagnostics::BundleOptions {
            project: opt_path(params, "file"), include_customer_data: flag(params, "include_customer_data"), overwrite: flag(params, "overwrite"),
            library: params.get("library").and_then(Value::as_str).map(PathBuf::from), catalog: params.get("catalog").and_then(Value::as_str).map(PathBuf::from) }),
        "diagnostics_errors" => Ok(json!({"errors": app::diagnostics::last_errors(params.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize), "level": app::report_ops::diagnostics_level()})),
        "diagnostics_clear_errors" => app::diagnostics::clear_errors(),
        "app_data_status" => Ok(app::diagnostics::app_data_status()),
        "app_data_migrate" => app::diagnostics::app_data_migrate(),
        // Consumption database (STO-015).
        "consumption_list" => app::consumption::list(&consumption_path(params), params.get("query").and_then(Value::as_str), params.get("category").and_then(Value::as_str)),
        "consumption_get" => app::consumption::get(&consumption_path(params), &s(params, "id")?),
        "consumption_import" => app::consumption::import(&consumption_path(params), &path(params, "source")?, &app::consumption::Meta::from_params(params)?, params.get("utc_offset_h").and_then(Value::as_f64).unwrap_or(0.0)),
        "consumption_export" => app::consumption::export(&consumption_path(params), &s(params, "id")?, &path(params, "output")?),
        "consumption_delete" => app::consumption::delete(&consumption_path(params), &s(params, "id")?),
        "consumption_monthly" => {
            let totals: Vec<f64> = params.get("monthly_kwh").and_then(Value::as_array).map(|a| a.iter().filter_map(Value::as_f64).collect())
                .ok_or_else(|| app::AppError { code: "INVALID_ARGUMENT", message: "monthly_kwh must be a list of 12 numbers".into() })?;
            app::consumption::monthly(&consumption_path(params), &s(params, "shape")?, &totals, &app::consumption::Meta::from_params(params)?)
        }
        "consumption_apply" => app::consumption::apply(&consumption_path(params), &path(params, "file")?, &s(params, "id")?, params.get("annual_kwh").and_then(Value::as_f64), params.get("island").and_then(Value::as_str), params.get("consumer").and_then(Value::as_str)),
        _ => Err(AppError { code: "UNKNOWN_METHOD", message: format!("unknown method '{method}'") }),
    }
}

/// Add the environmental outputs (avoided CO2 for the project's emission factor) to a results object.
fn with_environment(file: &std::path::Path, r: &solarcraft_engine::SimResult, mut out: Value) -> Value {
    if let Ok(project) = app::get_project(file) { out["environment"] = v(&solarcraft_report::environment::compute(&project, r)); }
    out
}

/// Compact result summary (hourly series are fetched with `results_hours`).
pub fn summary(r: &solarcraft_engine::SimResult) -> Value {
    json!({"annual": r.annual, "manifest": r.manifest, "warnings": r.warnings, "balance": r.balance, "electrical": r.electrical,
           "array_irradiation": r.array_irradiation,
           "wiring": {"dc_kwh": r.hourly.dc_cable_wh.iter().map(|&w| f64::from(w)).sum::<f64>() / 1000.0,
               "ac_kwh": r.flows.ac_cable_loss.iter().map(|&w| f64::from(w)).sum::<f64>() / 1000.0},
           "ev": r.ev, "heating": r.heating, "island_finance": r.island_finance,
           "fleet": r.fleet, "heat_store": r.heat_store, "clusters": r.clusters, "routed_cables": r.routed_cables,
           "consumer_loads": r.hourly.consumer_loads.iter().map(|load| json!({
               "id":load.id, "name":load.name, "annual_kwh":load.wh.iter().map(|&wh| f64::from(wh)).sum::<f64>() / 1000.0,
           })).collect::<Vec<_>>(),
           "battery_banks": r.flows.battery_banks.iter().map(|bank| json!({
               "battery_id":bank.battery_id, "units":bank.units,
               "hybrid_unit_id":bank.hybrid_unit_id,
               "charge_kwh":bank.charge_wh.iter().map(|&v| f64::from(v)).sum::<f64>() / 1000.0,
               "grid_charge_kwh":bank.charge_grid_wh.iter().map(|&v| f64::from(v)).sum::<f64>() / 1000.0,
               "discharge_kwh":bank.discharge_wh.iter().map(|&v| f64::from(v)).sum::<f64>() / 1000.0,
           })).collect::<Vec<_>>(),
           "finance": r.finance.as_ref().map(|f| json!({"currency": f.currency, "investment": f.investment, "npv": f.npv, "irr_pct": f.irr_pct, "payback_years": f.payback_years, "lcoe_per_kwh": f.lcoe_per_kwh, "bill_without": f.bill_without, "bill_with": f.bill_with, "consumers": f.consumers}))})
}

/// Envelope used over the C ABI: `{"method": "...", "params": {...}}` →
/// `{"ok": true, "result": ...}` or `{"ok": false, "error": {"code", "message"}}`.
pub fn invoke_json(request: &str, progress: &mut dyn FnMut(f64) -> bool) -> String {
    let resp = match serde_json::from_str::<Value>(request) {
        Err(e) => json!({"ok": false, "error": {"code": "INVALID_REQUEST", "message": e.to_string()}}),
        Ok(req) => {
            let method = req.get("method").and_then(Value::as_str).unwrap_or("");
            let params = req.get("params").cloned().unwrap_or(json!({}));
            match dispatch(method, &params, progress) {
                Ok(result) => json!({"ok": true, "result": result}),
                Err(e) => json!({"ok": false, "error": {"code": e.code, "message": e.message}}),
            }
        }
    };
    resp.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_offline_flow_through_json() {
        let dir = std::env::temp_dir().join(format!("sc-api-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("p.solarcraft");
        let _ = std::fs::remove_file(&f);
        let fs = f.to_str().unwrap();
        let call = |m: &str, p: Value| -> Value { serde_json::from_str(&invoke_json(&json!({"method": m, "params": p}).to_string(), &mut |_| true)).unwrap() };
        assert_eq!(call("create_project", json!({"file": fs, "name": "Cali", "latitude": 3.4516, "longitude": -76.532, "target_kwp": 3}))["ok"], json!(true));
        assert_eq!(call("simulate", json!({"file": fs}))["error"]["code"], json!("WEATHER_MISSING"));
        assert_eq!(call("fetch_weather_pvgis", json!({"file": fs}))["error"]["code"], json!("CONSENT_REQUIRED"));
        assert_eq!(call("use_demo_weather", json!({"file": fs}))["ok"], json!(true));
        let roof = call("set_roof", json!({"file": fs, "outline": [[0,0],[8,0],[8,5],[0,5]], "obstacles": [[[3,2],[4,2],[4,3],[3,3]]], "params": {"setback": 0.5}}));
        assert!(roof["result"]["modules_fit"].as_u64().unwrap() > 6, "{roof}");
        assert_eq!(call("set_roof", json!({"file": fs, "outline": null}))["result"]["modules_fit"], json!(null));
        let r = call("simulate", json!({"file": fs}));
        assert!(r["result"]["annual"]["ac_kwh"].as_f64().is_some_and(|x| x > 1000.0), "{r}");
        let e = call("explain", json!({"file": fs}));
        assert_eq!(e["result"]["monthly"].as_array().unwrap().len(), 12);
        let out = dir.join("r.pdf");
        let rep = call("export_report", json!({"file": fs, "output": out.to_str().unwrap(), "format": "pdf", "lang": "es"}));
        assert_eq!(rep["ok"], json!(true), "{rep}");
        assert!(std::fs::read(&out).unwrap().starts_with(b"%PDF"));
        assert_eq!(rep["result"]["report_type"], "customer_extended");
        assert_eq!(call("report_preview", json!({"file": fs, "report_type": "customer_short"}))["result"]["report_type"], "customer_short");
        assert_eq!(call("report_preview", json!({"file": fs, "report_type": "unknown"}))["error"]["code"], "INVALID_ARGUMENT");
        assert_eq!(call("set_fields", json!({"file": fs, "edits": [{"pointer": "/simulation/pv_model", "value": "two_diode"}]}))["ok"], true);
        assert_eq!(call("results_summary", json!({"file": fs}))["error"]["code"], "NO_RESULTS");
        let two = call("simulate", json!({"file": fs}));
        assert_eq!(two["ok"], true, "{two}");
        assert_eq!(two["result"]["manifest"]["pv_model"], "two_diode");
        assert_ne!(r["result"]["annual"]["ac_kwh"], two["result"]["annual"]["ac_kwh"]);
        assert_eq!(call("nope", json!({}))["error"]["code"], json!("UNKNOWN_METHOD"));
        assert_eq!(serde_json::from_str::<Value>(&invoke_json("{bad", &mut |_| true)).unwrap()["error"]["code"], json!("INVALID_REQUEST"));
        std::fs::remove_dir_all(&dir).ok();
    }
}
