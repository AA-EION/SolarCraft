// SPDX-License-Identifier: GPL-3.0-or-later
//! SolarCraft MCP server (stdio). Usage: `solarcraft-mcp --workspace <dir>`.
//!
//! Safety model (brief, "MCP and automation"):
//! - every path is resolved inside the workspace; anything else is refused;
//! - only `.solarcraft` project files are created or modified;
//! - no command execution; the only network call (PVGIS) needs
//!   `confirm_network: true` and sends only site coordinates;
//! - edits support `dry_run` previews, and every saved change can be undone;
//! - mutating tools accept an `idempotency_key`: repeating a call with the same key and arguments
//!   returns the stored result, the same key with different arguments is refused;
//! - an optional local Streamable HTTP transport (`--http`, off by default) is bound to
//!   127.0.0.1 and needs a bearer token from a file; see `docs/mcp/http.md`.
mod confirm;
mod http;
mod idempotency;

use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, Implementation, ServerCapabilities, ServerConfig};
use rmcp::{tool, tool_handler, tool_router, ErrorData, ServerHandler, ServiceExt};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Value};
use solarcraft_app as app;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

#[derive(Clone)]
struct SolarCraftMcp {
    tool_router: ToolRouter<Self>,
    workspace: PathBuf,
    /// Results of calls made with an `idempotency_key`, shared by every session of this server.
    idem: Arc<Mutex<idempotency::Store>>,
    /// Pending confirmations of destructive calls (MCP-003).
    confirmations: Arc<Mutex<confirm::Tokens>>,
}

/// Tools that can destroy data. Their destructive calls first answer `CONFIRMATION_REQUIRED` with a preview
/// and a `confirm_token`; repeating the call with the token performs it. See `confirm.rs`.
const CONFIRMED_TOOLS: &[&str] = &["delete_project", "restore_backup", "library_import_data", "delete_template", "recovery_discard", "chart_delete"];

/// The argument a destructive tool accepts (added to the advertised input schemas).
fn confirm_token_property() -> Value {
    json!({"type": ["string", "null"], "description": "Confirmation token returned by the first call of a destructive operation. Repeat the call with the same arguments plus this token to perform it. Tokens work once and expire after five minutes."})
}

/// Tools that never change anything on disk; they ignore `idempotency_key`.
const READ_ONLY_TOOLS: &[&str] = &[
    "list_projects", "get_project", "validate", "explain", "get_results", "get_stringing", "get_bill_of_materials", "get_protection_devices", "get_phase_balance",
    "results_hours", "chart_list", "report_template_list", "results_channels", "results_heatmap", "results_environment", "iv_curves", "report_picture_list",
    "cash_flow", "sensitivity", "compare_variants", "library_list", "catalog_search", "catalog_details", "scene_get", "scene_library", "scene_rules",
    "scene_shade_frames", "scene_shade_frequency", "scene_heatmap", "scene_cables", "scene_shading", "scene_render", "equipment_updates", "list_templates",
    "user_defaults", "history", "size_debt", "offgrid_sizing", "compare_pvsol", "consumption_list", "category_search", "library_search_merged", "recovery_list", "catalog_compare", "help_search", "help_topic",
];

/// The argument every mutating tool accepts (added to the advertised input schemas).
fn idempotency_property() -> Value {
    json!({"type": "string", "minLength": 1, "maxLength": 200, "description": "Optional. Repeating the call with the same key and the same arguments returns the stored result instead of running again; the same key with different arguments is an error."})
}

#[derive(Deserialize, JsonSchema)]
struct FileArg {
    /// Project file name relative to the workspace, ending in `.solarcraft`.
    file: String,
}

#[derive(Deserialize, JsonSchema)]
struct PvsolImportArgs {
    /// Saved .pvprj archive within the workspace.
    source: String,
    /// A new .solarcraft destination within the workspace. Omit to preview.
    file: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct RestoreArgs {
    /// Backup project file (made with `export`) within the workspace.
    source: String,
    /// New project file within the workspace.
    file: String,
    /// Replace an existing destination.
    #[serde(default)]
    overwrite: bool,
}

#[derive(Deserialize, JsonSchema)]
struct ImportEquipmentArgs {
    /// A PVsyst .PAN or .OND file, or a folder of them, within the workspace.
    source: String,
    /// Project to add the records to (optional).
    file: Option<String>,
    /// Also save the records to the workspace equipment library.
    #[serde(default)]
    to_library: bool,
    /// `module` or `inverter`; detected from the file when omitted.
    kind: Option<String>,
    /// For a CEC/Sandia inverter table (.csv): import only rows whose name contains this text.
    #[serde(rename = "match")]
    name_match: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct LibraryExportArgs {
    /// Output file within the workspace (.json or .csv).
    output: String,
    /// `json` (default) or `csv` (one kind per file).
    format: Option<String>,
    kind: Option<String>,
    /// JSON only: every revision and deletion marker, for a lossless backup.
    #[serde(default)]
    all_revisions: bool,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Deserialize, JsonSchema)]
struct LibraryImportArgs {
    /// JSON or CSV file within the workspace.
    source: String,
    /// Equipment kind for CSV files without a kind column.
    kind: Option<String>,
    /// CSV header to field path, e.g. {"Voc [V]": "v_oc"}.
    mapping: Option<Value>,
    /// skip (default), new_revision, keep_both or fail.
    on_duplicate: Option<String>,
    #[serde(default)]
    dry_run: bool,
    /// Put a full JSON backup (all_revisions) back with its revision numbers.
    #[serde(default)]
    restore: bool,
}

#[derive(Deserialize, JsonSchema)]
struct EquipmentUpdateArgs {
    file: String,
    /// module, inverter, battery, battery_inverter or generator.
    kind: String,
    /// Project library id of the record.
    id: String,
    /// Catalog revision to move to (default: the newest).
    to_version: Option<i64>,
    /// Replace edits made to the record inside the project.
    #[serde(default)]
    force: bool,
}

#[derive(Deserialize, JsonSchema)]
struct TemplateSaveArgs {
    file: String,
    name: String,
    description: Option<String>,
    #[serde(default)]
    include_scene: bool,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Deserialize, JsonSchema)]
struct TemplateNewArgs {
    /// Template id (see list_templates).
    template: String,
    /// New project file within the workspace.
    file: String,
    name: String,
    latitude: f64,
    longitude: f64,
}

#[derive(Deserialize, JsonSchema)]
struct TemplateIdArgs { id: String }

