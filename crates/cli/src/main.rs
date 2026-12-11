// SPDX-License-Identifier: GPL-3.0-or-later
//! `solarcraft` command-line interface: a thin layer over solarcraft-app.
//! Exit codes: 0 success, 1 error, 2 project has validation errors.
use clap::{Parser, Subcommand, ValueEnum};
use serde_json::{json, Value};
use solarcraft_app as app;
use solarcraft_model::validate::Severity;
use std::path::PathBuf;
use std::process::ExitCode;

#[derive(Parser)]
#[command(name = "solarcraft", version, about = "SolarCraft photovoltaic design and simulation")]
struct Cli {
    /// Machine-readable JSON output.
    #[arg(long, global = true)]
    json: bool,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Clone, Copy, ValueEnum)]
enum Mode { Easy, Detailed }

#[derive(Clone, Copy, ValueEnum)]
enum OptionsAction { Get, Set }

#[derive(Clone, Copy, ValueEnum)]
enum Format { Pdf, Docx }

#[derive(Clone, Copy, ValueEnum)]
enum ResultsFormat { Csv, Json }

#[derive(Clone, Copy, ValueEnum)]
enum Aggregation { Hourly, Daily, Monthly, Annual }

#[derive(Clone, Copy, ValueEnum)]
enum ReportLayout { CustomerShort, CustomerExtended, SystemPlanner, Presentation }