#[derive(Deserialize, JsonSchema)]
struct ConsumptionListArgs {
    /// Words that must occur in name, description, category, country or tags.
    query: Option<String>,
    /// residential, commercial, industrial, agriculture, public or other.
    category: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct ConsumptionMonthlyArgs {
    /// Shape to scale: a built-in id (`builtin:residential`, `builtin:office`, `builtin:retail`, `builtin:flat`) or a stored profile id from consumption_list.
    shape: String,
    /// Twelve monthly consumption totals in kWh, January to December.
    monthly_kwh: Vec<f64>,
    name: Option<String>,
    description: Option<String>,
    category: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct ConsumptionImportArgs {
    /// CSV file within the workspace: one value per line or `timestamp,value`, a full year. `#` header lines may carry name, description, category, country, tags, unit.
    source: String,
    name: Option<String>,
    description: Option<String>,
    category: Option<String>,
    country: Option<String>,
    tags: Option<Vec<String>>,
    /// `kWh` (default) or `kW`.
    unit: Option<String>,
    /// Standard-time UTC offset used to check timestamps (default 0).
    utc_offset_h: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
struct ConsumptionApplyArgs {
    file: String,
    /// Profile id from consumption_list (`builtin:residential`, `up-...`).
    id: String,
    /// Built-in shapes only: annual consumption in kWh.
    annual_kwh: Option<f64>,
    /// Apply a stored series to this island instead of the base load.
    island: Option<String>,
    /// Apply a stored series to this consumer load id.
    consumer: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct CategorySaveArgs {
    /// tracker, mounting_system, fuse, circuit_breaker, spd, cable, heat_pump, boiler or hot_water_tank.
    category: String,
    /// Record with id, manufacturer, model and the category's fields (see the category schemas).
    record: Value,
}

#[derive(Deserialize, JsonSchema)]
struct CategoryPinArgs {
    /// Project file.
    file: String,
    /// Category kind, for example tracker, mounting_system, fuse, circuit_breaker, spd, cable or ev_vehicle.
    category: String,
    /// Record id in the workspace library.
    id: String,
}

#[derive(Deserialize, JsonSchema)]
struct CatalogCompareArgs {
    /// Family: module, pvinverter or inverter, batterysystem or battery, batteryinverter, generator, or a library category kind.
    family: String,
    /// 2 to 6 record ids.
    ids: Vec<String>,
    /// catalog (default, imported catalog) or library (workspace library).
    source: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct HelpSearchArgs {
    query: String,
    limit: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
struct HelpTopicArgs {
    /// Topic id from help_search, for example user/options.
    id: String,
    /// Optional section heading or anchor.
    section: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct CategorySearchArgs {
    /// tracker, mounting_system, fuse, circuit_breaker, spd, cable, heat_pump, boiler or hot_water_tank; all when omitted.
    category: Option<String>,
    query: Option<String>,
    /// Field filters: exact text or number, or {min, max}.
    filters: Option<Value>,
    limit: Option<u64>,
}

#[derive(Deserialize, JsonSchema)]
struct ExampleArgs {
    /// Folder within the workspace to create the examples in; omit to list them.
    dir: Option<String>,
    /// Example ids; all when omitted.
    ids: Option<Vec<String>>,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Deserialize, JsonSchema)]
struct DefaultsArgs {
    /// Defaults for new projects: albedo, losses {..}, economics {..}, tariff {..}, simulation {..}, grid {..}, fields {pointer: value}, mode, report_language. null removes a key.
    defaults: Value,
    #[serde(default)]
    replace: bool,
}

#[derive(Deserialize, JsonSchema)]
struct SingleLineArgs {
    /// Project file within the MCP workspace.
    file: String,
    /// get (default), update or render.
    action: Option<String>,
    /// For update: mode (patch, set, regenerate, reset) with nodes, add_nodes, add_edges, remove_nodes, remove_edges or single_line.
    update: Option<Value>,
    /// For render: svg (inline unless output is given) or pdf (needs output).
    format: Option<String>,
    /// For render: output file within the workspace.
    output: Option<String>,
    /// For render: report language code.
    lang: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct NetworkFaultArgs {
    /// Project file within the MCP workspace.
    file: String,
    /// Study objects. Omit to inspect saved studies and get a synthetic example.
    /// See docs/cable-protection.md for impedance, voltage and curve units.
    studies: Option<Vec<Value>>,
    /// Persist the supplied study list as one undoable project edit.
    #[serde(default)]
    save: bool,
}

#[derive(Deserialize, JsonSchema)]
struct SensitivityArgs {
    file: String,
    /// investment, electricity_price, feed_in_price, yield, interest_rate, escalation, om, discount_rate; default all.
    variables: Option<Vec<String>>,
    /// Step sizes in percent (percentage points for interest_rate, escalation, discount_rate); default -20, -10, 10, 20.
    steps: Option<Vec<f64>>,
    /// Re-run the simulation with the irradiance scaled by each step for the yield curve (slower, responds to dispatch and clipping); default false.
    #[serde(default)]
    resimulate: bool,
}

#[derive(Deserialize, JsonSchema)]
struct SizeDebtArgs {
    file: String,
    /// Minimum debt service coverage ratio to keep, e.g. 1.3.
    target_dscr: f64,
    rate_pct: f64,
    years: u32,
    /// annuity (default), equal_principal or bullet.
    repayment: Option<String>,
    grace_years: Option<u32>,
    payout_pct: Option<f64>,
    payments_per_year: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
struct OffgridSizingArgs {
    file: String,
    /// Candidate total PV sizes, kWp (arrays are scaled proportionally; needs the easy design mode).
    pv_kwp: Vec<f64>,
    /// Candidate battery energies, kWh (power ratings scale with the energy).
    battery_kwh: Vec<f64>,
    /// Candidate generator sizes, kVA (off_grid_generator workflow only); omit to keep the project's generator.
    generator_kva: Option<Vec<f64>>,
    /// Largest acceptable loss of load probability (unserved energy / demand), default 0.01.
    target_lolp: Option<f64>,
}

#[derive(Deserialize, serde::Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Section { Grid, Loads, Storage, Tariff, Economics, Electrical, Losses, Simulation, Customer, Site, AcPhases }

#[derive(Deserialize, JsonSchema)]
struct SectionArgs {
    file: String,
    /// Section to replace as a whole. Shapes: see `get_project` (e.g. storage: {battery_id, units, coupling: {kind: dc_hybrid, unit_id} | {kind: ac_coupled, battery_inverter_id}, model: simple|detailed, soc_min_pct, soc_max_pct, initial_soc_pct, backup_reserve_pct, grid_services_pct, charge_priority: [backup, self_consumption, grid_services], grid_charge_backup, grid_service: {kind: none|export_window|peak_shaving, ...}, outages: [{start_hour, hours}], strategy?: {delayed_charge?: {threshold_kw, threshold_pct_of_export_limit?, fallback_hour}, maintenance?: {kind: boost|full|equalize, interval_days, target_soc_pct, power_kw, allow_grid, start_hour, hold_hours}, optimized?: {horizon_hours, soc_levels, wear_cost_per_kwh}}}; storage may be null).
    section: Section,
    value: Value,
}

#[derive(Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
enum Kind { Module, Inverter, Battery, BatteryInverter }
impl Kind { fn as_str(&self) -> &'static str { match self { Kind::Module => "module", Kind::Inverter => "inverter", Kind::Battery => "battery", Kind::BatteryInverter => "battery_inverter" } } }

#[derive(Deserialize, JsonSchema)]
struct EquipmentArgs {
    file: String,
    kind: Kind,
    /// The record in SolarCraft's equipment schema (same for user, imported and catalog items). Modules are fitted on save.
    record: Value,
}

#[derive(Deserialize, JsonSchema)]
struct StringingArgs {
    file: String,
    /// false: return to stringing derived from the arrays.
    manual: bool,
    /// [{id, name, inverter_id, mppts: [[{array_id, modules_per_string, strings}], ...]}]
    #[serde(default)]
    inverters: Value,
}

#[derive(Deserialize, JsonSchema)]
struct HoursArgs {
    file: String,
    /// Local day of the reference year, 1–365 (returns its 24 hours).
    day_of_year: Option<u32>,
    /// Channel to rank hours by: import, export, clipped, curtailed, batt_discharge, batt_charge, unserved, load, pv_ac, or -soc (lowest SOC first).
    top: Option<String>,
    start: Option<u32>,
    count: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
struct VariantArgs { file: String, name: String }

#[derive(Deserialize, JsonSchema)]
struct VariantIdArgs { file: String, id: String, #[serde(default)] keep_current: bool }

#[derive(Deserialize, JsonSchema)]
struct LibraryArgs {
    /// Filter by kind.
    kind: Option<Kind>,
    /// Text search across the record.
    query: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct LibrarySaveArgs { kind: Kind, record: Value }

#[derive(Deserialize, JsonSchema)]
struct PinArgs { file: String, kind: Kind, id: String }

#[derive(Deserialize, JsonSchema)]
struct LoadArgs {
    file: String,
    /// CSV/text file in the workspace: one value per line (8760 hourly … 525600 minute values).
    source: String,
    /// "kwh" (energy per interval, default) or "kw" (average power).
    unit: Option<String>,
    /// For a 366-day leap-year file: "drop" (default; 29 February removed) or "fold" (added to 28 February, annual energy conserved). Reported in the result.
    leap_day: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct CatalogSearchArgs {
    /// module, pvinverter, batterysystem, batteryinverter, generator, feedintariff, netmeteringtariff, demandtariff, company, country, optimizer, ev, battery.
    family: Option<String>,
    /// Words matched in name, company (name, short name) and country (all locales, ISO codes).
    #[serde(default)]
    query: String,
    #[serde(default)]
    available_only: bool,
    limit: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
struct CatalogItemArgs { family: String, id: String, /// Revision; latest when omitted.
    version: Option<i64> }

#[derive(Deserialize, JsonSchema)]
struct CatalogPinArgs { file: String, family: String, id: String, version: Option<i64> }

#[derive(Deserialize, JsonSchema)]
struct CatalogTariffArgs { file: String, /// {family: demandtariff|netmeteringtariff, id, version?}
    import: Option<Value>, /// {family: feedintariff, id, version?}
    export: Option<Value> }

#[derive(Deserialize, JsonSchema)]
struct CreateArgs {
    /// New project file name relative to the workspace, ending in `.solarcraft`.
    file: String,
    name: String,
    /// Degrees north, −90..90.
    latitude: f64,
    /// Degrees east, −180..180.
    longitude: f64,
    /// Optional DC size target in kWp (Easy mode). Default 10.
    target_kwp: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
struct Edit {
    /// JSON pointer into the project, e.g. `/arrays/0/tilt`, `/site/albedo`, `/losses/soiling_pct`.
    pointer: String,
    /// New value (number, string, or enum string such as "open_rack").
    value: Value,
}

#[derive(Deserialize, JsonSchema)]
struct SetArgs {
    file: String,
    edits: Vec<Edit>,
    /// If true, return the resulting project and validation without saving.
    #[serde(default)]
    dry_run: bool,
}

#[derive(Deserialize, JsonSchema)]
struct ModeArgs {
    file: String,
    /// "easy" or "detailed". Switching never deletes data.
    mode: String,
}

#[derive(Deserialize, JsonSchema)]
struct FetchArgs {
    file: String,
    /// Must be true: sends the site latitude/longitude to the PVGIS service (European Commission JRC).
    confirm_network: bool,
}

#[derive(Deserialize, JsonSchema)]
struct ImportArgs {
    file: String,
    /// EPW or saved PVGIS TMY JSON file, relative to the workspace.
    source: String,
}

#[derive(Deserialize, JsonSchema)]
struct ModuleArgs {
    file: String,
    module: app::ModuleInput,
}

#[derive(Deserialize, JsonSchema)]
struct RoofArgs {
    file: String,
    /// Array index (default 0).
    #[serde(default)]
    array: u32,
    /// Roof outline in the roof plane, metres: x along the eave, y up the slope. Null removes the roof.
    outline: Option<Vec<[f64; 2]>>,
    /// Obstacles (chimneys, skylights) as polygons in the same coordinates.
    #[serde(default)]
    obstacles: Vec<Vec<[f64; 2]>>,
    /// Height of each obstacle above the roof, metres (default 1 m); used for near shading.
    #[serde(default)]
    obstacle_heights: Vec<f64>,
    /// Optional layout parameters: setback, obstacle_clearance, gap_x, gap_y (m), orientation (portrait|landscape|best).
    #[serde(default)]
    params: Option<serde_json::Map<String, Value>>,
}

#[derive(Deserialize, JsonSchema)]
struct ReportArgs {
    file: String,
    /// Output file in the workspace, ending in .pdf or .docx (must not exist unless overwrite=true).
    output: String,
    /// "pdf" or "docx".
    format: app::ReportFormat,
    /// customer_short, customer_extended (default), system_planner or presentation (landscape slides).
    #[serde(default)]
    report_type: app::ReportType,
    /// Name of a saved company template (see report_template_list); default: the project's or the user's default template.
    template: Option<String>,
    /// "metric" or "imperial" display units (engine results stay SI); default: project or user setting.
    units: Option<String>,
    /// Report language: en, es, de, pt-BR, fr, it, pl, cs or tr.
    #[serde(default = "default_lang")]
    lang: String,
    /// Designer name printed on the cover.
    #[serde(default)]
    designer: String,
    #[serde(default)]
    overwrite: bool,
}
fn default_lang() -> String { "en".into() }

#[derive(Deserialize, JsonSchema)]
struct ChartArgs {
    file: String,
    /// Chart spec: {id, title, channels: [keys], aggregation, type, start_day, end_day, energy_unit, y_max, hidden_channels}.
    spec: Option<Value>,
    /// Id of a saved chart, instead of `spec`.
    id: Option<String>,
    /// "svg" (default), "png", or "data": the series behind the chart (x axis, per-series values with visibility, zoom range) for an interactive viewer.
    format: Option<String>,
    /// Zoom for this call: first and last day of the year (1-365); overrides the spec.
    start_day: Option<u32>,
    end_day: Option<u32>,
    /// Series toggles for this call: channel keys switched off; overrides the spec.
    hidden_channels: Option<Vec<String>>,
    /// Output file in the workspace (.svg or .png); omit to receive the image inline.
    output: Option<String>,
    /// Label language (default en).
    lang: Option<String>,
    /// PNG scale 0.5 to 6 (default 2).
    scale: Option<f64>,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Deserialize, JsonSchema)]
struct ChartSaveArgs {
    file: String,
    /// Chart spec: {id, title, channels, aggregation, type, start_day, end_day, energy_unit, y_max}.
    spec: Value,
}

#[derive(Deserialize, JsonSchema)]
struct ReportTemplateSaveArgs {
    /// Template object (see the tool description).
    template: Value,
    /// Also make it the default template for new reports.
    #[serde(default)]
    default: bool,
}

#[derive(Deserialize, JsonSchema)]
struct ReportTemplateApplyArgs {
    file: String,
    /// Saved template name; omit to remove the embedded template.
    name: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct ExportResultsArgs {
    file: String,
    /// Output file in the workspace (.csv or .json). Omit to receive the data inline.
    output: Option<String>,
    /// "csv" (default) or "json".
    format: Option<String>,
    /// "hourly" (default), "daily", "monthly" or "annual".
    aggregation: Option<String>,
    /// Channel keys (see results_channels) or "all". Default: irradiance, temperatures, PV, consumption, battery and grid flows.
    channels: Option<Vec<String>>,
    /// "kwh" (default) or "wh" for energy channels.
    energy_unit: Option<String>,
    /// "." (default) or "," for CSV numbers. A decimal comma needs a separator other than a comma (default ";").
    decimal: Option<String>,
    /// "," (default), ";", "tab", "|" or "space".
    separator: Option<String>,
    /// Digits after the decimal separator, 0 to 12 (default 6).
    decimals: Option<u32>,
    /// "units" (default: `pv_ac [kWh]`), "names" or "none".
    header: Option<String>,
    /// Start the CSV with `#` comment lines naming the time basis.
    #[serde(default)]
    comment_header: bool,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Deserialize, JsonSchema)]
struct HeatmapArgs {
    file: String,
    /// Channel key (default pv_ac); see results_channels.
    channel: Option<String>,
    /// "kwh" (default) or "wh" for energy channels.
    energy_unit: Option<String>,
}

#[derive(Deserialize, JsonSchema)]
struct IvArgs {
    file: String,
    /// Array index or id (default 0).
    array: Option<Value>,
    /// "module", "array", "mppt" or "all" (default).
    scope: Option<String>,
    /// Irradiance on the cells, W/m² (with t_cell_c: user-given conditions; default 1000 W/m² and 25 °C).
    g_w_m2: Option<f64>,
    t_cell_c: Option<f64>,
    /// Simulation hour index (0 to 8759) of the latest run, or day_of_year (1-365) with hour_of_day (0-23) in local standard time.
    hour: Option<u32>,
    day_of_year: Option<u32>,
    hour_of_day: Option<u32>,
    /// Points per curve, 10 to 2000 (default 100).
    points: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
struct PictureAddArgs {
    file: String,
    /// PNG or JPEG file in the workspace.
    source: String,
    caption: Option<String>,
    /// Position in the Pictures section (default: last).
    position: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
struct PictureEditArgs {
    file: String,
    /// Picture id, such as pic-1.
    id: String,
    caption: Option<String>,
    position: Option<u32>,
}

#[derive(Deserialize, JsonSchema)]
struct RecoverySessionArgs {
    /// Session id from recovery_list.
    session: String,
}

#[derive(Deserialize, JsonSchema)]
struct FileIdArgs {
    file: String,
    /// Picture id, such as pic-1.
    id: String,
}

#[derive(Deserialize, JsonSchema)]
struct PictureListArgs {
    file: String,
    /// Include each image as base64.
    #[serde(default)]
    include_images: bool,
}

#[derive(Deserialize, JsonSchema)]
struct ResultsArgs {
    file: String,
    /// Include hourly series (paged).
    #[serde(default)]
    include_hourly: bool,
    /// Hourly page (0-based, 744 rows per page).
    #[serde(default)]
    page: usize,
}

#[derive(Deserialize, JsonSchema)]
struct SceneEditArgs {
    file: String,
    /// One transaction (all or nothing; one undo step). Each edit is an object with "op":
    /// add_object {name, layer?, id?, kind: {type: building|block|cylinder|tree|terrain|mesh, ...}, properties?},
    /// update_object {id, name?, layer?, kind?, hidden?, properties?}, move {id, dx, dy, dz?}, remove_object {id},
    /// set_georef {georef: {latitude, longitude, elevation, true_north_deg}}, set_layer {name, visible?, locked?},
    /// add_field {name, array_id?, mount: {type: roof, face: "bld-1/roof-0"} | {type: ground, origin, azimuth_deg, tilt_deg, rows, tables_per_row, modules_across, modules_up, row_pitch, terrain?}, module?, layout?},
    /// update_field, remove_field {id}, place_modules {field}, remove_modules {field, modules}, route_strings {field, modules_per_string, inverter_at?}.
    /// Building kinds: {type: building, footprint: [[x,y],...] metres (x east, y north), eave_height, base_z?, roof: {type: flat | shed{pitch_deg, facing_deg} | gable{pitch_deg} | hip{pitch_deg}}, openings?: [[[x,y],...]]}.
    /// Tree: {type: tree, center, trunk_height, trunk_radius, crown_radius, crown_height, transparency (0–1)}.
    edits: Vec<Value>,
    /// Return the resulting scene and issues without saving.
    #[serde(default)]
    preview: bool,
}

#[derive(Deserialize, JsonSchema)]
struct SceneBindArgs {
    file: String,
    /// Module field id (fld-…).
    field: String,
    /// Electrical array id (array-1, …): takes the field's tilt/azimuth and routed strings.
    array_id: String,
    /// Fit the field to the array first: place modules with the array's module size, keep
    /// modules-per-string × strings of them and route the strings.
    #[serde(default)]
    match_array: bool,
}

#[derive(Deserialize, JsonSchema)]
struct SceneFramesArgs {
    file: String,
    /// Month 1–12 (default 6).
    #[serde(default)]
    month: Option<u32>,
    /// Day of month (default 21).
    #[serde(default)]
    day: Option<u32>,
    /// Minutes between frames, 5–240 (default 30).
    #[serde(default)]
    step_minutes: Option<f64>,
}

#[derive(Deserialize, JsonSchema)]
struct SceneHeatmapArgs {
    file: String,
    /// Output file in the workspace ending in .png or .svg.
    output: String,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Deserialize, JsonSchema)]
struct SceneRenderArgs {
    file: String,
    /// Output file in the workspace ending in .png or .svg.
    output: String,
    /// material | string | shading (per-module beam loss of the last run).
    #[serde(default)]
    color_by: Option<String>,
    /// Orbit angles in degrees (default yaw 25 = looking north-north-east, pitch 35).
    #[serde(default)]
    yaw_deg: Option<f64>,
    #[serde(default)]
    pitch_deg: Option<f64>,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Deserialize, JsonSchema)]
struct SceneExportArgs {
    file: String,
    /// Output file in the workspace: .glb, .gltf, .obj, .dxf, .ifc, .dae (COLLADA), .igz (IngeTrazo) or .json.
    output: String,
    #[serde(default)]
    overwrite: bool,
}

#[derive(Deserialize, JsonSchema)]
struct SceneImportArgs {
    file: String,
    /// Source file in the workspace (.glb, .gltf, .obj, .dxf, .ifc, .igz, .gml CityGML, .json).
    source: String,
    /// relink (bool): update objects imported earlier from the same file; geometry_only (bool, .igz);
    /// up ("y"|"z", OBJ); unit_scale (number); default_height (DXF footprints, m).
    #[serde(default)]
    options: Option<Value>,
    #[serde(default)]
    preview: bool,
}

#[derive(Deserialize, JsonSchema)]
struct PhotoLayoutArgs {
    file: String,
    /// Workspace-relative JPEG or PNG.
    source: String,
    /// Four normalized [x,y] image points. Eave-left, eave-right, upper-right, upper-left.
    corners: [[f64; 2]; 4],
    width_m: f64,
    depth_m: f64,
    #[serde(default)]
    array: usize,
    /// An optional traced outline in the calibrated rectangle.
    outline: Option<Vec<[f64; 2]>>,
    #[serde(default)]
    obstacles: Vec<Vec<[f64; 2]>>,
    #[serde(default)]
    obstacle_heights: Vec<f64>,
    /// Preview is the default. Set apply=true to save the roof and photo.
    #[serde(default)]
    apply: bool,
}

/// Progress callback for a long engine run (MCP-002): returns `false` (stop) once `cancelled()` is true, and
/// reports a fraction through `tx` whenever it grew by at least one percent (always the first and the last).
fn progress_callback(cancelled: impl Fn() -> bool, tx: Option<tokio::sync::mpsc::UnboundedSender<f64>>) -> impl FnMut(f64) -> bool {
    let mut last = f64::NEG_INFINITY;
    move |fraction| {
        if cancelled() { return false; }
        if let Some(tx) = &tx {
            if fraction >= 1.0 || fraction - last >= 0.01 || last.is_infinite() { last = fraction; let _ = tx.send(fraction.clamp(0.0, 1.0)); }
        }
        true
    }
}

/// Run a blocking engine job with cooperative cancellation and progress notifications. The job gets a
/// `progress(fraction) -> continue?` callback. The client's `notifications/cancelled` stops the job at its next
/// checkpoint; a `progressToken` in the request's `_meta` receives `notifications/progress` (progress out of 100).
/// The job's result is exactly what it would be without either.
async fn run_long<T: Send + 'static>(ctx: &rmcp::service::RequestContext<rmcp::RoleServer>, what: &'static str, job: impl FnOnce(&mut dyn FnMut(f64) -> bool) -> T + Send + 'static) -> Result<T, ErrorData> {
    let token = ctx.meta.get_progress_token();
    let ct = ctx.ct.clone();
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<f64>();
    let tx = token.is_some().then_some(tx);
    let handle = tokio::task::spawn_blocking(move || {
        let mut callback = progress_callback(move || ct.is_cancelled(), tx);
        job(&mut callback)
    });
    let peer = ctx.peer.clone();
    let forward = async {
        while let Some(fraction) = rx.recv().await {
            if let Some(token) = &token {
                let note = rmcp::model::ProgressNotificationParam::new(token.clone(), (fraction * 100.0).round()).with_total(100.0).with_message(what);
                let _ = peer.notify_progress(note).await;
            }
        }
    };
    let (outcome, ()) = tokio::join!(handle, forward);
    outcome.map_err(|e| ErrorData::internal_error(e.to_string(), None))
}

fn ok(v: Value) -> Result<CallToolResult, ErrorData> { Ok(CallToolResult::structured(v)) }
fn app_err(e: app::AppError) -> Result<CallToolResult, ErrorData> { Ok(CallToolResult::structured_error(json!({"code": e.code, "message": e.message}))) }
fn to_value<T: serde::Serialize>(v: &T) -> Value { serde_json::to_value(v).unwrap_or(Value::Null) }

impl SolarCraftMcp {
    /// Resolve `rel` inside the workspace. `must_exist=false` allows a new file.
    fn path(&self, rel: &str, project: bool, must_exist: bool) -> Result<PathBuf, ErrorData> {
        let bad = |m: &str| ErrorData::invalid_params(m.to_string(), Some(json!({"path": rel})));
        let p = Path::new(rel);
        if p.is_absolute() || p.components().any(|c| matches!(c, std::path::Component::ParentDir)) { return Err(bad("paths must be relative to the workspace, without '..'")); }
        if project && p.extension().and_then(|e| e.to_str()) != Some("solarcraft") { return Err(bad("project files must end in .solarcraft")); }
        let full = self.workspace.join(p);
        let check = if must_exist { full.canonicalize().map_err(|_| bad("file not found in workspace"))? } else {
            let parent = full.parent().unwrap_or(&self.workspace).canonicalize().map_err(|_| bad("directory not found in workspace"))?;
            parent.join(full.file_name().ok_or_else(|| bad("missing file name"))?)
        };
        if !check.starts_with(&self.workspace) { return Err(bad("path escapes the workspace")); }
        Ok(check)
    }
}

#[tool_router]
impl SolarCraftMcp {
    fn new(workspace: PathBuf) -> Self {
        let idem = idempotency::Store::new(Some(workspace.join(".solarcraft-config").join("idempotency.json")));
        Self { tool_router: Self::tool_router(), workspace, idem: Arc::new(Mutex::new(idem)), confirmations: Arc::new(Mutex::new(confirm::Tokens::default())) }
    }

    #[tool(description = "List SolarCraft project files (.solarcraft) in the workspace.")]
    async fn list_projects(&self) -> Result<CallToolResult, ErrorData> {
        let mut v = vec![];
        if let Ok(rd) = std::fs::read_dir(&self.workspace) {
            for e in rd.flatten() { let n = e.file_name().to_string_lossy().to_string(); if n.ends_with(".solarcraft") { v.push(n); } }
        }
        v.sort();
        ok(json!({"projects": v}))
    }

    #[tool(description = "Create a new project in Easy mode. Derives tilt, inverter and string layout from the site and kWp target. Side effect: creates a file.")]
    async fn create_project(&self, Parameters(a): Parameters<CreateArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, false)?;
        match app::create_project(&f, &a.name, a.latitude, a.longitude, a.target_kwp) { Ok(p) => ok(to_value(&p)), Err(e) => app_err(e) }
    }

    #[tool(description = "Get the full project document. Every field is {value, origin}; origin is user, derived or default.")]
    async fn get_project(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        match app::get_project(&f) { Ok(p) => ok(to_value(&p)), Err(e) => app_err(e) }
    }

    #[tool(description = "Inspect or import a local PV*SOL project in observed formats 15, 20, 23 or 24, including supported island designs, into a new SolarCraft copy with any saved reference results.")]
    async fn import_pvsol(&self, Parameters(a): Parameters<PvsolImportArgs>) -> Result<CallToolResult, ErrorData> {
        let source = self.path(&a.source, false, true)?;
        let mut request = json!({"source": source});
        if let Some(file) = a.file {
            request["file"] = json!(self.path(&file, true, false)?);
        }
        self.api("import_pvsol", request)
    }

    #[tool(description = "Compare a SolarCraft simulation with the PV DC and inverter AC results saved in its imported PV*SOL project.")]
    async fn compare_pvsol(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        self.api("compare_pvsol", json!({"file": self.path(&a.file, true, true)?}))
    }

    #[tool(description = "Set fields by JSON pointer in one transaction (marks them user-owned and re-derives the rest). Use dry_run to preview. Undo with `undo`.")]
    async fn set_fields(&self, Parameters(a): Parameters<SetArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let edits: Vec<(String, Value)> = a.edits.into_iter().map(|e| (e.pointer, e.value)).collect();
        if a.dry_run {
            let mut p = match app::get_project(&f) { Ok(p) => p, Err(e) => return app_err(e) };
            for (k, v) in &edits { if let Err(m) = p.set_by_pointer(k, v.clone()) { return app_err(app::AppError { code: "INVALID_VALUE", message: m }); } }
            return ok(json!({"dry_run": true, "project": p, "issues": solarcraft_model::validate::validate(&p)}));
        }
        match app::set_fields(&f, &edits) { Ok(p) => ok(json!({"project": p, "issues": solarcraft_model::validate::validate(&p)})), Err(e) => app_err(e) }
    }

    #[tool(description = "Switch the design mode between \"easy\" and \"detailed\". Never deletes or changes values.")]
    async fn set_mode(&self, Parameters(a): Parameters<ModeArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let m = match a.mode.as_str() { "easy" => solarcraft_model::DesignMode::Easy, "detailed" => solarcraft_model::DesignMode::Detailed, _ => return Err(ErrorData::invalid_params("mode must be easy or detailed", None)) };
        match app::set_mode(&f, m) { Ok(p) => ok(json!({"mode": p.mode})), Err(e) => app_err(e) }
    }

    #[tool(description = "Validate the design. Returns issues with stable codes, severity (error/warning/info) and the JSON pointer of the field concerned.")]
    async fn validate(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        match app::validate_project(&f) { Ok(i) => ok(json!({"issues": i})), Err(e) => app_err(e) }
    }

    #[tool(description = "Fetch a typical meteorological year from PVGIS for the project site and store it in the project. Requires confirm_network=true (sends latitude/longitude to the EC JRC PVGIS service).")]
    async fn fetch_weather_pvgis(&self, Parameters(a): Parameters<FetchArgs>) -> Result<CallToolResult, ErrorData> {
        if !a.confirm_network { return Err(ErrorData::invalid_params("confirm_network must be true: this sends the site coordinates to PVGIS", None)); }
        let f = self.path(&a.file, true, true)?;
        match tokio::task::spawn_blocking(move || app::fetch_weather_pvgis(&f)).await { Ok(Ok(s)) => ok(to_value(&s)), Ok(Err(e)) => app_err(e), Err(e) => Err(ErrorData::internal_error(e.to_string(), None)) }
    }

    #[tool(description = "Import weather from an EPW or saved PVGIS TMY JSON file in the workspace. Returns provenance and quality checks.")]
    async fn import_weather(&self, Parameters(a): Parameters<ImportArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let src = self.path(&a.source, false, true)?;
        match app::import_weather(&f, &src) { Ok(s) => ok(to_value(&s)), Err(e) => app_err(e) }
    }

    #[tool(description = "Set (or remove) the roof face of an array and place modules on it, respecting edge setback and obstacle clearance. In Easy mode the system size follows the modules that fit. Returns modules_fit and issues.")]
    async fn set_roof(&self, Parameters(a): Parameters<RoofArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let req = json!({"file": f.to_string_lossy(), "array": a.array, "outline": a.outline, "obstacles": a.obstacles, "obstacle_heights": a.obstacle_heights, "params": a.params});
        match app::api::dispatch("set_roof", &req, &mut |_| true) { Ok(v) => ok(v), Err(e) => app_err(e) }
    }

    #[tool(description = "Rectify a measured rectangle from a workspace roof image and calculate module placement. Preview by default. Set apply=true to attach the photo and layout as one undoable change.")]
    async fn photo_layout(&self, Parameters(a): Parameters<PhotoLayoutArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let src = self.path(&a.source, false, true)?;
        self.api("photo_layout", json!({"file": f, "source": src, "preview": !a.apply, "options": {
            "control": {"corners": a.corners, "width_m": a.width_m, "depth_m": a.depth_m},
            "array": a.array, "outline": a.outline, "obstacles": a.obstacles, "obstacle_heights": a.obstacle_heights
        }}))
    }

    #[tool(description = "Attach offline clear-sky demonstration weather (no network). Overestimates yield; for trying the workflow only.")]
    async fn use_demo_weather(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        match app::use_demo_weather(&f) { Ok(s) => ok(to_value(&s)), Err(e) => app_err(e) }
    }

    #[tool(description = "Add or replace a user-authored PV module from datasheet values (STC Voc, Isc, Vmp, Imp in V/A; alpha_sc A/K; beta_voc V/K; gamma_pmp %/K). Fits the CEC six-parameter model and reports fit quality.")]
    async fn add_module(&self, Parameters(a): Parameters<ModuleArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        match app::add_module(&f, a.module) { Ok(m) => ok(to_value(&m)), Err(e) => app_err(e) }
    }

    #[tool(description = "Run the annual simulation and store results. Returns annual totals, run manifest and warnings. Long run: send a progressToken in _meta to receive progress notifications, and notifications/cancelled to stop it (error code CANCELLED, nothing stored).")]
    async fn simulate(&self, Parameters(a): Parameters<FileArg>, context: rmcp::service::RequestContext<rmcp::RoleServer>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        match run_long(&context, "Simulating", move |progress| app::simulate(&f, progress)).await? {
            Ok(r) => ok(app::api::summary(&r)),
            Err(e) => app_err(e),
        }
    }

    #[tool(description = "Explain the latest results: irradiation and energy loss waterfalls (each step with absolute and % change) and the monthly table.")]
    async fn explain(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        match app::latest_results(&f) {
            Ok(Some(r)) => ok(json!({"irradiance_kwh_m2": r.irradiance_ledger, "energy_kwh": r.energy_ledger, "monthly": r.monthly, "annual": r.annual, "manifest": r.manifest})),
            Ok(None) => app_err(app::AppError { code: "NO_RESULTS", message: "No results yet; call simulate first.".into() }),
            Err(e) => app_err(e),
        }
    }

    #[tool(description = "Get stored results. Hourly series (UTC interval midpoints, W and W/m²) are paged 744 rows per page.")]
    async fn get_results(&self, Parameters(a): Parameters<ResultsArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        match app::latest_results(&f) {
            Ok(Some(r)) => {
                let mut v = json!({"annual": r.annual, "monthly": r.monthly, "manifest": r.manifest});
                if a.include_hourly {
                    let n = r.hourly.unix_mid.len();
                    let (s, e) = ((a.page * 744).min(n), ((a.page + 1) * 744).min(n));
                    v["hourly"] = json!({"page": a.page, "pages": n.div_ceil(744), "unix_mid": &r.hourly.unix_mid[s..e], "poa_w_m2": &r.hourly.poa_w_m2[s..e], "t_cell_c": &r.hourly.t_cell_c[s..e], "dc_w": &r.hourly.dc_w[s..e], "ac_w": &r.hourly.ac_w[s..e]});
                }
                ok(v)
            }
            Ok(None) => app_err(app::AppError { code: "NO_RESULTS", message: "No results yet; call simulate first.".into() }),
            Err(e) => app_err(e),
        }
    }

    #[tool(description = "Write the customer report (PDF, or editable DOCX) from the latest results into the workspace. Side effect: creates a file.")]
    async fn export_report(&self, Parameters(a): Parameters<ReportArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let ext = match a.format { app::ReportFormat::Pdf => "pdf", app::ReportFormat::Docx => "docx" };
        if !a.output.ends_with(&format!(".{ext}")) { return Err(ErrorData::invalid_params(format!("output must end in .{ext}"), None)); }
        let out = self.path(&a.output, false, false)?;
        if out.exists() && !a.overwrite { return Err(ErrorData::invalid_params("output exists; set overwrite=true to replace it", None)); }
        let units = match a.units.as_deref() {
            Some(u) => Some(solarcraft_model::report::UnitSystem::parse(u).ok_or_else(|| ErrorData::invalid_params("units must be metric or imperial", None))?),
            None => None,
        };
        let opts = app::report_ops::ReportOpts { template: a.template.clone(), units };
        match tokio::task::spawn_blocking(move || app::generate_report_with(&f, &out, a.format, &a.lang, &a.designer, a.report_type, &[], &opts)).await {
            Ok(Ok(r)) => ok(to_value(&r)), Ok(Err(e)) => app_err(e), Err(e) => Err(ErrorData::internal_error(e.to_string(), None)),
        }
    }

    #[tool(description = "Replace a plant section (grid, loads, storage, tariff, economics, electrical, losses, simulation, customer, site, ac_phases) in one validated change. Returns the stored section and all validation issues. Undo with `undo`.")]
    async fn set_section(&self, Parameters(a): Parameters<SectionArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let sec = serde_json::to_value(&a.section).ok().and_then(|v| v.as_str().map(String::from)).unwrap_or_default();
        self.api("set_section", json!({"file": f, "section": sec, "value": a.value}))
    }

    #[tool(description = "Add or replace equipment in the project library (works offline; same schema as library and catalog items). kind: module | inverter | battery | battery_inverter.")]
    async fn add_equipment(&self, Parameters(a): Parameters<EquipmentArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("add_equipment", json!({"file": f, "kind": a.kind.as_str(), "record": a.record}))
    }

    #[tool(description = "Show the inverter/MPPT stringing used by the simulation (manual or derived) with its electrical checks (string voltage at −10/70 °C, MPPT current, DC/AC ratio, roof capacity).")]
    async fn get_stringing(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("stringing", json!({"file": f}))
    }

    #[tool(description = "Bill of materials of the active design: modules per type, inverters or microinverters, power optimizers, batteries and battery inverters, DC/AC cable length per cross-section (cable plan or 3D string routes), string connectors (2 per string), mounting per placed module and the protection devices. Each line has category, manufacturer, model, quantity, unit and source.")]
    async fn get_bill_of_materials(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("bill_of_materials", json!({"file": f}))
    }

    #[tool(description = "Suggested protection devices per IEC 62548 / IEC 60364-7-712 practice: string fuses (3+ parallel strings, 1.5-2.4 x Isc), DC switch-disconnectors (>= 1.25 x Isc and cold string Voc), AC breakers (next standard size >= 1.25 x inverter AC current), RCD type A or B (inverter's rcd_type) and type 2 SPDs. Each device names its rule.")]
    async fn get_protection_devices(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("protection_devices", json!({"file": f}))
    }

    #[tool(description = "Transformer network study for plant_extras.transformer and plant_extras.network (impedance voltage uk, X/R, optional second transformer in series, grid short-circuit power): per-stage impedance and voltage regulation, voltage rise at the plant bus and the point of connection at the peak export (optional peak_ac_kw, default the inverters' AC rating) and IEC 60909-style short-circuit levels with the grid and inverter contributions at each bus. Screening values for protection studies.")]
    async fn get_transformer_network(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("transformer_network", json!({"file": f}))
    }

    #[tool(description = "Per-phase apparent power of the inverters assigned to L1/L2/L3 (set the ac_phases section: assignments by unit id, optional unbalance_limit_va, default 4600 VA) and the unbalance against the limit.")]
    async fn get_phase_balance(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("phase_report", json!({"file": f}))
    }

    #[tool(description = "Assign strings to inverter MPPT inputs (manual=true with inverters), or return to derived stringing (manual=false). Returns the checks; errors block simulation.")]
    async fn set_stringing(&self, Parameters(a): Parameters<StringingArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("set_stringing", json!({"file": f, "manual": a.manual, "inverters": a.inverters}))
    }

    #[tool(description = "Inspect the hours behind the totals: one local day, the top hours of a channel, or a range. Rows carry PV, consumption, battery charge/discharge, SOC, reserve allocations, import, export, curtailment and the balance residual (Wh).")]
    async fn results_hours(&self, Parameters(a): Parameters<HoursArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("results_hours", json!({"file": f, "day_of_year": a.day_of_year, "top": a.top, "start": a.start, "count": a.count}))
    }

    #[tool(description = "Export the latest results as CSV or JSON at hourly, daily, monthly or annual resolution with a chosen list of data points (irradiance, temperatures, PV DC/AC, consumption, battery, grid, curtailment and more; see results_channels). Timestamps are local standard time of a 365-day reference year; numbers are locale independent. Side effect: creates a file when output is given.")]
    async fn export_results(&self, Parameters(a): Parameters<ExportResultsArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let mut params = json!({"file": f, "format": a.format, "aggregation": a.aggregation, "channels": a.channels, "energy_unit": a.energy_unit,
            "decimal": a.decimal, "separator": a.separator, "decimals": a.decimals, "header": a.header, "comment_header": a.comment_header});
        if let Some(output) = &a.output {
            let ext = if a.format.as_deref() == Some("json") { "json" } else { "csv" };
            if !output.ends_with(&format!(".{ext}")) { return Err(ErrorData::invalid_params(format!("output must end in .{ext}"), None)); }
            let out = self.path(output, false, false)?;
            if out.exists() && !a.overwrite { return Err(ErrorData::invalid_params("output exists; set overwrite=true to replace it", None)); }
            params["output"] = json!(out);
        }
        match tokio::task::spawn_blocking(move || app::api::dispatch("export_results", &params, &mut |_| true)).await {
            Ok(Ok(v)) => ok(v), Ok(Err(e)) => app_err(e), Err(e) => Err(ErrorData::internal_error(e.to_string(), None)),
        }
    }

    #[tool(description = "Render a user-defined chart of the latest results to SVG or PNG: channels from results_channels (all with the same unit), aggregation hourly/daily/monthly/annual, type line/bar/stacked_bar/area, optional start_day/end_day (1-365), energy_unit wh/kwh/mwh, y_max, hidden_channels. Give `spec` (or the `id` of a saved chart). format=data returns the series for an interactive viewer (x axis, per-series values with visible flags, zoom range) instead of a drawing; start_day, end_day and hidden_channels zoom and toggle series for one call. Side effect: creates a file when output is given; otherwise the SVG (or base64 PNG) is returned inline.")]
    async fn chart(&self, Parameters(a): Parameters<ChartArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let mut params = json!({"file": f, "spec": a.spec, "id": a.id, "format": a.format, "lang": a.lang, "scale": a.scale,
            "start_day": a.start_day, "end_day": a.end_day, "hidden_channels": a.hidden_channels});
        if a.format.as_deref() == Some("data") && a.output.is_some() { return Err(ErrorData::invalid_params("format data is returned inline; leave output out", None)); }
        if let Some(output) = &a.output {
            let ext = if a.format.as_deref() == Some("png") { "png" } else { "svg" };
            if !output.ends_with(&format!(".{ext}")) { return Err(ErrorData::invalid_params(format!("output must end in .{ext}"), None)); }
            let out = self.path(output, false, false)?;
            if out.exists() && !a.overwrite { return Err(ErrorData::invalid_params("output exists; set overwrite=true to replace it", None)); }
            params["output"] = json!(out);
        }
        match tokio::task::spawn_blocking(move || app::api::dispatch("chart", &params, &mut |_| true)).await {
            Ok(Ok(v)) => ok(v), Ok(Err(e)) => app_err(e), Err(e) => Err(ErrorData::internal_error(e.to_string(), None)),
        }
    }

    #[tool(description = "Save a chart spec in the project (/report/charts); extended and planner reports print saved charts as extra figures. Replaces a chart with the same id; an empty id is generated.")]
    async fn chart_save(&self, Parameters(a): Parameters<ChartSaveArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("chart_save", json!({"file": f, "spec": a.spec}))
    }

    #[tool(description = "List the saved chart specs of the project and whether each can be drawn from the current results.")]
    async fn chart_list(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("chart_list", json!({"file": f}))
    }

    #[tool(description = "Delete a saved chart spec by id.")]
    async fn chart_delete(&self, Parameters(a): Parameters<FileIdArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("chart_delete", json!({"file": f, "id": a.id}))
    }

    #[tool(description = "List the saved company report templates (logo, company details, colours, footer, default sections and section names).")]
    async fn report_template_list(&self) -> Result<CallToolResult, ErrorData> {
        self.api("report_template_list", json!({}))
    }

    #[tool(description = "Save a company report template in the user's configuration folder (optionally as the default for all reports). The template object has name, company_name, company_address, company_contact, footer_text, logo {mime, data_base64}, primary_color, accent_color (#rrggbb), default_sections {profile: [section ids]}, section_order {profile: [section ids in print order; unlisted sections follow in built-in order]} and section_names {id: name}.")]
    async fn report_template_save(&self, Parameters(a): Parameters<ReportTemplateSaveArgs>) -> Result<CallToolResult, ErrorData> {
        self.api("report_template_save", json!({"template": a.template, "default": a.default}))
    }

    #[tool(description = "Embed a saved template in the project (so it travels with the file) or, with no name, remove the embedded template.")]
    async fn report_template_apply(&self, Parameters(a): Parameters<ReportTemplateApplyArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("report_template_apply", json!({"file": f, "name": a.name}))
    }

    #[tool(description = "List the hourly channels of the latest run (key, label, unit, how they aggregate) for export_results and results_heatmap.")]
    async fn results_channels(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("results_channels", json!({"file": f}))
    }

    #[tool(description = "The 365 × 24 matrix (grid[day][hour], local standard time) of one hourly channel, for carpet plots.")]
    async fn results_heatmap(&self, Parameters(a): Parameters<HeatmapArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("results_heatmap", json!({"file": f, "channel": a.channel, "energy_unit": a.energy_unit}))
    }

    #[tool(description = "CO2 emissions avoided per year and over the lifetime: PV energy used on site plus exported times the grid emission factor (/report/grid_co2_g_per_kwh, g CO2/kWh), with optional car-kilometre and tree equivalents.")]
    async fn results_environment(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("results_environment", json!({"file": f}))
    }

    #[tool(description = "I–V and P–V curve points (V, I, P) with the maximum power point for a module, an array's strings and each inverter MPPT input, with the project's PV model. Conditions: STC, given g_w_m2/t_cell_c, or an hour of the latest run (hour, or day_of_year + hour_of_day).")]
    async fn iv_curves(&self, Parameters(a): Parameters<IvArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("iv_curves", json!({"file": f, "array": a.array, "scope": a.scope, "g_w_m2": a.g_w_m2, "t_cell_c": a.t_cell_c,
            "hour": a.hour, "day_of_year": a.day_of_year, "hour_of_day": a.hour_of_day, "points": a.points}))
    }

    #[tool(description = "Attach a PNG or JPEG from the workspace to the project (stored in the project file) with a caption. Printed in the Pictures section of the extended and planner reports. Up to 24 pictures.")]
    async fn report_picture_add(&self, Parameters(a): Parameters<PictureAddArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let source = self.path(&a.source, false, true)?;
        self.api("report_picture_add", json!({"file": f, "source": source, "caption": a.caption, "position": a.position}))
    }

    #[tool(description = "Change the caption or the position of an attached report picture.")]
    async fn report_picture_update(&self, Parameters(a): Parameters<PictureEditArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("report_picture_update", json!({"file": f, "id": a.id, "caption": a.caption, "position": a.position}))
    }

    #[tool(description = "Remove an attached report picture.")]
    async fn report_picture_remove(&self, Parameters(a): Parameters<FileIdArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("report_picture_remove", json!({"file": f, "id": a.id}))
    }

    #[tool(description = "List the attached report pictures (id, caption, size), optionally with the images as base64.")]
    async fn report_picture_list(&self, Parameters(a): Parameters<PictureListArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("report_picture_list", json!({"file": f, "include_images": a.include_images}))
    }

    #[tool(description = "Year-1 bills with and without the plant and the cash flow (savings, export revenue, O&M, replacements, loan, cumulative) with NPV, IRR, payback and LCOE from the latest run.")]
    async fn cash_flow(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("cash_flow", json!({"file": f}))
    }

    #[tool(description = "Sensitivity (tornado data): vary investment, electricity price, feed-in price, yield, interest rate, escalation, O&M or discount rate one at a time and return NPV, IRR, payback and LCOE per step. Reuses the stored simulation; yield scales the plant's bill reduction proportionally.")]
    async fn sensitivity(&self, Parameters(a): Parameters<SensitivityArgs>, context: rmcp::service::RequestContext<rmcp::RoleServer>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let params = json!({"file": f, "variables": a.variables, "steps": a.steps, "resimulate": a.resimulate});
        match run_long(&context, "Re-simulating", move |progress| app::api::dispatch("sensitivity", &params, progress)).await? { Ok(v) => ok(v), Err(e) => app_err(e) }
    }

    #[tool(description = "Credit editor: the largest loan (annuity, equal_principal or bullet) whose minimum DSCR meets the target, found by deterministic bisection on the stored cash flow, with DSCR, LLCR and PLCR.")]
    async fn size_debt(&self, Parameters(a): Parameters<SizeDebtArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("size_debt", json!({"file": f, "target_dscr": a.target_dscr, "rate_pct": a.rate_pct, "years": a.years, "repayment": a.repayment,
            "grace_years": a.grace_years, "payout_pct": a.payout_pct, "payments_per_year": a.payments_per_year}))
    }

    #[tool(description = "Save the current design as a named variant.")]
    async fn create_variant(&self, Parameters(a): Parameters<VariantArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("create_variant", json!({"file": f, "name": a.name}))
    }

    #[tool(description = "Make a saved variant the active design (keep_current saves the current design first).")]
    async fn apply_variant(&self, Parameters(a): Parameters<VariantIdArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("apply_variant", json!({"file": f, "id": a.id, "keep_current": a.keep_current}))
    }

    #[tool(description = "Simulate the current design and every variant with their own pinned inputs and compare yield, self-consumption, autarky, grid exchange, NPV, IRR, payback and LCOE.")]
    async fn compare_variants(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let ws = self.workspace.clone();
        match tokio::task::spawn_blocking(move || { let _ = ws; app::api::dispatch("compare_variants", &json!({"file": f}), &mut |_| true) }).await {
            Ok(Ok(v)) => ok(v), Ok(Err(e)) => app_err(e), Err(e) => Err(ErrorData::internal_error(e.to_string(), None)),
        }
    }

    #[tool(description = "Search the workspace equipment library (library.sqlite in the workspace; offline, versioned).")]
    async fn library_list(&self, Parameters(a): Parameters<LibraryArgs>) -> Result<CallToolResult, ErrorData> {
        self.api("library_list", json!({"library": self.library(), "kind": a.kind.map(|k| k.as_str()), "query": a.query}))
    }

    #[tool(description = "Save an equipment record to the workspace library as a new revision (validated; modules are fitted).")]
    async fn library_save(&self, Parameters(a): Parameters<LibrarySaveArgs>) -> Result<CallToolResult, ErrorData> {
        self.api("library_save", json!({"library": self.library(), "kind": a.kind.as_str(), "record": a.record}))
    }

    #[tool(description = "Copy a library record into a project (the project keeps its own copy and never depends on the library).")]
    async fn library_pin(&self, Parameters(a): Parameters<PinArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("library_pin", json!({"library": self.library(), "file": f, "kind": a.kind.as_str(), "id": a.id}))
    }

    #[tool(description = "Import a metered consumption series from a workspace file into the project.")]
    async fn import_load(&self, Parameters(a): Parameters<LoadArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let src = self.path(&a.source, false, true)?;
        let mut p = json!({"file": f, "source": src, "unit": a.unit.unwrap_or_else(|| "kwh".into())});
        if let Some(l) = a.leap_day { p["leap_day"] = json!(l); }
        self.api("import_load", p)
    }

    #[tool(description = "Search the imported equipment and tariff catalog (workspace catalog.sqlite). Returns the latest revision per entity with its revision count, company and country.")]
    async fn catalog_search(&self, Parameters(a): Parameters<CatalogSearchArgs>) -> Result<CallToolResult, ErrorData> {
        self.api("catalog_search", json!({"catalog": self.catalog(), "family": a.family, "query": a.query, "available_only": a.available_only, "limit": a.limit.unwrap_or(25)}))
    }

    #[tool(description = "Catalog entry details: normalised SolarCraft record with units, original record, issues, join checks, all revisions and the changelog history.")]
    async fn catalog_details(&self, Parameters(a): Parameters<CatalogItemArgs>) -> Result<CallToolResult, ErrorData> {
        self.api("catalog_details", json!({"catalog": self.catalog(), "family": a.family, "id": a.id, "version": a.version}))
    }

    #[tool(description = "Pin a catalog revision (latest when version is omitted) into the project library; the project keeps the record and its catalog reference.")]
    async fn catalog_pin(&self, Parameters(a): Parameters<CatalogPinArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("catalog_pin", json!({"catalog": self.catalog(), "file": f, "family": a.family, "id": a.id, "version": a.version}))
    }

    #[tool(description = "Apply catalog tariffs to the project billing: import side (demand or net-metering tariff with its decoded time-of-use schedule) and/or export side (feed-in tariff). Reports applied and not-applied rules.")]
    async fn catalog_apply_tariff(&self, Parameters(a): Parameters<CatalogTariffArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("catalog_apply_tariff", json!({"catalog": self.catalog(), "file": f, "import": a.import, "export": a.export}))
    }

    #[tool(description = "Get the 3D scene: objects (buildings, blocks, cylinders, trees, terrain, imported meshes), roof faces with tilt/azimuth/area, module fields with modules and strings, counts and geometry issues. Coordinates: metres, x east, y north, z up.")]
    async fn scene_get(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("scene_get", json!({"file": f}))
    }

    #[tool(description = "Edit the 3D scene in one transaction (all edits or none; one undo step). Stable ids: bld-N, blk-N, cyl-N, tree-N, ter-N, mesh-N, fld-N; faces bld-N/roof-K; modules fld-N/mNNNN; strings fld-N/sK. Use preview=true to check first. Returns the scene, touched ids and issues.")]
    async fn scene_edit(&self, Parameters(a): Parameters<SceneEditArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("scene_edit", json!({"file": f, "edits": a.edits, "preview": a.preview}))
    }

    #[tool(description = "Bind a module field to an electrical array: the field takes the array module's size (if not yet placed); the array takes the field's tilt, azimuth and, once routed, its modules per string and string count. The simulation then shades that array per module from the scene.")]
    async fn scene_bind(&self, Parameters(a): Parameters<SceneBindArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("scene_bind", json!({"file": f, "field": a.field, "array_id": a.array_id, "match_array": a.match_array}))
    }

    #[tool(description = "List the built-in 3D object library (chimney, vent, dish, antenna, HVAC unit, skylight, parapet, lightning rod, bay window, dormers, tree species with seasonal transparency) with parameters, and the fire-rule presets. Insert with scene_edit op add_from_library.")]
    async fn scene_library(&self) -> Result<CallToolResult, ErrorData> { self.api("scene_library", json!({})) }

    #[tool(description = "Fire-path and keep-out rule presets and, per module field with rules, compliance of the placed modules (violations per module: rule, required and actual distance). Rules are set in a field layout: {\"rules\": {\"preset\": \"generic_ifc_residential\"}}; presets are generic examples, not local code.")]
    async fn scene_rules(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("scene_rules", json!({"file": f}))
    }

    #[tool(description = "Shade animation data for one day: per time step the sun position, shadow polygons on roof faces and the shaded fraction of each module.")]
    async fn scene_shade_frames(&self, Parameters(a): Parameters<SceneFramesArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("scene_shade_frames", json!({"file": f, "month": a.month.unwrap_or(6), "day": a.day.unwrap_or(21), "step_minutes": a.step_minutes.unwrap_or(30.0)}))
    }

    #[tool(description = "Hours per month each module is shaded (hourly, local mean solar time; tree crowns use their seasonal transparency).")]
    async fn scene_shade_frequency(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("scene_shade_frequency", json!({"file": f}))
    }

    #[tool(description = "Export the annual loss-by-module heat map of the latest simulation as a PNG or SVG file in the workspace. Side effect: creates a file.")]
    async fn scene_heatmap(&self, Parameters(a): Parameters<SceneHeatmapArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let out = self.path(&a.output, false, false)?;
        if out.exists() && !a.overwrite { return Err(ErrorData::invalid_params("output exists; pass overwrite=true".to_string(), None)); }
        self.api("scene_heatmap", json!({"file": f, "output": out}))
    }

    #[tool(description = "3D cable routes and trays (scene_edit ops add_cable_route / update_cable_route / remove_cable_route) with lengths from the 3D path. Import them into the cable plan with cable_plan mode sync_routes; the plan feeds cable losses and the bill of materials.")]
    async fn scene_cables(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("scene_cables", json!({"file": f}))
    }

    #[tool(description = "Per-module shading of the latest run: beam loss with bypass diodes and geometric, sky view factor, string, per field.")]
    async fn scene_shading(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("scene_shading", json!({"file": f}))
    }

    #[tool(description = "Render the 3D scene to a PNG (z-buffered) or SVG file in the workspace, coloured by material, string or shading loss. Side effect: creates a file.")]
    async fn scene_render(&self, Parameters(a): Parameters<SceneRenderArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let out = self.path(&a.output, false, false)?;
        if out.exists() && !a.overwrite { return Err(ErrorData::invalid_params("output exists; pass overwrite=true".to_string(), None)); }
        let cam = json!({"yaw_deg": a.yaw_deg.unwrap_or(25.0), "pitch_deg": a.pitch_deg.unwrap_or(35.0), "width": 1200, "height": 800});
        let params = json!({"file": f, "camera": cam, "color_by": a.color_by.unwrap_or_else(|| "material".into())});
        let png = out.extension().and_then(|e| e.to_str()) == Some("png");
        if !png && out.extension().and_then(|e| e.to_str()) != Some("svg") { return Err(ErrorData::invalid_params("output must end in .png or .svg".to_string(), None)); }
        let r = if png { app::scene_ops::image(&f, &params).and_then(|v| {
            use base64::Engine;
            let b = base64::engine::general_purpose::STANDARD.decode(v["png_base64"].as_str().unwrap_or("")).unwrap_or_default();
            std::fs::write(&out, &b).map(|_| json!({"file": a.output, "bytes": b.len()})).map_err(|e| app::AppError { code: "EXPORT", message: e.to_string() })
        }) } else { app::scene_ops::svg(&f, &params).and_then(|s| std::fs::write(&out, &s).map(|_| json!({"file": a.output, "bytes": s.len()})).map_err(|e| app::AppError { code: "EXPORT", message: e.to_string() })) };
        match r { Ok(v) => ok(v), Err(e) => app_err(e) }
    }

    #[tool(description = "Export the 3D scene to CAD/BIM/mesh: glTF/GLB, OBJ, DXF (3D faces + hidden-line roof plan + strings), IFC4 (IfcRoof/IfcWall/IfcSolarDevice with Pset_SolarCraft), IngeTrazo .igz, or scene JSON. Returns a fidelity report (units, axes, georeference, coordinate error, what the format cannot carry). Side effect: creates a file.")]
    async fn scene_export(&self, Parameters(a): Parameters<SceneExportArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let out = self.path(&a.output, false, false)?;
        if out.exists() && !a.overwrite { return Err(ErrorData::invalid_params("output exists; pass overwrite=true".to_string(), None)); }
        self.api("scene_export", json!({"file": f, "output": out}))
    }

    #[tool(description = "Import a CAD/BIM/mesh file from the workspace into the 3D scene as one undoable transaction (preview=true to inspect first). SolarCraft exports come back exactly; other files become mesh objects that shade and carry their source identity. relink=true updates objects previously imported from the same file and keeps SolarCraft edits. SketchUp, Revit and DWG are reported with the export path to use instead.")]
    async fn scene_import(&self, Parameters(a): Parameters<SceneImportArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let src = self.path(&a.source, false, true)?;
        self.api("scene_import", json!({"file": f, "source": src, "options": a.options.unwrap_or(json!({})), "preview": a.preview}))
    }

    #[tool(description = "Editable single-line diagram generated from the plant, protection devices and cable plan: get it, update positions, labels and added elements (saved in the project), or render it to SVG or PDF.")]
    async fn single_line(&self, Parameters(a): Parameters<SingleLineArgs>) -> Result<CallToolResult, ErrorData> {
        let file = self.path(&a.file, true, true)?;
        match a.action.as_deref().unwrap_or("get") {
            "get" => self.api("single_line_get", json!({"file": file})),
            "update" => {
                let mut request = a.update.unwrap_or_else(|| json!({}));
                request["file"] = json!(file);
                self.api("single_line_update", request)
            }
            "render" => {
                let mut request = json!({"file": file, "format": a.format.unwrap_or_else(|| "svg".into())});
                if let Some(lang) = a.lang { request["lang"] = json!(lang); }
                if let Some(output) = a.output { request["output"] = json!(self.path(&output, false, false)?); }
                self.api("single_line_render", request)
            }
            _ => Err(ErrorData::invalid_params("action must be get, update or render".to_string(), None)),
        }
    }

    #[tool(description = "Preview, load, or save radial AC/DC fault studies, device duty and upstream/downstream coordination using explicit source, conductor and device inputs.")]
    async fn network_faults(&self, Parameters(a): Parameters<NetworkFaultArgs>) -> Result<CallToolResult, ErrorData> {
        let file = self.path(&a.file, true, true)?;
        let mut request = json!({"file": file, "mode": if a.save { "save" } else { "preview" }});
        if let Some(studies) = a.studies { request["studies"] = json!(studies); }
        self.api("network_faults", request)
    }

    #[tool(description = "Off-grid sizing assistant: simulates every PV kWp x battery kWh (x generator kVA) candidate of an islanded project and returns autonomy, loss of load probability, generator runtime, lifetime cost and the smallest design (lowest investment) that meets target_lolp.")]
    async fn offgrid_sizing(&self, Parameters(a): Parameters<OffgridSizingArgs>, context: rmcp::service::RequestContext<rmcp::RoleServer>) -> Result<CallToolResult, ErrorData> {
        let file = self.path(&a.file, true, true)?;
        let params = json!({"file": file, "pv_kwp": a.pv_kwp, "battery_kwh": a.battery_kwh, "generator_kva": a.generator_kva, "target_lolp": a.target_lolp});
        match run_long(&context, "Sizing", move |progress| app::api::dispatch("offgrid_sizing", &params, progress)).await? { Ok(v) => ok(v), Err(e) => app_err(e) }
    }

    #[tool(description = "Delete a project file and its journal files from the workspace. Destructive: the first call returns a preview and a confirm_token and deletes nothing; repeat the call with the same arguments and the token to delete.")]
    async fn delete_project(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        let mut removed = vec![];
        for suffix in ["", "-wal", "-shm", "-journal"] {
            let mut name = f.clone().into_os_string();
            name.push(suffix);
            let name = PathBuf::from(name);
            if name.exists() {
                if let Err(e) = std::fs::remove_file(&name) { return app_err(app::AppError { code: "DELETE", message: format!("{}: {e}", name.display()) }); }
                removed.push(name.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
            }
        }
        ok(json!({"deleted": a.file, "removed_files": removed}))
    }

    #[tool(description = "List projects that were open when SolarCraft last stopped abnormally (recovery sessions) with their integrity state. Changes nothing.")]
    async fn recovery_list(&self) -> Result<CallToolResult, ErrorData> { self.api("recovery_list", json!({})) }

    #[tool(description = "Discard a recovery session and its snapshots without restoring anything. Destructive: the first call returns a preview and a confirm_token; repeat the call with the token to discard.")]
    async fn recovery_discard(&self, Parameters(a): Parameters<RecoverySessionArgs>) -> Result<CallToolResult, ErrorData> {
        self.api("recovery_discard", json!({"session": a.session}))
    }

    #[tool(description = "Redo the last undone change. Any new edit after an undo clears what can be redone. Returns redo_available.")]
    async fn redo(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("redo", json!({"file": f}))
    }

    #[tool(description = "Restore a project from a backup made with `export`: checks the file, refuses newer project schemas, and never overwrites an existing project unless overwrite=true.")]
    async fn restore_backup(&self, Parameters(a): Parameters<RestoreArgs>) -> Result<CallToolResult, ErrorData> {
        let src = self.path(&a.source, true, true)?;
        let f = self.path(&a.file, true, false)?;
        self.api("restore_backup", json!({"source": src, "file": f, "overwrite": a.overwrite}))
    }

    #[tool(description = "Import PVsyst .PAN (module) and .OND (inverter) files, or a folder of them, or a CEC/Sandia inverter table (.csv, optionally filtered with match), as imported equipment records. Adds them to a project (file) and/or the workspace library (to_library). Reports encoding, warnings and the keys that were not imported.")]
    async fn import_equipment_file(&self, Parameters(a): Parameters<ImportEquipmentArgs>) -> Result<CallToolResult, ErrorData> {
        let src = self.path(&a.source, false, true)?;
        let mut p = json!({"source": src, "kind": a.kind, "match": a.name_match});
        if let Some(f) = &a.file { p["file"] = json!(self.path(f, true, true)?); }
        if a.to_library { p["library"] = json!(self.library()); }
        self.api("import_equipment_file", p)
    }

    #[tool(description = "Export the workspace equipment library to JSON or CSV (CSV holds one kind). JSON with all_revisions is a lossless backup. Side effect: creates a file.")]
    async fn library_export(&self, Parameters(a): Parameters<LibraryExportArgs>) -> Result<CallToolResult, ErrorData> {
        let out = self.path(&a.output, false, false)?;
        if out.exists() && !a.overwrite { return Err(ErrorData::invalid_params("output exists; pass overwrite=true".to_string(), None)); }
        self.api("library_export", json!({"library": self.library(), "output": out, "format": a.format.unwrap_or_else(|| "json".into()), "kind": a.kind, "all_revisions": a.all_revisions}))
    }

    #[tool(description = "Import a CSV or JSON equipment file into the workspace library with header mapping and duplicate detection by manufacturer + model + version. dry_run reports without writing.")]
    async fn library_import_data(&self, Parameters(a): Parameters<LibraryImportArgs>) -> Result<CallToolResult, ErrorData> {
        let src = self.path(&a.source, false, true)?;
        let mut p = json!({"library": self.library(), "source": src, "kind": a.kind, "on_duplicate": a.on_duplicate.unwrap_or_else(|| "skip".into()), "dry_run": a.dry_run});
        if let Some(m) = a.mapping { p["mapping"] = m; }
        if a.restore { p["mode"] = json!("restore"); }
        self.api("library_import_data", p)
    }

    #[tool(description = "List catalog-pinned equipment in the project whose catalog entry has a newer revision, with a field-by-field diff, the places that use it, and whether it was edited in the project. Changes nothing.")]
    async fn equipment_updates(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("equipment_updates", json!({"catalog": self.catalog(), "file": f}))
    }

    #[tool(description = "Update one pinned equipment record to a newer catalog revision (references follow). One undoable change; stored results become outdated. Refuses if the record was edited in the project unless force=true.")]
    async fn apply_equipment_update(&self, Parameters(a): Parameters<EquipmentUpdateArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("apply_equipment_update", json!({"catalog": self.catalog(), "file": f, "kind": a.kind, "id": a.id, "to_version": a.to_version, "force": a.force}))
    }

    #[tool(description = "List consumption load profiles: built-in synthetic shapes (builtin:residential, office, retail, flat) and profiles imported into the workspace consumption library, with metadata.")]
    async fn consumption_list(&self, Parameters(a): Parameters<ConsumptionListArgs>) -> Result<CallToolResult, ErrorData> {
        self.api("consumption_list", json!({"profiles": self.profiles(), "query": a.query, "category": a.category}))
    }

    #[tool(description = "Import a consumption CSV (a full year of kWh or kW values) into the workspace consumption library with metadata. Importing the same content and name again replaces it. Side effect: writes the library.")]
    async fn consumption_import(&self, Parameters(a): Parameters<ConsumptionImportArgs>) -> Result<CallToolResult, ErrorData> {
        let src = self.path(&a.source, false, true)?;
        self.api("consumption_import", json!({"profiles": self.profiles(), "source": src, "name": a.name, "description": a.description, "category": a.category, "country": a.country, "tags": a.tags, "unit": a.unit, "utc_offset_h": a.utc_offset_h}))
    }

    #[tool(description = "Scale a consumption shape (built-in or stored) to 12 monthly kWh totals and store it as a new profile in the workspace consumption library; apply it with consumption_apply. Side effect: writes the library.")]
    async fn consumption_monthly(&self, Parameters(a): Parameters<ConsumptionMonthlyArgs>) -> Result<CallToolResult, ErrorData> {
        self.api("consumption_monthly", json!({"profiles": self.profiles(), "shape": a.shape, "monthly_kwh": a.monthly_kwh, "name": a.name, "description": a.description, "category": a.category}))
    }

    #[tool(description = "Apply a consumption profile to a project: a built-in shape sets the synthetic profile (optionally with annual_kwh); a stored series becomes the base, island or consumer load. One undoable change.")]
    async fn consumption_apply(&self, Parameters(a): Parameters<ConsumptionApplyArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("consumption_apply", json!({"profiles": self.profiles(), "file": f, "id": a.id, "annual_kwh": a.annual_kwh, "island": a.island, "consumer": a.consumer}))
    }

    #[tool(description = "Search the workspace equipment library for catalog categories (trackers, mounting systems, fuses, circuit breakers, SPDs, cables, heat pumps, boilers, hot water tanks) by words and field filters. Save records with category_save.")]
    async fn category_search(&self, Parameters(a): Parameters<CategorySearchArgs>) -> Result<CallToolResult, ErrorData> {
        self.api("category_search", json!({"library": self.library(), "include_shared": false, "category": a.category, "query": a.query, "filters": a.filters, "limit": a.limit}))
    }

    #[tool(description = "Save a catalog-category record (tracker, mounting system, fuse, circuit breaker, SPD, cable, heat pump, boiler, hot water tank) to the workspace equipment library; validated against the category schema, a new revision when the id exists. Side effect: writes the library.")]
    async fn category_save(&self, Parameters(a): Parameters<CategorySaveArgs>) -> Result<CallToolResult, ErrorData> {
        if !app::categories::is_category(&a.category) { return Err(ErrorData::invalid_params(format!("'{}' is not a catalog category; use {}", a.category, app::categories::kinds().join(", ")), None)); }
        self.api("library_save", json!({"library": self.library(), "kind": a.category, "record": a.record}))
    }

    #[tool(description = "Pin a category record (tracker, mounting system, fuse, circuit breaker, SPD, cable, thermal equipment, EV vehicle) from the workspace library into the project as an embedded copy with provenance. Pinned mounting systems, cables and protection devices name the parts in the bill of materials; pinned protection devices are checked against the computed duty by validate. One undoable change.")]
    async fn category_pin(&self, Parameters(a): Parameters<CategoryPinArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("category_pin", json!({"library": self.library(), "file": f, "kind": a.category, "id": a.id}))
    }

    #[tool(description = "Compare 2 to 6 records of one family side by side: aligned attributes with units, best values marked, and derived values (module efficiency, Pmax at 60 degC, price per Wp when the record has a price; inverter European and CEC efficiency; battery usable kWh).")]
    async fn catalog_compare(&self, Parameters(a): Parameters<CatalogCompareArgs>) -> Result<CallToolResult, ErrorData> {
        self.api("catalog_compare", json!({"catalog": self.catalog(), "library": self.library(), "family": a.family, "ids": a.ids, "source": a.source}))
    }

    #[tool(description = "Search the built-in offline help (user documentation) by words; returns ranked sections with snippets. Read one with help_topic.")]
    async fn help_search(&self, Parameters(a): Parameters<HelpSearchArgs>) -> Result<CallToolResult, ErrorData> { self.api("help_search", json!({"query": a.query, "limit": a.limit})) }

    #[tool(description = "Return a built-in help topic, or one section of it, as Markdown.")]
    async fn help_topic(&self, Parameters(a): Parameters<HelpTopicArgs>) -> Result<CallToolResult, ErrorData> { self.api("help_topic", json!({"id": a.id, "section": a.section})) }

    #[tool(description = "Save the project's design as a template (no weather, results, customer data, photos or scene unless include_scene) in the workspace templates folder.")]
    async fn save_template(&self, Parameters(a): Parameters<TemplateSaveArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("save_template", json!({"file": f, "name": a.name, "description": a.description.unwrap_or_default(), "include_scene": a.include_scene, "overwrite": a.overwrite}))
    }

    #[tool(description = "List the templates of the workspace templates folder.")]
    async fn list_templates(&self) -> Result<CallToolResult, ErrorData> { self.api("list_templates", json!({})) }

    #[tool(description = "Delete a template.")]
    async fn delete_template(&self, Parameters(a): Parameters<TemplateIdArgs>) -> Result<CallToolResult, ErrorData> { self.api("delete_template", json!({"id": a.id})) }

    #[tool(description = "Create a new project file from a template with a name and site. The design is the template's; weather and customer data are empty.")]
    async fn create_from_template(&self, Parameters(a): Parameters<TemplateNewArgs>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, false)?;
        self.api("create_from_template", json!({"template": a.template, "file": f, "name": a.name, "latitude": a.latitude, "longitude": a.longitude}))
    }

    #[tool(description = "Defaults applied to new projects in this workspace (albedo, losses, economics, tariff, mode, report language).")]
    async fn user_defaults(&self) -> Result<CallToolResult, ErrorData> { self.api("user_defaults", json!({})) }

    #[tool(description = "Merge defaults for new projects in this workspace (a null value removes a key; replace=true starts empty). Values are validated against the project model before saving.")]
    async fn set_user_defaults(&self, Parameters(a): Parameters<DefaultsArgs>) -> Result<CallToolResult, ErrorData> {
        self.api("set_user_defaults", json!({"defaults": a.defaults, "replace": a.replace}))
    }

    #[tool(description = "SolarCraft's own example projects (made-up data, generated from code): without dir they are listed; with dir (a workspace folder) they are created and checked.")]
    async fn example_projects(&self, Parameters(a): Parameters<ExampleArgs>) -> Result<CallToolResult, ErrorData> {
        let dir = match &a.dir { Some(d) => Some(self.path(d, false, false)?), None => None };
        self.api("example_projects", json!({"dir": dir, "ids": a.ids.unwrap_or_default(), "overwrite": a.overwrite}))
    }

    #[tool(description = "Undo the last saved change to the project.")]
    async fn undo(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        self.api("undo", json!({"file": f}))
    }

    #[tool(description = "List recent changes (newest first).")]
    async fn history(&self, Parameters(a): Parameters<FileArg>) -> Result<CallToolResult, ErrorData> {
        let f = self.path(&a.file, true, true)?;
        match app::history(&f, 50) { Ok(h) => ok(json!({"changes": h.into_iter().map(|(s, op, at)| json!({"seq": s, "op": op, "at_unix": at})).collect::<Vec<_>>()})), Err(e) => app_err(e) }
    }
}

impl SolarCraftMcp {
    /// For a call of a `CONFIRMED_TOOLS` tool: `None` when this call destroys nothing (it runs directly),
    /// otherwise the preview of what it would destroy.
    fn destructive_preview(&self, tool: &str, args: &Value) -> Result<Option<Value>, ErrorData> {
        let text = |k: &str| args.get(k).and_then(Value::as_str).map(str::to_string);
        let need = |k: &str| text(k).ok_or_else(|| ErrorData::invalid_params(format!("missing parameter '{k}'"), None));
        let project_facts = |f: &Path| -> Value {
            match solarcraft_store::Store::open(f).and_then(|s| { let p = s.load()?; let (changes, blobs) = s.counts()?; Ok((p, changes, blobs)) }) {
                Ok((p, changes, blobs)) => json!({"name": p.name.value, "schema_version": p.schema_version, "changes": changes, "blobs": blobs, "size_bytes": std::fs::metadata(f).map(|m| m.len()).unwrap_or(0)}),
                Err(e) => json!({"unreadable": e.to_string(), "size_bytes": std::fs::metadata(f).map(|m| m.len()).unwrap_or(0)}),
            }
        };
        Ok(match tool {
            "delete_project" => {
                let f = self.path(&need("file")?, true, true)?;
                Some(json!({"action": "delete the project file and its journal files", "file": need("file")?, "project": project_facts(&f), "undoable": false}))
            }
            "restore_backup" => {
                let f = self.path(&need("file")?, true, false)?;
                if !args.get("overwrite").and_then(Value::as_bool).unwrap_or(false) || !f.exists() { return Ok(None); }
                let src = self.path(&need("source")?, true, true)?;
                Some(json!({"action": "replace an existing project with a backup", "file": need("file")?, "replaced_project": project_facts(&f), "backup": project_facts(&src), "undoable": false}))
            }
            "library_import_data" => {
                if !args.get("restore").and_then(Value::as_bool).unwrap_or(false) || args.get("dry_run").and_then(Value::as_bool).unwrap_or(false) { return Ok(None); }
                let src = self.path(&need("source")?, false, true)?;
                let mut p = json!({"library": self.library(), "source": src, "kind": args.get("kind"), "on_duplicate": text("on_duplicate").unwrap_or_else(|| "skip".into()), "dry_run": true, "mode": "restore"});
                if let Some(m) = args.get("mapping") { p["mapping"] = m.clone(); }
                let report = app::api::dispatch("library_import_data", &p, &mut |_| true).unwrap_or_else(|e| json!({"preview_error": e.message}));
                Some(json!({"action": "restore the workspace equipment library from a backup, putting records back with their revision numbers", "library": "library.sqlite", "dry_run_report": report, "undoable": false}))
            }
            "delete_template" => Some(json!({"action": "delete a project template", "template": need("id")?, "undoable": false})),
            "chart_delete" => Some(json!({"action": "delete a saved chart spec", "file": need("file")?, "chart": need("id")?, "undoable": false})),
            "recovery_discard" => {
                let id = need("session")?;
                let listed = app::api::dispatch("recovery_list", &json!({}), &mut |_| true).map_err(|e| ErrorData::internal_error(e.message, None))?;
                let session = listed["sessions"].as_array().and_then(|a| a.iter().find(|s| s["session"].as_str() == Some(id.as_str()))).cloned();
                Some(json!({"action": "discard a recovery session and its snapshots", "session": id, "found": session.is_some(), "details": session, "undoable": false}))
            }
            _ => None,
        })
    }

    /// `Some(response)` when the call must not run now: a destructive call without a valid confirmation answers with
    /// its preview and a fresh token. `None` lets the call run (not destructive, or confirmed).
    fn confirmation_gate(&self, tool: &str, args: Value, token: Option<String>) -> Result<Option<CallToolResult>, ErrorData> {
        if !CONFIRMED_TOOLS.contains(&tool) {
            return if token.is_some() { Err(ErrorData::invalid_params(format!("{tool} does not take a confirm_token"), None)) } else { Ok(None) };
        }
        let Some(preview) = self.destructive_preview(tool, &args)? else { return Ok(None) };
        let fingerprint = idempotency::fingerprint(tool, &args);
        let now = std::time::Instant::now();
        let mut tokens = self.confirmations.lock().unwrap_or_else(|e| e.into_inner());
        let refusal = match token {
            None => None,
            Some(t) => match tokens.redeem(&t, &fingerprint, now) { Ok(()) => return Ok(None), Err(r) => Some(r) },
        };
        let (code, message) = match refusal {
            Some(confirm::Refusal::Expired) => ("CONFIRMATION_EXPIRED", "The confirmation token has expired. Nothing was done; this is a new preview."),
            Some(confirm::Refusal::Mismatch) => ("CONFIRMATION_INVALID", "The confirmation token belongs to a different call. Nothing was done; this is a preview of this call."),
            Some(confirm::Refusal::Unknown) => ("CONFIRMATION_INVALID", "The confirmation token is unknown or was already used. Nothing was done; this is a new preview."),
            None => ("CONFIRMATION_REQUIRED", "This operation is destructive and was not performed. Repeat the call with the same arguments and this confirm_token to perform it."),
        };
        let new_token = tokens.issue(&fingerprint, now);
        Ok(Some(CallToolResult::structured_error(json!({
            "code": code, "message": message, "tool": tool, "confirm_token": new_token, "expires_in_s": confirm::TTL.as_secs(), "preview": preview,
        }))))
    }

    /// Run a tool call after the confirmation check: idempotency replay, then the tool itself.
    async fn run_tool(&self, key: Option<String>, tool: String, request: rmcp::model::CallToolRequestParams, context: rmcp::service::RequestContext<rmcp::RoleServer>) -> Result<rmcp::model::CallToolResponse, ErrorData> {
        let Some(key) = key.filter(|_| !READ_ONLY_TOOLS.contains(&tool.as_str())) else {
            return self.tool_router.call(rmcp::handler::server::tool::ToolCallContext::new(self, request, context)).await;
        };
        let args = request.arguments.clone().map(Value::Object).unwrap_or(Value::Null);
        let fingerprint = idempotency::fingerprint(&tool, &args);
        match self.idem.lock().unwrap_or_else(|e| e.into_inner()).begin(&key, &tool, &fingerprint) {
            idempotency::Begin::Replay(stored) => {
                if let Ok(result) = serde_json::from_value::<CallToolResult>(stored) { return Ok(rmcp::model::CallToolResponse::Complete(result)); }
                // A stored result that no longer parses is treated as absent and run again below.
            }
            idempotency::Begin::Mismatch(message) => return Err(ErrorData::invalid_params(message, Some(json!({"idempotency_key": key})))),
            idempotency::Begin::InFlight => return Err(ErrorData::invalid_params(format!("a call with idempotency_key '{key}' is still running"), None)),
            idempotency::Begin::Fresh => {}
        }
        let outcome = self.tool_router.call(rmcp::handler::server::tool::ToolCallContext::new(self, request, context)).await;
        let stored = match &outcome {
            Ok(rmcp::model::CallToolResponse::Complete(r)) if r.is_error != Some(true) => serde_json::to_value(r).ok(),
            _ => None,
        };
        self.idem.lock().unwrap_or_else(|e| e.into_inner()).finish(&key, &tool, &fingerprint, stored);
        outcome
    }

    fn library(&self) -> PathBuf { self.workspace.join("library.sqlite") }
    fn profiles(&self) -> PathBuf { self.workspace.join("consumption.sqlite") }
    fn catalog(&self) -> PathBuf { self.workspace.join("catalog.sqlite") }
    fn api(&self, method: &str, params: Value) -> Result<CallToolResult, ErrorData> {
        match app::api::dispatch(method, &params, &mut |_| true) { Ok(v) => ok(v), Err(e) => app_err(e) }
    }
}

#[tool_handler]
impl ServerHandler for SolarCraftMcp {
    async fn call_tool(&self, mut request: rmcp::model::CallToolRequestParams, context: rmcp::service::RequestContext<rmcp::RoleServer>) -> Result<rmcp::model::CallToolResponse, ErrorData> {
        // `idempotency_key` is handled here, before the tool sees its arguments.
        let key = match request.arguments.as_mut().and_then(|a| a.remove("idempotency_key")) {
            None | Some(Value::Null) => None,
            Some(Value::String(k)) => { idempotency::validate_key(&k).map_err(|m| ErrorData::invalid_params(m, None))?; Some(k) }
            Some(_) => return Err(ErrorData::invalid_params("idempotency_key must be a string".to_string(), None)),
        };
        let tool = request.name.to_string();
        // Destructive tools need a confirmation round first (MCP-003).
        let token = match request.arguments.as_mut().and_then(|a| a.remove("confirm_token")) {
            None | Some(Value::Null) => None,
            Some(Value::String(t)) => Some(t),
            Some(_) => return Err(ErrorData::invalid_params("confirm_token must be a string", None)),
        };
        if let Some(response) = self.confirmation_gate(&tool, request.arguments.clone().map(Value::Object).unwrap_or(Value::Null), token)? {
            return Ok(rmcp::model::CallToolResponse::Complete(response));
        }
        self.run_tool(key, tool, request, context).await
    }

    async fn list_tools(&self, _request: Option<rmcp::model::PaginatedRequestParams>, context: rmcp::service::RequestContext<rmcp::RoleServer>) -> Result<rmcp::model::ListToolsResult, ErrorData> {
        let supports_cache_hints = context.protocol_version().is_some_and(|version| version >= rmcp::model::ProtocolVersion::V_2026_07_28);
        let tools = self.tool_router.list_all().into_iter().map(|mut tool| {
            if CONFIRMED_TOOLS.contains(&tool.name.as_ref()) {
                let mut schema = (*tool.input_schema).clone();
                match schema.get_mut("properties").and_then(Value::as_object_mut) {
                    Some(props) => { props.insert("confirm_token".into(), confirm_token_property()); }
                    None => { schema.insert("properties".into(), json!({"confirm_token": confirm_token_property()})); }
                }
                tool.input_schema = Arc::new(schema);
            }
            if !READ_ONLY_TOOLS.contains(&tool.name.as_ref()) {
                let mut schema = (*tool.input_schema).clone();
                match schema.get_mut("properties").and_then(Value::as_object_mut) {
                    Some(props) => { props.insert("idempotency_key".into(), idempotency_property()); }
                    None => { schema.insert("properties".into(), json!({"idempotency_key": idempotency_property()})); }
                }
                tool.input_schema = Arc::new(schema);
            }
            tool
        }).collect();
        Ok(rmcp::model::ListToolsResult {
            result_type: Some(rmcp::model::ResultType::COMPLETE), tools, meta: None, next_cursor: None,
            ttl_ms: supports_cache_hints.then_some(0), cache_scope: supports_cache_hints.then_some(rmcp::model::CacheScope::Public),
        })
    }

    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::from_build_env())
            .with_instructions("SolarCraft PV design tools. Typical flow: create_project → fetch_weather_pvgis (confirm_network) or import_weather → set_section loads/grid/tariff → add_equipment or library_pin → set_roof → set_stringing → set_section storage → validate → simulate → explain / results_hours / cash_flow → create_variant / compare_variants → export_report. Fields are set by JSON pointer with set_fields; every saved change can be undone. Units: SI, angles in degrees, azimuth clockwise from north (180 = south).")
    }
}

/// Value of `--flag value`.
fn flag_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> { args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str) }

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().collect();
    let ws = flag_value(&args, "--workspace").map(PathBuf::from).unwrap_or(std::env::current_dir()?);
    let ws = ws.canonicalize().map_err(|e| format!("workspace {}: {e}", ws.display()))?;
    eprintln!("solarcraft-mcp: workspace {}", ws.display());
    // Recent projects, defaults and templates stay inside the workspace unless the operator chose a folder.
    if std::env::var_os("SOLARCRAFT_CONFIG").is_none() { std::env::set_var("SOLARCRAFT_CONFIG", ws.join(".solarcraft-config")); }
    if args.iter().any(|a| a == "--http") {
        // Optional local Streamable HTTP transport (MCP-004); stdio is not served in this mode.
        let token_file = flag_value(&args, "--http-token-file").ok_or("--http needs --http-token-file <file> holding the bearer token")?;
        let cfg = http::HttpConfig {
            bind: flag_value(&args, "--http-bind").unwrap_or(http::DEFAULT_BIND).parse().map_err(|e| format!("--http-bind: {e}"))?,
            token: http::load_token(Path::new(token_file))?,
            allow_remote: args.iter().any(|a| a == "--http-allow-remote"),
            allowed_hosts: args.iter().enumerate().filter(|(_, a)| *a == "--http-allowed-host").filter_map(|(i, _)| args.get(i + 1).cloned()).collect(),
        };
        let template = SolarCraftMcp::new(ws);
        let running = http::start(cfg, move || template.clone(), tokio::runtime::Handle::current())?;
        eprintln!("solarcraft-mcp: Streamable HTTP on http://{}/mcp (bearer token required)", running.addr);
        tokio::task::spawn_blocking(move || running.wait()).await?;
        return Ok(());
    }
    let service = SolarCraftMcp::new(ws).serve(rmcp::transport::stdio()).await?;
    service.waiting().await?;
    Ok(())
}