#[derive(Subcommand)]
enum Cmd {
    /// Create a new project (Easy mode).
    New { file: PathBuf, #[arg(long)] name: String, #[arg(long, allow_hyphen_values = true)] lat: f64, #[arg(long, allow_hyphen_values = true)] lon: f64, #[arg(long)] kwp: Option<f64> },
    /// Show the project.
    Show { file: PathBuf },
    /// Off-grid sizing sweep: PV kWp x battery kWh (x generator kVA); lists autonomy, LOLP, generator hours and cost.
    Sizing {
        file: PathBuf,
        /// Comma-separated PV sizes, kWp.
        #[arg(long, value_delimiter = ',', required = true)] pv: Vec<f64>,
        /// Comma-separated battery energies, kWh.
        #[arg(long, value_delimiter = ',', required = true)] battery: Vec<f64>,
        /// Comma-separated generator sizes, kVA (off_grid_generator workflow).
        #[arg(long, value_delimiter = ',')] generator: Vec<f64>,
        /// Largest acceptable loss of load probability (fraction).
        #[arg(long, default_value_t = 0.01)] lolp: f64,
    },
    /// Set fields: `/json/pointer=value` (value is JSON; bare words are strings).
    Set { file: PathBuf, #[arg(required = true)] assignments: Vec<String> },
    /// Switch design mode (never loses data).
    Mode { file: PathBuf, mode: Mode },
    /// Validate the design.
    Validate { file: PathBuf },
    /// Weather data.
    #[command(subcommand)]
    Weather(WeatherCmd),
    /// Add a user-authored module from datasheet values.
    AddModule { file: PathBuf, #[arg(long)] spec: PathBuf },
    /// Run the annual simulation.
    Simulate { file: PathBuf },
    /// Explain the latest results (loss waterfall and monthly table).
    Explain { file: PathBuf },
    /// Generate the customer report (PDF or editable DOCX).
    Report { file: PathBuf, #[arg(short, long)] out: PathBuf, #[arg(long)] lang: Option<String>, #[arg(long, value_enum, default_value_t = Format::Pdf)] format: Format, #[arg(long, default_value = "")] designer: String,
        #[arg(long, value_enum, default_value_t = ReportLayout::CustomerExtended)] report_type: ReportLayout,
        /// Saved company template (see `report-template list`).
        #[arg(long)] template: Option<String>,
        /// Display units: metric or imperial.
        #[arg(long)] units: Option<String> },
    /// Company report templates: list, save from a JSON file, apply to a project, delete.
    ReportTemplate { action: String, #[arg(long)] name: Option<String>, #[arg(long)] json: Option<PathBuf>, #[arg(long)] file: Option<PathBuf> },
    /// Render a configurable chart of the latest results from a JSON spec file (SVG or PNG by extension).
    Chart { file: PathBuf, #[arg(long)] spec: PathBuf, #[arg(short, long)] out: PathBuf, #[arg(long)] lang: Option<String> },
    /// Per-user options (same document as the Options dialog): `options get [key]`, `options set key=value ...` (value is JSON, bare words are strings, `null` clears a key).
    Options { action: OptionsAction, /// Key for `get`, or `key=value` assignments for `set`.
        args: Vec<String> },
    /// Undo the last change.
    Undo { file: PathBuf },
    /// Redo the last undone change (any new edit clears what can be redone).
    Redo { file: PathBuf },
    /// Restore a project from a backup made with `export` (refuses newer schemas; keeps an existing destination unless --overwrite).
    Restore { backup: PathBuf, dest: PathBuf, #[arg(long)] overwrite: bool },
    /// Import PVsyst .PAN (module) and .OND (inverter) files, a folder of them, or a CEC/Sandia inverter table (.csv, rows filtered with --match), into a project (--file) and/or the user library (--library).
    ImportEquipment { source: PathBuf, #[arg(long)] kind: Option<String>, #[arg(long)] file: Option<PathBuf>, #[arg(long)] library: Option<PathBuf>, #[arg(long = "match")] name_match: Option<String> },
    /// User equipment library: export, import (CSV/JSON with header mapping and duplicate detection).
    #[command(subcommand)]
    Library(LibraryCmd),
    /// Consumption library: list, import, export, apply a profile to a project, or scale a shape to monthly totals.
    #[command(subcommand)]
    Consumption(ConsumptionCmd),
    /// Catalog revisions newer than the ones pinned in the project, with a field-by-field diff.
    EquipmentUpdates { file: PathBuf, #[arg(long)] catalog: Option<PathBuf> },
    /// Update a pinned equipment record to a newer catalog revision.
    UpdateEquipment { file: PathBuf, kind: String, id: String, #[arg(long)] to_version: Option<i64>, #[arg(long)] force: bool, #[arg(long)] catalog: Option<PathBuf> },
    /// Project templates (design without results, weather or customer data).
    #[command(subcommand)]
    Template(TemplateCmd),
    /// Defaults for new projects: `defaults` shows them, `defaults '{"albedo": 0.25}'` merges (null removes a key).
    Defaults { value: Option<String>, #[arg(long)] replace: bool },
    /// Recently opened or created projects.
    Recent { #[arg(long, default_value_t = 10)] limit: usize, #[arg(long)] prune: bool },
    /// List SolarCraft's example projects, or create them in a folder.
    Examples { dir: Option<PathBuf>, #[arg(long)] overwrite: bool },
    /// Show the change history.
    History { file: PathBuf, #[arg(long, default_value_t = 20)] limit: usize },
    /// Write a compact portable copy.
    Export { file: PathBuf, dest: PathBuf },
    /// Replace a plant section from a JSON file or inline JSON (grid, loads, storage, tariff, economics, electrical, …).
    Section { file: PathBuf, section: String, value: String },
    /// Add an equipment record (module, inverter, battery, battery_inverter) from a JSON file to the project.
    Equipment { file: PathBuf, kind: String, spec: PathBuf },
    /// Import a metered consumption series (one value per line; kWh per interval or kW with --unit kw).
    Load { file: PathBuf, source: PathBuf, #[arg(long, default_value = "kwh")] unit: String,
        /// Leap-year (366-day) files: `drop` 29 February (default) or `fold` it into 28 February.
        #[arg(long, default_value = "drop")] leap_day: String },
    /// Show the inverter/MPPT stringing and its checks.
    Stringing { file: PathBuf },
    /// Bill of materials: modules, inverters, optimizers, batteries, cables, connectors, mounting and protection devices.
    Bom { file: PathBuf },
    /// Suggested protection devices (string fuses, DC isolators, AC breakers, RCDs, SPDs) with the rule behind each.
    Protection { file: PathBuf },
    /// Energy balance, battery and grid totals of the latest run.
    Balance { file: PathBuf },
    /// Hours behind the totals: --day 172, --top import, or --start/--count.
    Hours { file: PathBuf, #[arg(long)] day: Option<u32>, #[arg(long)] top: Option<String>, #[arg(long, default_value_t = 0)] start: u32, #[arg(long, default_value_t = 24)] count: u32 },
    /// Cash flow of the latest run.
    Cashflow { file: PathBuf },
    /// One-at-a-time sensitivity of NPV, IRR, payback and LCOE on the stored cash flow (tornado data).
    Sensitivity { file: PathBuf, /// Variables: investment, electricity_price, feed_in_price, yield, interest_rate, escalation, om, discount_rate (default all).
        #[arg(long, value_delimiter = ',')] variables: Option<Vec<String>>, /// Steps in percent (percentage points for rates), e.g. -20,-10,10,20.
        #[arg(long, value_delimiter = ',', allow_hyphen_values = true)] steps: Option<Vec<f64>>,
        /// Re-run the simulation with scaled irradiance for the yield curve instead of scaling the stored bills.
        #[arg(long)] resimulate: bool },
    /// Largest loan that keeps the minimum debt service coverage ratio at the target.
    SizeDebt { file: PathBuf, #[arg(long)] target_dscr: f64, #[arg(long)] rate: f64, #[arg(long)] years: u32,
        #[arg(long, default_value = "annuity")] repayment: String, #[arg(long, default_value_t = 0)] grace_years: u32 },
    /// Export the latest results as CSV or JSON (hourly, daily, monthly or annual) with chosen data points.
    /// (`export` writes a portable copy of the project; this writes the results.)
    ExportResults {
        file: PathBuf,
        /// Output file; without it the data is printed.
        #[arg(short, long)] out: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = ResultsFormat::Csv)] format: ResultsFormat,
        #[arg(long, value_enum, default_value_t = Aggregation::Hourly)] aggregation: Aggregation,
        /// Comma-separated channel keys, or `all`. Default: irradiance, temperatures, PV, load, battery and grid flows. See --list.
        #[arg(long)] channels: Option<String>,
        /// Print the available channels with units and exit.
        #[arg(long)] list: bool,
        /// Energy in Wh instead of kWh.
        #[arg(long)] wh: bool,
        /// Decimal comma (the separator becomes `;` unless --separator is given).
        #[arg(long)] decimal_comma: bool,
        /// Column separator: comma, semicolon, tab, pipe or space.
        #[arg(long)] separator: Option<String>,
        /// Digits after the decimal separator (0 to 12).
        #[arg(long)] decimals: Option<u32>,
        /// Header: units (default), names or none.
        #[arg(long)] header: Option<String>,
    },
    /// Save the current design as a named variant.
    Variant { file: PathBuf, name: String },
    /// Simulate the current design and all variants side by side.
    Compare { file: PathBuf },
    /// 3D scene: show, edit (JSON transaction), bind a field to an array, view (SVG), shading, export, import.
    Scene { #[command(subcommand)] cmd: SceneCmd },
    /// Call any API method with JSON parameters (the same contract as the shells and MCP).
    Call { method: String, #[arg(default_value = "{}")] params: String },
}

#[derive(Subcommand)]
enum LibraryCmd {
    /// Write the library (or one kind) to JSON or CSV. --all-revisions makes a lossless JSON backup.
    Export { output: PathBuf, #[arg(long, default_value = "json")] format: String, #[arg(long)] kind: Option<String>, #[arg(long)] all_revisions: bool, #[arg(long)] library: Option<PathBuf> },
    /// Import a JSON or CSV file. --mapping '{"Voc [V]": "v_oc"}' maps headers; --restore puts a full JSON backup back.
    Import { source: PathBuf, #[arg(long)] kind: Option<String>, #[arg(long)] mapping: Option<String>, #[arg(long, default_value = "skip")] on_duplicate: String, #[arg(long)] dry_run: bool, #[arg(long)] restore: bool, #[arg(long)] library: Option<PathBuf> },
}

#[derive(Subcommand)]
enum ConsumptionCmd {
    /// List built-in shapes (`builtin:residential`, ...) and imported profiles; filter by words and category.
    List { query: Option<String>, #[arg(long)] category: Option<String>, #[arg(long)] profiles: Option<PathBuf> },
    /// Import a CSV (one value per line or `timestamp,value`, a full year; `#` header lines carry metadata) with metadata.
    Import { source: PathBuf, #[arg(long)] name: Option<String>, #[arg(long)] description: Option<String>, #[arg(long)] category: Option<String>, #[arg(long)] country: Option<String>,
        #[arg(long, value_delimiter = ',')] tags: Option<Vec<String>>, #[arg(long)] unit: Option<String>, #[arg(long, allow_hyphen_values = true)] utc_offset_h: Option<f64>, #[arg(long)] profiles: Option<PathBuf> },
    /// Write a stored profile as CSV with its metadata (lossless round trip with `import`).
    Export { id: String, output: PathBuf, #[arg(long)] profiles: Option<PathBuf> },
    /// Apply a profile to a project as base load, island load (--island) or consumer load (--consumer); built-in shapes take --annual-kwh.
    Apply { file: PathBuf, id: String, #[arg(long)] annual_kwh: Option<f64>, #[arg(long)] island: Option<String>, #[arg(long)] consumer: Option<String>, #[arg(long)] profiles: Option<PathBuf> },
    /// Scale a profile shape to 12 monthly kWh totals (January to December) and store it as a new profile.
    Monthly { shape: String, #[arg(long, value_delimiter = ',', required = true)] kwh: Vec<f64>, #[arg(long)] name: Option<String>, #[arg(long)] description: Option<String>,
        #[arg(long)] category: Option<String>, #[arg(long)] profiles: Option<PathBuf> },
    /// Delete a stored profile.
    Delete { id: String, #[arg(long)] profiles: Option<PathBuf> },
}

#[derive(Subcommand)]
enum TemplateCmd {
    /// Save the project's design as a template.
    Save { file: PathBuf, name: String, #[arg(long, default_value = "")] description: String, #[arg(long)] dir: Option<PathBuf>, #[arg(long)] include_scene: bool, #[arg(long)] overwrite: bool },
    /// List templates.
    List { #[arg(long)] dir: Option<PathBuf> },
    /// Create a new project from a template (id or file).
    New { template: String, file: PathBuf, #[arg(long)] name: String, #[arg(long, allow_hyphen_values = true)] lat: f64, #[arg(long, allow_hyphen_values = true)] lon: f64, #[arg(long)] dir: Option<PathBuf> },
    /// Delete a template.
    Delete { id: String, #[arg(long)] dir: Option<PathBuf> },
}

#[derive(Subcommand)]
enum WeatherCmd {
    /// Fetch a TMY from PVGIS (sends only the site coordinates).
    Fetch { file: PathBuf },
    /// Import an EPW file or saved PVGIS TMY JSON.
    Import { file: PathBuf, source: PathBuf },
}

/// Progress goes to stderr, and only to a terminal, never into JSON output or a pipe.
fn show_progress(json: bool) -> bool { !json && std::io::IsTerminal::is_terminal(&std::io::stderr()) }

fn print<T: serde::Serialize>(json: bool, v: &T, human: impl FnOnce()) {
    if json { println!("{}", serde_json::to_string_pretty(v).unwrap()); } else { human(); }
}

fn parse_assignment(a: &str) -> Result<(String, Value), String> {
    let (k, v) = a.split_once('=').ok_or_else(|| format!("expected /pointer=value, got '{a}'"))?;
    let ptr = if k.starts_with('/') { k.to_string() } else { format!("/{}", k.replace('.', "/")) };
    Ok((ptr, serde_json::from_str(v).unwrap_or_else(|_| Value::String(v.to_string()))))
}

fn run(cli: Cli) -> Result<ExitCode, app::AppError> {
    let j = cli.json;
    match cli.cmd {
        Cmd::New { file, name, lat, lon, kwp } => {
            let p = app::create_project(&file, &name, lat, lon, kwp)?;
            print(j, &p, || println!("Created {} ({:.2} kWp, {} × {} modules, tilt {}°, azimuth {}°)", file.display(), p.arrays[0].target_kwp.value, p.arrays[0].strings.value, p.arrays[0].modules_per_string.value, p.arrays[0].tilt.value, p.arrays[0].azimuth.value));
        }
        Cmd::Show { file } => { let p = app::get_project(&file)?; println!("{}", serde_json::to_string_pretty(&p).unwrap()); }
        Cmd::Set { file, assignments } => {
            let edits = assignments.iter().map(|a| parse_assignment(a)).collect::<Result<Vec<_>, _>>().map_err(|m| app::AppError { code: "INVALID_ARGUMENT", message: m })?;
            let p = app::set_fields(&file, &edits)?;
            print(j, &p, || println!("Updated {} field(s). Array 1: {:.2} kWp, {} × {} modules", edits.len(), p.arrays[0].target_kwp.value, p.arrays[0].strings.value, p.arrays[0].modules_per_string.value));
        }
        Cmd::Options { action, args } => {
            let invalid = |m: String| app::AppError { code: "INVALID_ARGUMENT", message: m };
            let r = match action {
                OptionsAction::Get => {
                    let all = api("ui_settings", json!({}))?;
                    match args.as_slice() {
                        [] => all,
                        [key] => all["settings"].get(key.as_str()).cloned().ok_or_else(|| invalid(format!("unknown option '{key}'")))?,
                        _ => return Err(invalid("options get takes at most one key".into())),
                    }
                }
                OptionsAction::Set => {
                    if args.is_empty() { return Err(invalid("options set needs key=value assignments".into())); }
                    let mut params = serde_json::Map::new();
                    for a in &args {
                        let (k, v) = a.split_once('=').ok_or_else(|| invalid(format!("'{a}' is not key=value")))?;
                        params.insert(k.trim().to_string(), serde_json::from_str(v).unwrap_or_else(|_| Value::String(v.to_string())));
                    }
                    api("set_ui_settings", Value::Object(params))?
                }
            };
            print(j, &r, || println!("{}", serde_json::to_string_pretty(&r).unwrap_or_default()));
        }
        Cmd::Mode { file, mode } => {
            let m = match mode { Mode::Easy => solarcraft_model::DesignMode::Easy, Mode::Detailed => solarcraft_model::DesignMode::Detailed };
            app::set_mode(&file, m)?; if !j { println!("Mode: {m:?}"); }
        }
        Cmd::Validate { file } => {
            let issues = app::validate_project(&file)?;
            print(j, &issues, || {
                if issues.is_empty() { println!("No issues."); }
                for i in &issues { println!("{:<8} {:<18} {}  [{}]", format!("{:?}", i.severity).to_uppercase(), i.code, i.message, i.pointer); }
            });
            if issues.iter().any(|i| i.severity == Severity::Error) { return Ok(ExitCode::from(2)); }
        }
        Cmd::Weather(WeatherCmd::Fetch { file }) => { let s = app::fetch_weather_pvgis(&file)?; print(j, &s, || weather_summary(&s)); }
        Cmd::Weather(WeatherCmd::Import { file, source }) => { let s = app::import_weather(&file, &source)?; print(j, &s, || weather_summary(&s)); }
        Cmd::AddModule { file, spec } => {
            let text = std::fs::read_to_string(&spec).map_err(|x| app::AppError { code: "FILE_READ", message: x.to_string() })?;
            let input: app::ModuleInput = serde_json::from_str(&text).map_err(|x| app::AppError { code: "INVALID_ARGUMENT", message: format!("module spec: {x}") })?;
            let m = app::add_module(&file, input)?;
            print(j, &m, || {
                let mp = m.model_params.as_ref().unwrap();
                println!("Added {} {} ({:.0} W). Fit: {}{}", m.manufacturer, m.model, m.pmp_stc(), if mp.fit_exact { "exact" } else if mp.fit_acceptable { "approximate (within limits)" } else { "APPROXIMATE — check datasheet" },
                    if mp.fit_exact { String::new() } else { format!(" (Pmp {:+.2} %, γ {:+.3} %/K)", mp.pmp_rel_err * 100.0, mp.gamma_abs_err) });
            });
        }
        Cmd::Simulate { file } => {
            let r = app::simulate(&file, |f| { if show_progress(j) { eprint!("\rSimulating… {:>3.0} %", f * 100.0); } true })?;
            if show_progress(j) { eprintln!(); }
            print(j, &app::api::summary(&r), || {
                let a = &r.annual;
                println!("{:.0} kWh/yr  ·  {:.0} kWh/kWp  ·  PR {:.1} %  ·  {:.2} kWp DC / {:.1} kW AC", a.ac_kwh, a.specific_yield_kwh_kwp, a.performance_ratio * 100.0, a.dc_kwp, a.ac_kw);
                let b = &r.balance;
                if b.load_kwh > 0.0 || b.batt_charge_kwh > 0.0 { println!("Consumption {:.0} kWh · import {:.0} · export {:.0} · self-consumption {:.1} % · autarky {:.1} %", b.load_kwh, b.import_kwh, b.export_kwh, b.self_consumption_rate * 100.0, b.autarky * 100.0); }
                if let Some(f) = &r.finance { println!("NPV {:.0} {} · IRR {} · payback {}", f.npv, f.currency, f.irr_pct.map_or("—".into(), |x| format!("{x:.1} %")), f.payback_years.map_or("—".into(), |x| format!("{x:.1} y"))); }
                for w in &r.warnings { println!("note: {}", w.text); }
            });
        }
        Cmd::Sizing { file, pv, battery, generator, lolp } => {
            let r = app::sizing_ops::offgrid_sizing(&file, &serde_json::json!({"pv_kwp": pv, "battery_kwh": battery, "generator_kva": generator, "target_lolp": lolp}),
                |f| { if show_progress(j) { eprint!("\rSweeping… {:>3.0} %", f * 100.0); } true })?;
            if show_progress(j) { eprintln!(); }
            print(j, &r, || {
                let rows = r["candidates"].as_array().cloned().unwrap_or_default();
                for (i, c) in rows.iter().enumerate() {
                    let n = |k: &str| c[k].as_f64().unwrap_or(0.0);
                    println!("{}{:>7.2} kWp {:>7.1} kWh{}  autonomy {:>6.2} %  LOLP {:.4}  generator {:>5} h  lifetime cost {:>10.0}",
                        if r["recommended"].as_u64() == Some(i as u64) { "* " } else { "  " }, n("pv_kwp"), n("battery_kwh"),
                        c["generator_kva"].as_f64().map_or(String::new(), |g| format!(" {g:>5.1} kVA")), n("autonomy_pct"), n("lolp"), n("generator_hours"), n("lifetime_cost"));
                }
                match r["recommended"].as_u64() { Some(_) => println!("* smallest design meeting LOLP <= {lolp}"), None => println!("No candidate meets LOLP <= {lolp}.") }
            });
        }
        Cmd::Explain { file } => {
            let r = app::latest_results(&file)?.ok_or_else(|| app::AppError { code: "NO_RESULTS", message: "No results yet. Run `solarcraft simulate` first.".into() })?;
            print(j, &serde_json::json!({"irradiance": r.irradiance_ledger, "energy": r.energy_ledger, "monthly": r.monthly, "manifest": r.manifest}), || explain(&r));
        }
        Cmd::Report { file, out, lang, format, designer, report_type, template, units } => {
            let f = match format { Format::Pdf => app::ReportFormat::Pdf, Format::Docx => app::ReportFormat::Docx };
            let report_type = match report_type {
                ReportLayout::CustomerShort => app::ReportType::CustomerShort,
                ReportLayout::CustomerExtended => app::ReportType::CustomerExtended,
                ReportLayout::SystemPlanner => app::ReportType::SystemPlanner,
                ReportLayout::Presentation => app::ReportType::Presentation,
            };
            let lang = lang.unwrap_or_else(app::projects_ops::default_report_language);
            let units = match units.as_deref() { Some(u) => Some(solarcraft_model::report::UnitSystem::parse(u).ok_or_else(|| app::AppError { code: "INVALID_ARGUMENT", message: "--units must be metric or imperial".into() })?), None => None };
            let r = app::generate_report_with(&file, &out, f, &lang, &designer, report_type, &[], &app::report_ops::ReportOpts { template, units })?;
            print(j, &r, || println!("Wrote {} ({} kB, {})", r.path, r.bytes / 1024, r.lang));
        }
        Cmd::ReportTemplate { action, name, json: spec, file } => {
            let need = |o: Option<String>| o.ok_or_else(|| app::AppError { code: "INVALID_ARGUMENT", message: "--name is required".into() });
            let r = match action.as_str() {
                "list" => api("report_template_list", json!({}))?,
                "save" => {
                    let p = spec.ok_or_else(|| app::AppError { code: "INVALID_ARGUMENT", message: "--json <template file> is required".into() })?;
                    let t: Value = serde_json::from_str(&std::fs::read_to_string(&p).map_err(|x| app::AppError { code: "FILE_READ", message: format!("{}: {x}", p.display()) })?).map_err(|x| app::AppError { code: "INVALID_ARGUMENT", message: x.to_string() })?;
                    api("report_template_save", json!({"template": t}))?
                }
                "apply" => api("report_template_apply", json!({"file": file, "name": name}))?,
                "delete" => api("report_template_delete", json!({"name": need(name)?}))?,
                _ => return Err(app::AppError { code: "INVALID_ARGUMENT", message: "action must be list, save, apply or delete".into() }),
            };
            print(j, &r, || println!("{}", serde_json::to_string_pretty(&r).unwrap_or_default()));
        }
        Cmd::Chart { file, spec, out, lang } => {
            let s: Value = serde_json::from_str(&std::fs::read_to_string(&spec).map_err(|x| app::AppError { code: "FILE_READ", message: format!("{}: {x}", spec.display()) })?).map_err(|x| app::AppError { code: "INVALID_ARGUMENT", message: x.to_string() })?;
            let format = if out.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")) { "png" } else { "svg" };
            let lang = lang.unwrap_or_else(app::projects_ops::default_report_language);
            let r = api("chart", json!({"file": file, "spec": s, "format": format, "output": out, "lang": lang}))?;
            print(j, &r, || println!("Wrote {} ({} bytes)", out.display(), r["bytes"]));
        }
        Cmd::Redo { file } => { match app::redo(&file)? { Some(_) => println!("Redone."), None => println!("Nothing to redo.") } }
        Cmd::Restore { backup, dest, overwrite } => {
            let r = api("restore_backup", json!({"source": backup, "file": dest, "overwrite": overwrite}))?;
            print(j, &r, || println!("Restored {} ({} blobs, {} changes)", dest.display(), r["blobs"], r["changes"]));
        }
        Cmd::ImportEquipment { source, kind, file, library, name_match } => {
            let mut p = json!({"source": source, "kind": kind, "match": name_match});
            if let Some(f) = file { p["file"] = json!(f); }
            if let Some(l) = library { p["library"] = json!(l); }
            let r = api("import_equipment_file", p)?;
            print(j, &r, || {
                for i in r["items"].as_array().into_iter().flatten() {
                    println!("{:<8} {} ({} {}), {}", i["kind"].as_str().unwrap_or(""), i["record"]["id"].as_str().unwrap_or(""), i["record"]["manufacturer"].as_str().unwrap_or(""), i["record"]["model"].as_str().unwrap_or(""), i["encoding"].as_str().unwrap_or(""));
                    for w in i["warnings"].as_array().into_iter().flatten() { println!("    warning: {}", w.as_str().unwrap_or("")); }
                    let ig = i["ignored_keys"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default();
                    if !ig.is_empty() { println!("    not imported: {ig}"); }
                }
                for x in r["errors"].as_array().into_iter().flatten() { println!("ERROR    {}: {}", x["file"].as_str().unwrap_or(""), x["message"].as_str().unwrap_or("")); }
            });
        }
        Cmd::Consumption(cmd) => {
            let with = |mut p: Value, profiles: &Option<PathBuf>| { if let Some(l) = profiles { p["profiles"] = json!(l); } p };
            let r = match cmd {
                ConsumptionCmd::List { query, category, profiles } => api("consumption_list", with(json!({"query": query, "category": category}), &profiles))?,
                ConsumptionCmd::Import { source, name, description, category, country, tags, unit, utc_offset_h, profiles } =>
                    api("consumption_import", with(json!({"source": source, "name": name, "description": description, "category": category, "country": country, "tags": tags, "unit": unit, "utc_offset_h": utc_offset_h}), &profiles))?,
                ConsumptionCmd::Export { id, output, profiles } => api("consumption_export", with(json!({"id": id, "output": output}), &profiles))?,
                ConsumptionCmd::Apply { file, id, annual_kwh, island, consumer, profiles } =>
                    api("consumption_apply", with(json!({"file": file, "id": id, "annual_kwh": annual_kwh, "island": island, "consumer": consumer}), &profiles))?,
                ConsumptionCmd::Monthly { shape, kwh, name, description, category, profiles } =>
                    api("consumption_monthly", with(json!({"shape": shape, "monthly_kwh": kwh, "name": name, "description": description, "category": category}), &profiles))?,
                ConsumptionCmd::Delete { id, profiles } => api("consumption_delete", with(json!({"id": id}), &profiles))?,
            };
            print(j, &r, || {
                if let Some(list) = r["profiles"].as_array() {
                    for x in list {
                        println!("{:<22} {:<34} {:<12} {:>10} kWh  {}", x["id"].as_str().unwrap_or(""), x["name"].as_str().unwrap_or(""), x["category"].as_str().unwrap_or(""),
                            x["annual_kwh"].as_f64().map_or("-".to_string(), |v| format!("{v:.0}")), x["description"].as_str().unwrap_or(""));
                    }
                } else { println!("{}", serde_json::to_string_pretty(&r).unwrap()); }
            });
        }
        Cmd::Library(cmd) => match cmd {
            LibraryCmd::Export { output, format, kind, all_revisions, library } => {
                let mut p = json!({"output": output, "format": format, "kind": kind, "all_revisions": all_revisions});
                if let Some(l) = library { p["library"] = json!(l); }
                let r = api("library_export", p)?;
                print(j, &r, || println!("Wrote {} ({} records, {} bytes)", output.display(), r["records"], r["bytes"]));
            }
            LibraryCmd::Import { source, kind, mapping, on_duplicate, dry_run, restore, library } => {
                let mut p = json!({"source": source, "kind": kind, "on_duplicate": on_duplicate, "dry_run": dry_run});
                if let Some(m) = mapping { p["mapping"] = serde_json::from_str(&m).map_err(|x| app::AppError { code: "INVALID_ARGUMENT", message: format!("mapping: {x}") })?; }
                if restore { p["mode"] = json!("restore"); }
                if let Some(l) = library { p["library"] = json!(l); }
                let r = api("library_import_data", p)?;
                print(j, &r, || {
                    println!("{}", serde_json::to_string_pretty(&r).unwrap());
                });
            }
        },
        Cmd::EquipmentUpdates { file, catalog } => {
            let r = api("equipment_updates", json!({"file": file, "catalog": catalog}))?;
            print(j, &r, || {
                for u in r["updates"].as_array().into_iter().flatten() {
                    println!("{} {} [{}]: catalog revision {} -> {} ({} fields){}", u["kind"].as_str().unwrap_or(""), u["name"].as_str().unwrap_or(""), u["id"].as_str().unwrap_or(""), u["pinned_version"], u["latest_version"], u["changed_fields"], if u["locally_modified"] == Value::Bool(true) { "  [edited in this project]" } else { "" });
                    for c in u["changes"].as_array().into_iter().flatten() { println!("    {:<28} {} -> {}", c["path"].as_str().unwrap_or(""), c["old"], c["new"]); }
                }
                println!("{} update(s), {} up to date", r["updates"].as_array().map_or(0, Vec::len), r["up_to_date"]);
            });
        }
        Cmd::UpdateEquipment { file, kind, id, to_version, force, catalog } => {
            let r = api("apply_equipment_update", json!({"file": file, "kind": kind, "id": id, "to_version": to_version, "force": force, "catalog": catalog}))?;
            print(j, &r, || println!("Updated {} {} to revision {} ({} fields changed). Re-run the simulation.", kind, r["new_id"].as_str().unwrap_or(""), r["to_version"], r["changes"].as_array().map_or(0, Vec::len)));
        }
        Cmd::Template(cmd) => match cmd {
            TemplateCmd::Save { file, name, description, dir, include_scene, overwrite } => {
                let r = api("save_template", json!({"file": file, "name": name, "description": description, "dir": dir, "include_scene": include_scene, "overwrite": overwrite}))?;
                print(j, &r, || println!("Saved template {} ({})", r["name"].as_str().unwrap_or(""), r["file"].as_str().unwrap_or("")));
            }
            TemplateCmd::List { dir } => {
                let r = api("list_templates", json!({"dir": dir}))?;
                print(j, &r, || for t in r["templates"].as_array().into_iter().flatten() { println!("{:<28} {}{}", t["id"].as_str().unwrap_or(""), t["name"].as_str().unwrap_or(""), if t["usable"] == Value::Bool(false) { "  (needs a newer SolarCraft)" } else { "" }); });
            }
            TemplateCmd::New { template, file, name, lat, lon, dir } => {
                let r = api("create_from_template", json!({"template": template, "file": file, "name": name, "latitude": lat, "longitude": lon, "dir": dir}))?;
                print(j, &r, || println!("Created {} from template {}", file.display(), r["template"].as_str().unwrap_or("")));
            }
            TemplateCmd::Delete { id, dir } => { let r = api("delete_template", json!({"id": id, "dir": dir}))?; print(j, &r, || println!("Deleted template {id}")); }
        },
        Cmd::Defaults { value, replace } => {
            let r = match value {
                Some(v) => api("set_user_defaults", json!({"defaults": serde_json::from_str::<Value>(&v).map_err(|x| app::AppError { code: "INVALID_ARGUMENT", message: format!("defaults: {x}") })?, "replace": replace}))?,
                None => api("user_defaults", json!({}))?,
            };
            println!("{}", serde_json::to_string_pretty(&r).unwrap());
        }
        Cmd::Recent { limit, prune } => {
            let r = api("recent_projects", json!({"limit": limit, "prune": prune}))?;
            print(j, &r, || for p in r["projects"].as_array().into_iter().flatten() { println!("{}  {}{}", p["name"].as_str().unwrap_or(""), p["path"].as_str().unwrap_or(""), if p["exists"] == Value::Bool(false) { "  (missing)" } else { "" }); });
        }
        Cmd::Examples { dir, overwrite } => {
            let r = api("example_projects", json!({"dir": dir, "overwrite": overwrite}))?;
            print(j, &r, || {
                for x in r["examples"].as_array().into_iter().flatten() { println!("{:<30} {}", x["id"].as_str().unwrap_or(""), x["name"].as_str().unwrap_or("")); }
                for x in r["created"].as_array().into_iter().flatten() { println!("Created {}", x["file"].as_str().unwrap_or("")); }
            });
        }
        Cmd::Undo { file } => { match app::undo(&file)? { Some(_) => println!("Undone."), None => println!("Nothing to undo.") } }
        Cmd::History { file, limit } => { for (seq, op, at) in app::history(&file, limit)? { println!("{seq:>5}  {at}  {op}"); } }
        Cmd::Export { file, dest } => { app::export_copy(&file, &dest)?; println!("Wrote {}", dest.display()); }
        Cmd::Section { file, section, value } => {
            let text = if std::path::Path::new(&value).is_file() { std::fs::read_to_string(&value).map_err(|x| app::AppError { code: "FILE_READ", message: x.to_string() })? } else { value };
            let v: Value = serde_json::from_str(&text).map_err(|x| app::AppError { code: "INVALID_ARGUMENT", message: format!("value: {x}") })?;
            let r = api("set_section", serde_json::json!({"file": file, "section": section, "value": v}))?;
            print(j, &r, || { println!("Updated {section}."); issues(&r["issues"]); });
        }
        Cmd::Equipment { file, kind, spec } => {
            let text = std::fs::read_to_string(&spec).map_err(|x| app::AppError { code: "FILE_READ", message: x.to_string() })?;
            let rec: Value = serde_json::from_str(&text).map_err(|x| app::AppError { code: "INVALID_ARGUMENT", message: x.to_string() })?;
            let r = app::plant_ops::add_equipment(&file, &kind, &rec)?;
            print(j, &r, || println!("Added {kind} {} ({} {})", r["id"].as_str().unwrap_or(""), r["manufacturer"].as_str().unwrap_or(""), r["model"].as_str().unwrap_or("")));
        }
        Cmd::Load { file, source, unit, leap_day } => {
            let r = app::plant_ops::import_load_with_leap(&file, &source, &unit, None, None, &leap_day)?;
            print(j, &r, || {
                println!("Imported {} values ({} min) — {:.0} kWh/yr", r["values"], r["step_minutes"], r["annual_kwh"].as_f64().unwrap_or(0.0));
                if let Some(l) = r.get("leap_day") { println!("Leap day: {}", l["note"].as_str().unwrap_or("")); }
            });
        }
        Cmd::Stringing { file } => {
            let r = app::plant_ops::stringing(&file)?;
            print(j, &r, || {
                println!("Stringing: {}", if r["manual"].as_bool() == Some(true) { "manual" } else { "derived from the arrays" });
                for u in r["inverters"].as_array().into_iter().flatten() {
                    println!("  {} [{}]{}", u["unit"]["name"].as_str().unwrap_or(""), u["unit"]["id"].as_str().unwrap_or(""), if u["has_battery_port"] == Value::Bool(true) { "  (battery port)" } else { "" });
                    for (i, m) in u["unit"]["mppts"].as_array().into_iter().flatten().enumerate() {
                        let g: Vec<String> = m.as_array().into_iter().flatten().map(|g| format!("{} × {} modules ({})", g["strings"], g["modules_per_string"], g["array_id"].as_str().unwrap_or(""))).collect();
                        println!("    MPPT {}: {}", i + 1, if g.is_empty() { "—".into() } else { g.join(" + ") });
                    }
                }
                issues(&r["issues"]);
            });
        }
        Cmd::Bom { file } => {
            let r = app::bom_ops::bill_of_materials(&file)?;
            print(j, &r, || {
                println!("{:<18} {:<14} {:<42} {:>9} {:<4} Source", "Category", "Manufacturer", "Model", "Quantity", "Unit");
                for l in r["lines"].as_array().into_iter().flatten() {
                    println!("{:<18} {:<14} {:<42} {:>9} {:<4} {}", l["category"].as_str().unwrap_or(""), l["manufacturer"].as_str().unwrap_or(""),
                        l["model"].as_str().unwrap_or(""), l["quantity"], l["unit"].as_str().unwrap_or(""), l["source"].as_str().unwrap_or(""));
                }
            });
        }
        Cmd::Protection { file } => {
            let r = app::bom_ops::protection_devices(&file)?;
            print(j, &r, || {
                for d in r["devices"].as_array().into_iter().flatten() {
                    println!("{:<12} {:<28} x{:<3} {}{}", d["kind"].as_str().unwrap_or(""), d["unit_name"].as_str().unwrap_or(""), d["quantity"],
                        d["designation"].as_str().unwrap_or(""), d["note"].as_str().filter(|n| !n.is_empty()).map(|n| format!("  [{n}]")).unwrap_or_default());
                }
            });
        }
        Cmd::Balance { file } => {
            let r = app::latest_results(&file)?.ok_or_else(|| app::AppError { code: "NO_RESULTS", message: "No results yet. Run `solarcraft simulate` first.".into() })?;
            print(j, &serde_json::json!({"balance": r.balance, "electrical": r.electrical}), || balance(&r));
        }
        Cmd::Hours { file, day, top, start, count } => {
            let q = serde_json::json!({"day_of_year": day, "top": top, "start": start, "count": count});
            let r = app::plant_ops::results_hours(&file, &q)?;
            print(j, &r, || {
                println!("{:>5} {:>3} {:>3} {:>5} {:>7} {:>7} {:>7} {:>7} {:>7} {:>7} {:>6} {:>7} {:>7}", "idx", "mo", "day", "hour", "PV AC", "load", "→batt", "batt→", "import", "export", "SOC%", "backup", "curtail");
                for h in r["hours"].as_array().into_iter().flatten() {
                    let g = |k: &str| h[k].as_f64().unwrap_or(0.0);
                    println!("{:>5} {:>3} {:>3} {:>5} {:>7.0} {:>7.0} {:>7.0} {:>7.0} {:>7.0} {:>7.0} {:>6.1} {:>7.0} {:>7.0}  {}", g("index"), g("month"), g("day_of_year"), format!("{:02}:00", g("hour") as u32), g("pv_ac_wh"), g("load_wh"), g("batt_charge_wh"), g("batt_discharge_wh"), g("import_wh"), g("export_wh"), g("soc_pct"), g("backup_wh"), g("curtailed_wh"), if h["outage"] == Value::Bool(true) { "OUTAGE" } else { "" });
                }
                println!("(Wh per hour; totals kWh: {})", r["totals_kwh"]);
            });
        }
        Cmd::Cashflow { file } => {
            let r = app::latest_results(&file)?.ok_or_else(|| app::AppError { code: "NO_RESULTS", message: "No results yet. Run `solarcraft simulate` first.".into() })?;
            let f = r.finance.clone().unwrap_or_default();
            print(j, &f, || {
                println!("Bill year 1 without PV: {:.0} {c}; with PV: {:.0} {c} (export credit {:.0})", f.bill_without.total, f.bill_with.total, f.bill_with.export_credit, c = f.currency);
                println!("{:>4} {:>12} {:>12} {:>10} {:>12} {:>10} {:>12} {:>13}", "year", "savings", "export", "O&M", "replacement", "loan", "cash flow", "cumulative");
                for y in &f.years { println!("{:>4} {:>12.0} {:>12.0} {:>10.0} {:>12.0} {:>10.0} {:>12.0} {:>13.0}", y.year, y.savings, y.export_revenue, y.om, y.replacements, y.loan, y.cash_flow, y.cumulative); }
                println!("Investment {:.0} · NPV {:.0} · IRR {} · payback {} · LCOE {:.3}/kWh", f.investment, f.npv, f.irr_pct.map_or("—".into(), |x| format!("{x:.1} %")), f.payback_years.map_or("—".into(), |x| format!("{x:.1} y")), f.lcoe_per_kwh);
            });
        }
        Cmd::Sensitivity { file, variables, steps, resimulate } => {
            let r = app::finance_ops::sensitivity(&file, &serde_json::json!({"variables": variables, "steps": steps, "resimulate": resimulate}),
                &mut |f| { if show_progress(j) { eprint!("\rRe-simulating… {:>3.0} %", f * 100.0); } true })?;
            if resimulate && show_progress(j) { eprintln!(); }
            print(j, &r, || {
                println!("Base NPV {:.0} {}", r["base"]["npv"].as_f64().unwrap_or(0.0), r["currency"].as_str().unwrap_or(""));
                for c in r["curves"].as_array().into_iter().flatten() {
                    println!("{:<18} NPV {:>10.0} … {:>10.0}  swing {:>9.0} ({})", c["variable"].as_str().unwrap_or(""), c["npv_low"].as_f64().unwrap_or(0.0), c["npv_high"].as_f64().unwrap_or(0.0), c["npv_swing"].as_f64().unwrap_or(0.0), c["unit"].as_str().unwrap_or(""));
                }
            });
        }
        Cmd::SizeDebt { file, target_dscr, rate, years, repayment, grace_years } => {
            let r = app::finance_ops::size_debt(&file, &serde_json::json!({"target_dscr": target_dscr, "rate_pct": rate, "years": years, "repayment": repayment, "grace_years": grace_years}))?;
            print(j, &r, || {
                println!("Maximum loan {:.0} ({:.1} % of the investment){}{}", r["amount"].as_f64().unwrap_or(0.0), r["gearing_pct"].as_f64().unwrap_or(0.0),
                    if r["capped_by_investment"] == true { " · limited by the investment" } else { "" }, if r["infeasible"] == true { " · target not reachable" } else { "" });
                if let Some(b) = r.get("bankability").filter(|b| !b.is_null()) { println!("min DSCR {:.2} · avg DSCR {:.2} · LLCR {:.2} · PLCR {:.2}", b["min_dscr"].as_f64().unwrap_or(0.0), b["avg_dscr"].as_f64().unwrap_or(0.0), b["llcr"].as_f64().unwrap_or(0.0), b["plcr"].as_f64().unwrap_or(0.0)); }
            });
        }
        Cmd::ExportResults { file, out, format, aggregation, channels, list, wh, decimal_comma, separator, decimals, header } => {
            if list {
                let r = api("results_channels", json!({"file": file}))?;
                print(j, &r, || { for c in r["channels"].as_array().into_iter().flatten() { println!("{:<24} {:<8} {:<5} {}", c["key"].as_str().unwrap_or(""), c["unit"].as_str().unwrap_or(""), c["aggregation"].as_str().unwrap_or(""), c["label"].as_str().unwrap_or("")); } });
                return Ok(ExitCode::SUCCESS);
            }
            let mut p = json!({"file": file, "format": match format { ResultsFormat::Csv => "csv", ResultsFormat::Json => "json" },
                "aggregation": match aggregation { Aggregation::Hourly => "hourly", Aggregation::Daily => "daily", Aggregation::Monthly => "monthly", Aggregation::Annual => "annual" },
                "energy_unit": if wh { "wh" } else { "kwh" }, "decimal": if decimal_comma { "," } else { "." }});
            for (key, value) in [("channels", channels), ("separator", separator), ("header", header)] { if let Some(value) = value { p[key] = json!(value); } }
            if let Some(d) = decimals { p["decimals"] = json!(d); }
            if let Some(out) = &out { p["output"] = json!(out); }
            let r = api("export_results", p)?;
            match (&out, j) {
                (Some(out), false) => println!("Wrote {} ({} rows, {} columns, {} bytes)", out.display(), r["rows"], r["columns"].as_array().map_or(0, Vec::len), r["bytes"]),
                (Some(_), true) => println!("{}", serde_json::to_string_pretty(&r).unwrap()),
                (None, _) => print!("{}", r["content"].as_str().unwrap_or("")),
            }
        }
        Cmd::Variant { file, name } => { let v = app::plant_ops::create_variant(&file, &name)?; print(j, &v, || println!("Saved variant {} ({})", v.name, v.id)); }
        Cmd::Compare { file } => {
            let rows = app::plant_ops::compare_variants(&file)?;
            print(j, &rows, || {
                println!("{:<24} {:>7} {:>6} {:>9} {:>7} {:>6} {:>6} {:>9} {:>14} {:>7} {:>7}", "variant", "kWp", "kWh", "AC kWh", "kWh/kWp", "SC %", "aut %", "import", "NPV", "IRR %", "payback");
                for r in &rows {
                    if let Some(e) = &r.error { println!("{:<24} error: {e}", r.name); continue; }
                    println!("{:<24} {:>7.2} {:>6.1} {:>9.0} {:>7.0} {:>6.1} {:>6.1} {:>9.0} {:>14.0} {:>7} {:>7}", r.name, r.dc_kwp, r.battery_kwh, r.ac_kwh, r.specific_yield, r.self_consumption_pct, r.autarky_pct, r.import_kwh, r.npv,
                             r.irr_pct.map_or("—".into(), |x| format!("{x:.1}")), r.payback_years.map_or("—".into(), |x| format!("{x:.1}")));
                }
            });
        }
        Cmd::Scene { cmd } => scene(j, cmd)?,
        Cmd::Call { method, params } => {
            let p: Value = serde_json::from_str(&params).map_err(|x| app::AppError { code: "INVALID_ARGUMENT", message: format!("params: {x}") })?;
            let r = api(&method, p)?;
            println!("{}", serde_json::to_string_pretty(&r).unwrap());
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[derive(Subcommand)]
enum SceneCmd {
    /// Objects, faces, fields, modules, strings and geometry issues.
    Show { file: PathBuf },
    /// Apply a list of edits (JSON file or inline JSON) as one undoable transaction.
    Edit { file: PathBuf, edits: String, #[arg(long)] preview: bool },
    /// Bind a module field to an electrical array (copies orientation and strings).
    Bind { file: PathBuf, field: String, array: String, #[arg(long)] match_array: bool },
    /// Render the scene to SVG (--color-by material|string|shading).
    View { file: PathBuf, #[arg(short, long)] out: PathBuf, #[arg(long, default_value = "material")] color_by: String, #[arg(long, default_value_t = 25.0)] yaw: f64, #[arg(long, default_value_t = 35.0)] pitch: f64 },
    /// Per-module shading of the latest run.
    Shading { file: PathBuf },
    /// Built-in object library and fire-rule presets.
    Library,
    /// Fire-rule compliance of the module fields.
    Rules { file: PathBuf },
    /// Shade animation data for one day (JSON).
    Frames { file: PathBuf, #[arg(long, default_value_t = 6)] month: u32, #[arg(long, default_value_t = 21)] day: u32, #[arg(long, default_value_t = 30.0)] step_minutes: f64 },
    /// Hours per month each module is shaded (JSON).
    Frequency { file: PathBuf },
    /// Annual loss-by-module heat map as .svg or .png.
    Heatmap { file: PathBuf, #[arg(short, long)] out: PathBuf },
    /// 3D cable routes and trays with lengths.
    Cables { file: PathBuf },
    /// Export: glb, gltf, obj, dxf, ifc, igz, dae (COLLADA) or json (from the extension or --format).
    Export { file: PathBuf, out: PathBuf, #[arg(long)] format: Option<String> },
    /// Import a CAD/BIM/mesh file (--relink updates objects from the same file).
    Import { file: PathBuf, source: PathBuf, #[arg(long)] relink: bool, #[arg(long)] preview: bool, #[arg(long, default_value = "{}")] options: String },
}

fn scene(j: bool, cmd: SceneCmd) -> Result<(), app::AppError> {
    let bad = |x: serde_json::Error| app::AppError { code: "INVALID_ARGUMENT", message: x.to_string() };
    let f = |p: &PathBuf| p.to_string_lossy().to_string();
    let show = |r: &Value| {
        let c = &r["counts"];
        println!("{} objects, {} faces, {} fields, {} modules, {} strings", c["objects"], c["faces"], c["fields"], c["modules"], c["strings"]);
        for o in r["scene"]["objects"].as_array().into_iter().flatten() { println!("  {:<10} {:<12} {:<10} {}", o["id"].as_str().unwrap_or(""), o["kind"]["type"].as_str().unwrap_or(""), o["layer"].as_str().unwrap_or(""), o["name"].as_str().unwrap_or("")); }
        for rf in r["roof_faces"].as_array().into_iter().flatten() { println!("  roof face {:<16} tilt {:>5.1}° azimuth {:>5.1}° area {:>6.1} m²", rf["id"].as_str().unwrap_or(""), rf["tilt_deg"].as_f64().unwrap_or(0.0), rf["azimuth_deg"].as_f64().unwrap_or(0.0), rf["area_m2"].as_f64().unwrap_or(0.0)); }
        for fl in r["scene"]["fields"].as_array().into_iter().flatten() { println!("  field {:<8} {:<20} array {:<10} {} modules, {} strings", fl["id"].as_str().unwrap_or(""), fl["name"].as_str().unwrap_or(""), fl["array_id"].as_str().unwrap_or("-"), fl["modules"].as_array().map_or(0, |m| m.len()), fl["strings"].as_array().map_or(0, |m| m.len())); }
        issues(&r["issues"]);
    };
    let fidelity = |r: &Value| {
        let fi = &r["fidelity"];
        println!("{} {}: {} objects, {} fields, {} modules, {} triangles; axes: {}; georeference: {}; max coordinate error {:.2e} m",
            fi["format"].as_str().unwrap_or(""), fi["direction"].as_str().unwrap_or(""), fi["objects"], fi["fields"], fi["modules"], fi["triangles"], fi["axes"].as_str().unwrap_or(""), fi["georeference"].as_str().unwrap_or(""), fi["max_coordinate_error_m"].as_f64().unwrap_or(0.0));
        for c in fi["conversions"].as_array().into_iter().flatten() { println!("  converted: {}", c.as_str().unwrap_or("")); }
        for c in fi["unsupported"].as_array().into_iter().flatten() { println!("  not carried: {}", c.as_str().unwrap_or("")); }
        for c in r["notes"].as_array().into_iter().flatten() { println!("  note: {}", c.as_str().unwrap_or("")); }
    };
    let out = match cmd {
        SceneCmd::Show { file } => api("scene_get", json!({"file": f(&file)}))?,
        SceneCmd::Edit { file, edits, preview } => {
            let text = std::fs::read_to_string(&edits).unwrap_or(edits);
            api("scene_edit", json!({"file": f(&file), "edits": serde_json::from_str::<Value>(&text).map_err(bad)?, "preview": preview}))?
        }
        SceneCmd::Bind { file, field, array, match_array } => { let r = api("scene_bind", json!({"file": f(&file), "field": field, "array_id": array, "match_array": match_array}))?; print(j, &r, || println!("{}", serde_json::to_string_pretty(&r).unwrap())); return Ok(()); }
        SceneCmd::View { file, out, color_by, yaw, pitch } => { let r = api("scene_svg", json!({"file": f(&file), "output": f(&out), "color_by": color_by, "camera": {"yaw_deg": yaw, "pitch_deg": pitch, "width": 1200, "height": 800}}))?; print(j, &r, || println!("wrote {} ({} bytes)", out.display(), r["bytes"])); return Ok(()); }
        SceneCmd::Library => { let r = api("scene_library", json!({}))?; println!("{}", serde_json::to_string_pretty(&r).unwrap()); return Ok(()); }
        SceneCmd::Rules { file } => { let r = api("scene_rules", json!({"file": f(&file)}))?; println!("{}", serde_json::to_string_pretty(&r).unwrap()); return Ok(()); }
        SceneCmd::Frames { file, month, day, step_minutes } => { let r = api("scene_shade_frames", json!({"file": f(&file), "month": month, "day": day, "step_minutes": step_minutes}))?; println!("{}", serde_json::to_string_pretty(&r).unwrap()); return Ok(()); }
        SceneCmd::Frequency { file } => { let r = api("scene_shade_frequency", json!({"file": f(&file)}))?; println!("{}", serde_json::to_string_pretty(&r).unwrap()); return Ok(()); }
        SceneCmd::Heatmap { file, out } => { let r = api("scene_heatmap", json!({"file": f(&file), "output": f(&out)}))?; print(j, &r, || println!("wrote {} ({} bytes, {} modules)", out.display(), r["bytes"], r["modules"])); return Ok(()); }
        SceneCmd::Cables { file } => {
            let r = api("scene_cables", json!({"file": f(&file)}))?;
            print(j, &r, || for c in r["routes"].as_array().into_iter().flatten() { println!("{:<8} {:<10} {:>8.2} m  {}", c["id"].as_str().unwrap_or(""), c["kind"].as_str().unwrap_or(""), c["length_m"].as_f64().unwrap_or(0.0), c["name"].as_str().unwrap_or("")); });
            return Ok(());
        }
        SceneCmd::Shading { file } => {
            let r = api("scene_shading", json!({"file": f(&file)}))?;
            print(j, &r, || for fl in r["fields"].as_array().into_iter().flatten() {
                println!("field {} (array {}): beam loss {:.2} % with bypass diodes ({:.2} % geometric), sky view {:.3}, {} sun directions traced", fl["field"].as_str().unwrap_or(""), fl["array_id"].as_str().unwrap_or(""), fl["beam_loss_pct"].as_f64().unwrap_or(0.0), fl["beam_area_loss_pct"].as_f64().unwrap_or(0.0), fl["diffuse_factor"].as_f64().unwrap_or(0.0), fl["traced_directions"]);
                let mut m: Vec<&Value> = fl["modules"].as_array().map(|a| a.iter().collect()).unwrap_or_default();
                m.sort_by(|a, b| b["beam_loss_pct"].as_f64().unwrap_or(0.0).total_cmp(&a["beam_loss_pct"].as_f64().unwrap_or(0.0)));
                for x in m.iter().take(10) { println!("  {:<14} string {:<4} beam loss {:>6.2} %  geometric {:>6.2} %  sky view {:.3}", x["id"].as_str().unwrap_or(""), x["string"].as_u64().map_or("-".into(), |s| s.to_string()), x["beam_loss_pct"].as_f64().unwrap_or(0.0), x["beam_area_loss_pct"].as_f64().unwrap_or(0.0), x["sky_view"].as_f64().unwrap_or(0.0)); }
            });
            return Ok(());
        }
        SceneCmd::Export { file, out, format } => { let r = api("scene_export", json!({"file": f(&file), "output": f(&out), "format": format}))?; print(j, &r, || { println!("wrote {} ({} bytes)", out.display(), r["bytes"]); fidelity(&r); }); return Ok(()); }
        SceneCmd::Import { file, source, relink, preview, options } => {
            let mut o: Value = serde_json::from_str(&options).map_err(bad)?;
            o["relink"] = Value::from(relink);
            let r = api("scene_import", json!({"file": f(&file), "source": f(&source), "options": o, "preview": preview}))?;
            print(j, &r, || { fidelity(&r); show(&r); });
            return Ok(());
        }
    };
    print(j, &out, || show(&out));
    Ok(())
}

fn api(method: &str, params: Value) -> Result<Value, app::AppError> { app::api::dispatch(method, &params, &mut |_| true) }

fn issues(v: &Value) {
    for i in v.as_array().into_iter().flatten() { println!("{:<8} {:<20} {}", i["severity"].as_str().unwrap_or("").to_uppercase(), i["code"].as_str().unwrap_or(""), i["message"].as_str().unwrap_or("")); }
}

fn balance(r: &solarcraft_app::SimResultExt) {
    let b = &r.balance;
    println!("Energy balance (kWh)                         Sources            Uses");
    println!("  PV DC after DC losses                    {:>9.1}", b.pv_dc_kwh);
    println!("  Grid import                              {:>9.1}", b.import_kwh);
    println!("  Consumption served                                       {:>9.1}", b.load_served_kwh);
    println!("  Inverter standby                                         {:>9.1}", b.standby_kwh);
    println!("  Grid export                                              {:>9.1}", b.export_kwh);
    println!("  Curtailed (export limit / outage)                        {:>9.1}", b.curtailed_kwh);
    println!("  Inverter clipping                                        {:>9.1}", b.clipped_kwh);
    println!("  Inverter conversion                                      {:>9.1}", b.inverter_loss_kwh);
    println!("  AC wiring and availability                               {:>9.1}", b.ac_wiring_loss_kwh);
    println!("  Battery conversion                                       {:>9.1}", b.batt_conversion_loss_kwh);
    println!("  Battery self-discharge                                   {:>9.1}", b.self_discharge_kwh);
    println!("  Change in stored energy                                  {:>9.1}", b.stored_delta_kwh);
    println!("  largest hourly residual: {:.1e} Wh", b.max_abs_residual_wh);
    println!("PV AC {:.0} kWh: to load {:.0}, to battery {:.0}; battery out {:.0} ({:.0} full cycles); self-consumption {:.1} %, autarky {:.1} %", b.pv_ac_kwh, b.pv_to_load_kwh, b.batt_charge_kwh - b.batt_charge_grid_kwh, b.batt_discharge_kwh, b.battery_full_cycles, b.self_consumption_rate * 100.0, b.autarky * 100.0);
    if b.outage_hours > 0 { println!("Outages {} h: unserved critical load {:.2} kWh, non-critical load shed {:.1} kWh", b.outage_hours, b.unserved_kwh, b.shed_noncritical_kwh); }
    println!("\nInverter / MPPT                                   kWp     DC kWh   mismatch   limits   limited h");
    for u in &r.electrical {
        println!("  {:<46} {:>6.2} {:>9.0}   DC/AC {:.2}  AC {:.0} kWh  clipped {:.0} kWh", u.name, u.stc_kw, u.dc_kwh, u.dc_ac_ratio, u.ac_kwh, u.clipped_kwh);
        for m in &u.mppts { println!("    MPPT {} {:<38} {:>6.2} {:>9.0} {:>9.1} {:>8.1} {:>9}", m.index, m.strings, m.stc_kw, m.dc_kwh, m.mismatch_kwh, m.limit_loss_kwh, m.limited_hours); }
    }
}

fn weather_summary(s: &app::WeatherSummary) {
    println!("Weather: {}", s.weather_ref.summary);
    println!("Location in data: {:.4}, {:.4}, {:.0} m", s.latitude, s.longitude, s.elevation);
    for n in &s.notes { println!("  · {n}"); }
    println!("Quality: {}{}", if s.qc.ok { "OK" } else { "CHECK" }, if s.qc.messages.is_empty() { String::new() } else { format!(" — {}", s.qc.messages.join("; ")) });
    println!("Licence: {}", s.licence);
}

fn explain(r: &solarcraft_app::SimResultExt) {
    println!("Irradiation (kWh/m²)");
    for s in &r.irradiance_ledger { println!("  {:<46} {:>9.1} {:>+8.1} %", s.label, s.value, if s.key == "ghi" { 0.0 } else { s.delta_pct }); }
    println!("\nEnergy (kWh)");
    for s in &r.energy_ledger {
        if s.key == "nominal" || s.key == "dc_out" || s.key == "grid" { println!("  {:<46} {:>9.0}", s.label, s.value); }
        else { println!("    {:<44} {:>+9.0} {:>+8.2} %", s.label, s.delta, s.delta_pct); }
    }
    println!("  ledger closure error: {:.2e} kWh", r.manifest.ledger_closure_error_kwh);
    println!("\nMonth   GHI kWh/m²   POA kWh/m²     AC kWh");
    for m in &r.monthly { println!("  {:>2}    {:>9.1}    {:>9.1}   {:>8.0}", m.month, m.ghi_kwh_m2, m.poa_kwh_m2, m.ac_kwh); }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let json = cli.json;
    match run(cli) {
        Ok(c) => c,
        Err(e) => {
            if json { eprintln!("{}", serde_json::to_string(&e).unwrap()); } else { eprintln!("error: {e}"); }
            ExitCode::from(1)
        }
    }
}
