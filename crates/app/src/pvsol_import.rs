// SPDX-License-Identifier: GPL-3.0-or-later
//! Offline import and comparison for the observed ZIP-based PV*SOL project formats.
mod archived_cables;
mod archived_photo;
mod diffuse;
mod ev;
mod grid_storage;
mod consumer_profiles;
mod horizon;
mod archived_routes;
mod archived_scene;
mod archived_shade;
mod island;
mod tariff;
mod net_metering;
mod photoplan_result;
mod thermal;
mod wbv_timing;

use crate::{e, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use flate2::read::GzDecoder;
use roxmltree::{Document, Node};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use solarcraft_model::{derive, plant::{BuckOptimizer, CatalogRef, Coupling, Electrical, FeedIn, InverterUnit, LoadProfile, StringGroup},
    tracking::Tracker, Array, DesignMode, Field, Project, TranspositionModel};
use solarcraft_store::{sha256_hex, InitialBlob, Store};
use solarcraft_weather::{Hour, Provenance, Weather};
use std::{borrow::Cow, collections::{BTreeMap, HashMap}, fs::File, io::{Cursor, Read}, path::Path};
use zip::ZipArchive;

const HOURS: usize = 8760;
const WS_PER_KWH: f64 = 3_600_000.0;
const MAX_ARCHIVE: u64 = 128 * 1024 * 1024;
const REFERENCE_KIND: &str = "pvsol_reference";
const AC: &str = "inverter_ac";
const AC_GROSS: &str = "inverter_ac_gross";
const DC: &str = "pv_dc";

#[derive(Debug, Default, Serialize, Deserialize)]
struct Channel {
    annual_kwh: Option<f64>,
    monthly_kwh: Option<Vec<f64>>,
    hourly_kwh: Option<Vec<f64>>,
    hourly_source: Option<String>,
}

impl Channel {
    fn annual(&self) -> Option<f64> {
        self.annual_kwh.or_else(|| self.hourly_kwh.as_ref().map(|hours| hours.iter().sum()))
    }

    fn monthly(&self) -> Option<Vec<f64>> {
        self.monthly_kwh.clone().or_else(|| {
            let hours = self.hourly_kwh.as_ref().filter(|hours| hours.len() == HOURS)?;
            let mut months = vec![0.0; 12];
            for (hour, value) in hours.iter().enumerate() {
                months[solarcraft_engine::calendar::local_time(hour as u32).month as usize - 1] += value;
            }
            Some(months)
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
struct Reference {
    source_name: String,
    sha256: String,
    format: u32,
    system_type: String,
    weather_member: String,
    weather_diffuse: String,
    load_source: Option<String>,
    load_annual_kwh: Option<f64>,
    installed_modules: u32,
    inverters: usize,
    #[serde(default)]
    tracking_arrays: usize,
    #[serde(default)]
    archived_shade_arrays: usize,
    #[serde(default)]
    nonlinear_shade_arrays: usize,
    #[serde(default)]
    archived_scene_fields: usize,
    #[serde(default)]
    photoplan_arrays: usize,
    #[serde(default)]
    dc_hybrid: bool,
    /// Summaries of saved PhotoPlan result files per module area (geometry only).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    photoplan_results: Vec<photoplan_result::PhotoPlanSummary>,
    target_kwp: f64,
    initial_inputs_hash: String,
    warnings: Vec<String>,
    channels: BTreeMap<String, Channel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    heat_pump_switching: Option<thermal::ArchivedSwitching>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    weather_check: Option<WeatherCheck>,
}

/// Agreement between the archived run's monthly horizontal irradiation and the
/// weather file embedded in the same archive. Some archives keep results from a
/// run with other weather data; their reference does not describe this weather.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct WeatherCheck {
    archived_ghi_kwh_m2: Vec<f64>,
    embedded_ghi_kwh_m2: Vec<f64>,
    max_month_deviation_pct: f64,
    annual_deviation_pct: f64,
    consistent: bool,
}

/// Largest tolerated monthly deviation (months above 5 kWh/m²) before the
/// archived results count as computed from other weather data.
const WEATHER_MONTH_TOLERANCE_PCT: f64 = 3.0;

fn weather_check(archived: [f64; 12], weather: &Weather) -> Option<WeatherCheck> {
    if weather.hours.len() != HOURS { return None; }
    let mut embedded = vec![0.0; 12];
    for (hour, row) in weather.hours.iter().enumerate() {
        if row.ghi.is_finite() {
            embedded[solarcraft_engine::calendar::local_time(hour as u32).month as usize - 1] += row.ghi.max(0.0) / 1000.0;
        }
    }
    let deviation = |ours: f64, saved: f64| (ours - saved) / saved * 100.0;
    let max_month = archived.iter().zip(&embedded).filter(|(saved, _)| **saved > 5.0)
        .map(|(&saved, &ours)| deviation(ours, saved).abs()).fold(0.0, f64::max);
    let total: f64 = archived.iter().sum();
    if total <= 0.0 { return None; }
    let annual = deviation(embedded.iter().sum(), total);
    Some(WeatherCheck { archived_ghi_kwh_m2: archived.to_vec(), embedded_ghi_kwh_m2: embedded,
        max_month_deviation_pct: max_month, annual_deviation_pct: annual,
        consistent: max_month <= WEATHER_MONTH_TOLERANCE_PCT })
}

/// Monthly horizontal irradiation of the archived run in kWh/m².
fn read_saved_ghi(bytes: &[u8]) -> Option<[f64; 12]> {
    let document = document(bytes, "SimResults.xml").ok()?;
    let nodes: Vec<_> = document.descendants().filter(|n| n.has_tag_name("EinstrahlungHor")).collect();
    let [node] = nodes.as_slice() else { return None };
    let values: Vec<f64> = children(*node, "MonthlyValues").filter_map(|m| number::<f64>(m, &["value"]))
        .filter(|v| v.is_finite() && *v >= 0.0).map(|joules| joules / WS_PER_KWH).collect();
    values.try_into().ok()
}

struct Imported {
    project: Project,
    weather: Vec<u8>,
    load: Option<Vec<u8>>,
    consumer_blobs: Vec<Vec<u8>>,
    photo_blobs: Vec<archived_photo::PhotoBlob>,
    reference: Reference,
}

pub fn import(source: &Path, destination: Option<&Path>) -> Result<Value> {
    let imported = read(source)?;
    if let Some(path) = destination {
        if path.extension().and_then(|value| value.to_str()).is_none_or(|value| !value.eq_ignore_ascii_case("solarcraft")) {
            return Err(e("PVSOL_IMPORT", "Save the imported copy with a .solarcraft extension."));
        }
        let reference = encode(&imported.reference)?;
        let mut blobs = vec![
            InitialBlob { kind: "weather", media_type: "application/vnd.solarcraft.weather+json", data: &imported.weather },
            InitialBlob { kind: REFERENCE_KIND, media_type: "application/json", data: &reference },
        ];
        if let Some(load) = &imported.load {
            blobs.push(InitialBlob { kind: "load_series", media_type: "application/json", data: load });
        }
        blobs.extend(imported.consumer_blobs.iter().map(|data| InitialBlob {
            kind: "load_series", media_type: "application/json", data,
        }));
        blobs.extend(imported.photo_blobs.iter().map(|photo| InitialBlob {
            kind: photo.kind, media_type: photo.media_type, data: &photo.bytes,
        }));
        Store::create_with_blobs(path, &imported.project, "import PV*SOL project", &blobs)
            .map_err(|error| e("PROJECT_CREATE", error))?;
    }
    Ok(json!({"file": destination, "reference": overview(&imported.reference), "issues": crate::validate(&imported.project)}))
}

pub fn compare(path: &Path) -> Result<Value> {
    let (store, project) = crate::open(path)?;
    let Some((_, bytes)) = store.latest_blob(REFERENCE_KIND).map_err(|error| e("PROJECT_LOAD", error))? else {
        return Ok(json!({"reference":null,"comparison":null}));
    };
    let saved: Reference = serde_json::from_slice(&bytes).map_err(|error| e("PVSOL_REFERENCE", error))?;
    let Some(run) = crate::current_results(&store, &project)? else {
        return Ok(json!({"reference": overview(&saved), "comparison": null}));
    };
    // The hybrid meter includes storage delivery through the shared inverter.
    // Old SolarCraft runs have only the dispatch balance and PV-only series.
    let f = &run.flows;
    let mut seen_hours = [false; HOURS];
    let comparable_clock = run.local_hour.len() == HOURS && run.local_hour.iter().all(|&hour| {
        seen_hours.get_mut(hour as usize).is_some_and(|seen| !std::mem::replace(seen, true))
    });
    let hybrid_output = saved.dc_hybrid
        && project.storage_banks().any(|storage| matches!(storage.coupling, Coupling::DcHybrid { .. }));
    let has_hybrid_meter = hybrid_output && f.inverter_ac_net.len() == HOURS && run.local_hour.len() == HOURS;
    let legacy_hybrid = hybrid_output && !has_hybrid_meter && run.local_hour.len() == HOURS
        && [&f.pv_to_load, &f.battery_to_load, &f.export, &f.curtailed, &f.ev_to_grid].iter().all(|v| v.len() == HOURS);
    let delivered: Vec<f32> = if legacy_hybrid {
        (0..HOURS).map(|k| f.pv_to_load[k] + f.battery_to_load[k] + f.export[k] - f.ev_to_grid[k] + f.curtailed[k]).collect()
    } else { vec![] };
    let meter_months = |hours: &[f32]| {
        let mut m = vec![0.0; 12];
        for (&wh, &hour) in hours.iter().zip(&run.local_hour) {
            m[solarcraft_engine::calendar::local_time(hour).month as usize - 1] += f64::from(wh) / 1000.0;
        }
        m
    };
    let (ac_hours, ac_months, ac_basis) = if has_hybrid_meter {
        (&f.inverter_ac_net, meter_months(&f.inverter_ac_net), "PV and battery delivered by the shared inverter, net of standby and grid charging")
    } else if legacy_hybrid {
        (&delivered, meter_months(&delivered), "PV and battery delivered to the AC side (older run, estimated from load, grid and curtailment)")
    } else {
        (&run.hourly.ac_w, run.monthly.iter().map(|m| m.ac_kwh).collect::<Vec<_>>(), "inverter AC output")
    };
    let dc_basis = if run.energy_ledger.iter().any(|stage| stage.key == "mppt_adaptation") {
        "PV DC at the inverter input after MPP adaptation"
    } else { "PV DC at the inverter input before MPP adaptation" };
    let mut comparable = vec![(AC, ac_hours, ac_months, ac_basis),
        (DC, &run.hourly.dc_w, run.monthly.iter().map(|m| m.dc_kwh).collect::<Vec<_>>(), dc_basis)];
    if f.inverter_ac_gross.len() == HOURS && run.local_hour.len() == HOURS {
        comparable.push((AC_GROSS, &f.inverter_ac_gross, meter_months(&f.inverter_ac_gross),
            "Positive PV inverter AC output before the grid feed-in limiter, including DC-linked battery output"));
    }
    let mut comparison = Map::new();
    for (name, hours, months, basis) in comparable {
        let Some(channel) = saved.channels.get(name) else { continue; };
        let annual = months.iter().sum::<f64>();
        let reference_annual = channel.annual();
        let delta = reference_annual.map(|value| annual - value);
        let monthly = channel.monthly().map(|reference| months.iter().zip(reference).enumerate()
            .map(|(month, (actual, saved))| json!({"month":month + 1,"solarcraft_kwh":actual,"pvsol_kwh":saved,"delta_kwh":actual - saved}))
            .collect::<Vec<_>>());
        let hourly = channel.hourly_kwh.as_ref().filter(|rows| comparable_clock && rows.len() == HOURS && hours.len() == HOURS).map(|rows| {
            let differences = hours.iter().zip(&run.local_hour)
                .map(|(&actual, &hour)| f64::from(actual) / 1000.0 - rows[hour as usize]);
            let mae = differences.clone().map(f64::abs).sum::<f64>() / HOURS as f64;
            let rmse = (differences.map(|delta| delta * delta).sum::<f64>() / HOURS as f64).sqrt();
            json!({"rows":HOURS,"mae_kwh":mae,"rmse_kwh":rmse,"source":channel.hourly_source,
                "alignment":"ordered local standard-time hour from January 1"})
        });
        comparison.insert(name.into(), json!({"solarcraft_kwh": annual, "pvsol_kwh": reference_annual, "solarcraft_basis": basis,
            "delta_kwh":delta, "delta_pct":delta.zip(reference_annual.filter(|v| v.abs() > 1e-9)).map(|(d, v)| d / v * 100.0),
            "monthly":monthly, "hourly":hourly}));
    }
    thermal::compare_reference(&project, &run, &saved.channels, &mut comparison);
    Ok(json!({"reference":overview(&saved),"input_hash":run.manifest.inputs_hash,
        "imported_input_hash_matches": saved.initial_inputs_hash == run.manifest.inputs_hash,
        "reference_weather_consistent": saved.weather_check.as_ref().map(|check| check.consistent),
        "comparison":comparison}))
}

fn overview(reference: &Reference) -> Value {
    let channels: Map<_, _> = reference.channels.iter().map(|(key, channel)| (key.clone(),
        json!({"annual_kwh":channel.annual(),"monthly_kwh":channel.monthly(),
            "monthly_source":if channel.monthly_kwh.is_some() { Some("SimResults.xml") } else { channel.hourly_source.as_deref() },
            "hourly_rows":channel.hourly_kwh.as_ref().map_or(0, Vec::len), "hourly_source":channel.hourly_source}))).collect();
    json!({"source_name":reference.source_name,"sha256":reference.sha256,"format":reference.format,
        "system_type":reference.system_type,"weather_member":reference.weather_member,"weather_diffuse":reference.weather_diffuse,
        "load_source":reference.load_source,"load_annual_kwh":reference.load_annual_kwh,
        "installed_modules":reference.installed_modules,"inverters":reference.inverters,"target_kwp":reference.target_kwp,
        "tracking_arrays": reference.tracking_arrays, "archived_shade_arrays": reference.archived_shade_arrays,
        "photoplan_arrays": reference.photoplan_arrays, "nonlinear_shade_arrays": reference.nonlinear_shade_arrays,
        "archived_scene_fields": reference.archived_scene_fields,
        "warnings":reference.warnings,"channels":channels,"heat_pump_switching":reference.heat_pump_switching,
        "weather_check":reference.weather_check,"photoplan_results":reference.photoplan_results})
}

fn read(source: &Path) -> Result<Imported> {
    let bad = |message| e("PVSOL_IMPORT", message);
    let source_name = source.file_name().and_then(|v| v.to_str()).unwrap_or("PV*SOL project");
    let raw = read_limited(File::open(source).map_err(|error| e("PVSOL_IMPORT", error))?, MAX_ARCHIVE)?;
    let sha = sha256_hex(&raw);
    let mut archive = ZipArchive::new(Cursor::new(raw)).map_err(|error| e("PVSOL_IMPORT", error))?;
    if archive.len() > 4096 { return Err(bad("The archive has too many members.")); }
    let project_xml = member(&mut archive, "Project.xml", 24 * 1024 * 1024)?
        .ok_or_else(|| bad("Missing Project.xml."))?;
    let doc = document(&project_xml, "Project.xml")?;
    let root = doc.root_element();
    if !root.has_tag_name("PVData") { return Err(bad("Project.xml has no PVData root.")); }
    let format = number::<f64>(root, &["Versionsnummer"]).filter(|v| matches!(*v, 15.0 | 20.0 | 23.0 | 24.0))
        .map(|v| v as u32).ok_or_else(|| bad("Only observed project formats 15, 20, 23 and 24 are supported."))?;
    let system = value(root, &["AnlagenTyp", "SystemType"]).map(|v| v.strip_prefix("EnergySoftware.PVSOL.").unwrap_or(v))
        .filter(|v| v.starts_with("OnGrid") || matches!(*v, "OffGridPV" | "OffGridPVWithBackUp"))
        .ok_or_else(|| bad("This importer supports on-grid PV and the observed legacy island designs."))?;
    let island = system.starts_with("OffGrid");
    let db = member(&mut archive, "DB.json", 16 * 1024 * 1024)?.ok_or_else(|| bad("An embedded DB.json is required."))?;
    let db: Value = serde_json::from_slice(strip_bom(&db)).map_err(|error| e("PVSOL_IMPORT", error))?;
    let mut warnings = vec![
        "The imported copy replays the editable PV design. EV workflows, financial settings, and unsupported layout assets require separate migration.".into(),
        "SolarCraft uses one-hour intervals on a reference non-leap standard-time calendar. Module temperature and electrical models may differ from the archived run.".into(),
    ];
    let sim_xml = member(&mut archive, "SimResults.xml", 24 * 1024 * 1024)?;
    let (mut saved, monthly_rear, has_current_model) = sim_xml.as_deref()
        .map(|bytes| read_saved_xml(bytes, system == "OnGridPVWithThermal")).transpose()?.unwrap_or_default();
    let saved_temperatures = sim_xml.as_deref().and_then(read_saved_temperatures);
    let saved_ghi = sim_xml.as_deref().and_then(read_saved_ghi);
    let (core, diffuse, rear) = match member(&mut archive, "core.results.3600", 80 * 1024 * 1024)? {
        Some(bytes) => read_core(&bytes)?,
        None => (BTreeMap::new(), None, None),
    };
    for (name, hours) in core {
        let channel = saved.entry(name).or_default();
        channel.hourly_kwh = Some(hours);
        channel.hourly_source = Some("core.results.3600".into());
    }
    let economy = member(&mut archive, "OecForeCast.json", 32 * 1024 * 1024)?
        .map(|bytes| serde_json::from_slice::<Value>(strip_bom(&bytes)).map_err(|error| e("PVSOL_IMPORT", error)))
        .transpose()?;
    let ledger = economy.as_ref().and_then(|v| v.pointer("/BilanzierungsModel/Data"));
    let hourly = |name: &str| ledger.and_then(|value| value.get(name)).and_then(|v| v.as_array())
        .filter(|rows| rows.len() == HOURS).and_then(|rows| rows.iter().map(|v| v.as_f64().filter(|x| x.is_finite())
            .map(|ws| ws / WS_PER_KWH)).collect::<Option<Vec<_>>>());
    if let Some(hours) = hourly("PvErzeugungHourly").filter(|rows| rows.iter().sum::<f64>() > 0.0) {
        let channel = saved.entry(AC.into()).or_default();
        if channel.hourly_kwh.is_none() {
            channel.hourly_kwh = Some(hours);
            channel.hourly_source = Some("OecForeCast.json / PvErzeugungHourly".into());
        }
    }
    let heat_pump_switching = if system == "OnGridPVWithThermal" {
        thermal::read_hourly_reference(hourly("HeatPumpElectricalConsumption"), hourly("PvErzeugungHourly").as_deref(),
            hourly("PowerConsumptionHourly").as_deref(), &mut saved)
    } else { None };
    for (name, channel) in &saved {
        if let Some((annual, hours)) = channel.annual_kwh.zip(channel.hourly_kwh.as_ref()) {
            let sum = hours.iter().sum::<f64>();
            if (annual - sum).abs() > 0.02_f64.max(annual.abs() * 1e-6) {
                warnings.push(format!("The saved annual {name} and sum of its hourly channel differ by {:.3} kWh.", sum - annual));
            }
        }
    }

    let name_from_project = value(root, &["Meteo", "MeteoFile"]).and_then(|s| s.rsplit(['\\', '/']).next());
    let names: Vec<_> = archive.file_names().collect::<std::result::Result<_, _>>()
        .map_err(|error| e("PVSOL_IMPORT", error))?;
    let candidates: Vec<_> = names.into_iter().filter(|s| !s.contains(['/', '\\']) && s.to_ascii_lowercase().ends_with(".wbv"))
        .map(|s| s.into_owned()).collect();
    let weather_member = if let Some(name) = name_from_project.and_then(|name| candidates.iter().find(|s| s.eq_ignore_ascii_case(name))) {
        name.clone()
    } else if let [only] = candidates.as_slice() {
        only.clone()
    } else { return Err(bad("Select a project with one identifiable embedded WBV weather file.")); };
    let wbv = member(&mut archive, &weather_member, 256 * 1024)?.ok_or_else(|| bad("The embedded WBV member is missing."))?;
    let spectral = number::<f64>(root, &["Meteo", "VerlusteDurchSpektrumsAbweichung"]).unwrap_or(0.0);
    let spectral = if (0.0..0.5).contains(&spectral) { spectral } else {
        warnings.push("The source spectral correction is outside the supported range.".into());
        0.0
    };
    let tracking = path_node(root, &["PVModule"]).into_iter().flat_map(|node| children(node, "Modulfelder"))
        .any(|field| number::<u32>(field, &["PVTracking", "KindOfTracking"]).is_some_and(|mode| (1..=4).contains(&mode)));
    let legacy_replay = (tracking || format <= 20) && !has_current_model
        && saved.get(AC).and_then(|channel| channel.hourly_source.as_deref()) == Some("OecForeCast.json / PvErzeugungHourly");
    let mut diffuse_model = diffuse::Model::for_saved(value(root, &["Meteo", "DiffuseModelType"]), legacy_replay);
    if value(root, &["Meteo", "IsIrradianceInOneMinuteResolution"])
        .is_some_and(|v| v.eq_ignore_ascii_case("false") || v == "0") {
        diffuse_model = diffuse_model.hourly_hofmann();
    }
    let midpoint_default = tracking || system == "OnGridPVWithThermal";
    let (weather, timezone, weather_diffuse) = read_weather(&wbv, &weather_member, diffuse.as_deref(), spectral, diffuse_model, midpoint_default)?;
    warnings.push(match weather_diffuse.as_str() {
        "saved_hourly_diffuse" => "The diffuse input is the saved hourly series with the reference spectral factor removed.",
        "reindl_reduced_from_wbv_global" => "SolarCraft reconstructs the archived reduced Reindl irradiance split from WBV global irradiance.",
        "reindl_reduced_legacy_from_wbv_global" => "The saved generation ledger lacks a current simulation marker. SolarCraft uses the legacy reduced Reindl split based on extraterrestrial horizontal irradiance.",
        "hofmann_hourly_base_from_wbv_global" => "SolarCraft uses the hourly Hofmann base irradiance split with neutral climatology factors.",
        "erbs_fallback_for_hofmann" => "The archived Hofmann irradiance split is unavailable and SolarCraft estimates it with Erbs.",
        _ => "WBV supplies global irradiance only. SolarCraft estimates diffuse and direct irradiance with Erbs.",
    }.into());
    let title = value(root, &["ProjektdatenV1", "Projekttitel"]).filter(|v| !v.is_empty())
        .unwrap_or_else(|| source_name.trim_end_matches(".pvprj"));
    let mut project = Project::new(&format!("pvsol-{}", &sha[..20]), title, weather.latitude, weather.longitude);
    project.mode = DesignMode::Detailed;
    project.simulation.spectral_loss_fraction = (spectral > 0.0).then_some(spectral);
    if let Some(limits) = path_node(root, &["Wechselrichter", "Verschaltungsgrenzen"]) {
        if !flag(limits, &["NEC_Temperatures"]) && number::<f64>(limits, &["GLeerU"]) == Some(1000.0) {
            project.simulation.cold_voltage_temperature_c = number::<f64>(limits, &["TLeerU"])
                .filter(|t| (-100.0..=25.0).contains(t));
        }
    }
    if let Some(temperature) = project.simulation.cold_voltage_temperature_c {
        warnings.push(format!("The cold string voltage check uses the archived {temperature} °C test point and the module datasheet coefficient at 1000 W/m²."));
    }
    project.site.name = Field::user(weather_member.trim_end_matches(".wbv").to_owned());
    project.site.elevation = Field::user(weather.elevation);
    project.site.utc_offset_h = Some(Field::user(timezone));
    project.simulation.transposition = Field::user(match value(root, &["Meteo", "TranspositionModelType"]) {
        Some("HayDavies") => TranspositionModel::HayDavies, Some("Isotropic") => TranspositionModel::Isotropic,
        Some("Klucher") => TranspositionModel::Klucher, Some("Reindl") => TranspositionModel::Reindl,
        Some("Perez") => TranspositionModel::Perez,
        _ => { warnings.push("The source transposition model has no verified binding; using SolarCraft Perez.".into()); TranspositionModel::Perez }
    });
    let legacy_module_inputs = weather_diffuse == diffuse::Model::ReindlReducedLegacy.source();
    let (installed_modules, target_kwp) = electrical(&mut project, root, &db, &sha, legacy_module_inputs, &mut warnings)?;
    for index in 0..64 {
        let Some(bytes) = member(&mut archive, &format!("Roof{index}.xml"), 16 * 1024 * 1024)? else { continue };
        if let Some(rack) = read_flat_roof_rack(&bytes) { apply_flat_roof_rack(&mut project, &rack, &mut warnings); }
    }
    if project.library.modules.iter().any(|module| module.iam.is_some()) {
        warnings.push("Incidence angle losses use each module's saved modifier at 50° through the ASHRAE model.".into());
    }
    if project.arrays.iter().any(|array| array.archived_module_mounting.is_some()) {
        warnings.push("Module temperature uses the archived mounting, thermal mass and pre-soiling irradiance on hourly steps.".into());
    }
    // PV*SOL simulates modules flagged for standard part-load operation with its two-diode
    // model (when the fit accepts them) and the others with its one-diode model.
    let standard_part_load = |m: &solarcraft_model::equipment::ModuleSpec| m.unverified.get("standardPartLoadOperation").and_then(serde_json::Value::as_bool) == Some(true);
    if !project.library.modules.is_empty() && project.library.modules.iter().all(|m| standard_part_load(m) && m.declared_cells() > 10) {
        project.simulation.pv_model = solarcraft_model::PvModel::TwoDiodePvsol;
        warnings.push("Modules with standard part-load operation use the two-diode model with PV*SOL's preferred parameter fit.".into());
    } else if !project.library.modules.is_empty() && project.library.modules.iter().all(|m| !standard_part_load(m) && m.empirical().is_some()) {
        project.simulation.pv_model = solarcraft_model::PvModel::PvsolEmpirical;
        warnings.push("Modules with a datasheet part-load point use PV*SOL's empirical part-load model.".into());
    }
    // Non-storage designs can still contain a populated BatSys template.
    let has_ev = system.starts_with("OnGridPVWithEMobility");
    if system.starts_with("OnGridPVWithBatteries") || system.starts_with("OnGridPVWithEMobilityAndBatteries") {
        if let Err(error) = grid_storage::apply(&mut project, root, &db, &sha, &mut warnings) {
            warnings.push(format!("The saved battery system could not be imported: {}", error.message));
        }
    }
    apply_field_settings(&mut project, root, &mut warnings);
    let archived_shade_arrays = archived_shade::apply(&mut project, root, &mut archive, &mut warnings)?;
    let archived_scene_fields = archived_scene::apply(&mut project, root, &mut archive, &mut warnings);
    project.use_archived_scene_shading = project.scene.is_some() && archived_shade_arrays > 0;
    let photo_blobs = import_photos(&mut project, root, &mut archive, &mut warnings);
    let photoplan_results = read_photoplan_results(&project, root, &mut archive, &mut warnings);
    if archived_scene_fields == 0 && (system.contains("3d") || system.contains("3D")) {
        warnings.push("3D fields retain angle and wired counts. This archive has no supported editable field geometry.".into());
    }
    project.grid.phases = number(root, &["ACNetz", "PhasenAnzahl"]).filter(|v| matches!(*v, 1 | 3)).unwrap_or(1);
    let minimum_bus_voltage = if island { 1.0 } else { 30.0 };
    if let Some(volts) = number::<f64>(root, &["ACNetz", "NetzSpannung"]).filter(|v| (minimum_bus_voltage..=500.0).contains(v)) {
        project.grid.voltage_v = volts;
    }
    archived_cables::apply(&mut project, root, &mut warnings);
    project.grid.feed_in = if system.starts_with("OnGridPVAdvanced") || system.starts_with("OnGridPremium") { FeedIn::Full } else { FeedIn::Surplus };
    if flag(root, &["ACNetz", "IstProzentualeAbregelung"]) {
        if flag(root, &["ACNetz", "AbregelungAmWR"]) {
            warnings.push("The source specifies inverter-side power limiting, which is not imported.".into());
        } else if flag(root, &["ACNetz", "IsClippingRelativeToInstalledDCPower"]) {
            let fraction = number::<f64>(root, &["ACNetz", "ProzentualeAbregelung"]).filter(|v| (0.0..=1.0).contains(v))
                .ok_or_else(|| e("PVSOL_IMPORT", "Invalid saved export limit."))?;
            project.grid.export_limit_kw = Some(target_kwp * fraction);
        } else {
            // In absolute mode the same field holds the limit in units of 100 kW (0.025 → 2.5 kW,
            // as the project report prints it).
            let limit = number::<f64>(root, &["ACNetz", "ProzentualeAbregelung"]).filter(|v| (0.0..=100.0).contains(v))
                .ok_or_else(|| e("PVSOL_IMPORT", "Invalid saved export limit."))?;
            project.grid.export_limit_kw = Some(limit * 100.0);
            warnings.push(format!("The absolute feed-in limit is read as {:.2} kW; check it against the source report.", limit * 100.0));
        }
    }
    if flag(root, &["ACNetz", "IsGesamtverlust"]) {
        if let Some(fraction) = number::<f64>(root, &["ACNetz", "Gesamtverlust"]).filter(|v| (0.0..=0.25).contains(v)) {
            project.losses.ac_wiring_pct = Field::user(fraction * 100.0);
        }
    }
    if island {
        let bytes = member(&mut archive, "OffGrid.xml", 4 * 1024 * 1024)?
            .ok_or_else(|| bad("The legacy island design has no OffGrid.xml."))?;
        island::apply(&mut project, &bytes, &db, &sha, system == "OffGridPVWithBackUp", &mut warnings)?;
    }
    let mut load = None;
    let consumer_blobs = if island { vec![] } else { consumer_profiles::split(&mut project, root, &mut warnings)? };
    let profile = if consumer_blobs.is_empty() { read_project_load(root)?.map(|(values, minutes)| (values, minutes, "PV*SOL project base load"))
        .or_else(|| hourly("PowerConsumptionHourly").filter(|rows| rows.iter().all(|v| *v >= 0.0) && rows.iter().any(|v| *v > 0.0))
            .map(|values| (values, 60, "PV*SOL saved base-load ledger"))) } else { None };
    let profile = match profile {
        None if island => island::load(root, &mut warnings)?.map(|values| (values, 60, "PV*SOL island demand reconstruction")),
        other => other,
    };
    let mut load_source = profile.as_ref().map(|(_, _, label)| (*label).to_owned());
    let mut load_annual_kwh = profile.as_ref().map(|(values, _, _)| values.iter().sum());
    if !consumer_blobs.is_empty() {
        load_source = Some("PV*SOL independent consumer profiles".into());
        load_annual_kwh = Some(project.consumer_loads.iter().map(|load| load.annual_kwh).sum());
    }
    if let Some((values, minutes, label)) = profile {
        let data = encode(&values)?;
        project.loads.profile = LoadProfile::Series { blob: sha256_hex(&data), name: label.into(),
            step_minutes: minutes, values: values.len(), local_year: None };
        project.loads.annual_kwh = values.iter().sum();
        load = Some(data);
    } else if island {
        use solarcraft_model::plant::SyntheticProfile;
        if let Some(kwh) = number::<f64>(root, &["Verbrauch", "Gesamtverbrauch"]).filter(|x| (0.0..=1e12).contains(x)) {
            project.loads.profile = LoadProfile::Synthetic { profile: SyntheticProfile::Flat };
            project.loads.annual_kwh = kwh;
            load_source = Some("PV*SOL declared annual demand with SolarCraft flat profile".into());
            load_annual_kwh = Some(kwh);
            warnings.push("The island demand schedule could not be reconstructed. The declared annual consumption is spread evenly across the year.".into());
        } else {
            warnings.push("No usable island demand was found in the archive.".into());
        }
    }
    let bytes = encode(&weather)?;
    let weather_hash = sha256_hex(&bytes);
    if let [array] = project.arrays.as_mut_slice() {
        let bifacial = project.library.module(&array.module_id.value).and_then(|m| m.bifaciality).is_some();
        if let Some(shade) = array.archived_shading.as_mut().filter(|_| bifacial) {
            let estimated_hourly = rear.is_none();
            let profile = rear.or_else(|| distribute_monthly_rear(monthly_rear?, &weather.hours));
            if let Some(w_m2) = profile {
                let rear = solarcraft_model::archived_shading::RearIrradiance {
                    weather_hash: weather_hash.clone(), w_m2, estimated_hourly, albedo: Some(project.site.albedo.value),
                };
                if rear.valid() {
                    warnings.push(if estimated_hourly {
                        "Saved monthly rear irradiance is distributed over the original weather's daylight irradiance. Hourly rear readings are estimated."
                    } else {
                        "Saved hourly rear irradiance is used with the module's bifacial coefficient and original weather."
                    }.into());
                    shade.rear = Some(rear);
                }
            }
        }
    }
    if project.arrays.iter().any(|array| array.bifacial_rows.is_some()
        && array.archived_shading.as_ref().is_none_or(|shade| shade.rear.is_none())) {
        warnings.push("Bifacial arrays with saved row geometry can estimate rear irradiance when a saved rear profile is unavailable.".into());
    }
    let weather_check = saved_ghi.and_then(|archived| weather_check(archived, &weather));
    if let Some(check) = weather_check.as_ref().filter(|check| !check.consistent) {
        warnings.push(format!("The archived results come from a run with other weather data: monthly horizontal irradiation differs from the embedded weather file by up to {:.0} %. Compare yields with this reference as indicative only.", check.max_month_deviation_pct));
    }
    project.weather = Some(solarcraft_model::WeatherRef { hash: weather_hash.clone(), provider: weather.provenance.provider.clone(),
        summary: format!("{weather_member} · {HOURS} hours") });
    derive::derive(&mut project);
    let calibrated = saved_temperatures.filter(|_| !legacy_module_inputs)
        .is_some_and(|temperatures| calibrate_module_temperature(&mut project, &weather, &weather_hash, temperatures, &mut warnings));
    if !calibrated { default_roof_temperature(&mut project, &mut warnings); }
    if system == "OnGridPVWithThermal" {
        if let Err(error) = thermal::apply(&mut project, root, &weather, &mut warnings) {
            warnings.push(format!("The saved thermal system could not be imported: {}", error.message));
        } else {
            thermal::add_pv_surplus_variant(&mut project, &saved, &mut warnings);
        }
    }
    tariff::apply(&mut project, root, economy.as_ref(), &db, &sha, target_kwp, &mut warnings);
    if has_ev {
        ev::apply(&mut project, root, &db, &mut warnings);
        if project.fleet.is_some() && project.grid.feed_in == FeedIn::Surplus
            && (!matches!(project.loads.profile, LoadProfile::None) || !project.consumer_loads.is_empty()) {
            use solarcraft_model::workflow::SystemType;
            project.workflow.system = if project.storage.is_some() { SystemType::GridEvBattery } else { SystemType::GridEv };
        }
    }
    let reference = Reference { source_name: source_name.to_owned(), sha256: sha, format, system_type: system.to_owned(),
        weather_member, weather_diffuse, load_source, load_annual_kwh, installed_modules,
        inverters: project.electrical.inverters.len(), target_kwp,
        tracking_arrays: project.arrays.iter().filter(|a| a.tracking.is_some()).count(),
        nonlinear_shade_arrays: project.arrays.iter()
            .filter(|a| a.archived_shading.as_ref().is_some_and(|s| s.strings.is_some())).count(),
        archived_scene_fields,
        archived_shade_arrays, photoplan_arrays: project.roof_photos.len(),
        photoplan_results,
        dc_hybrid: project.storage_banks().any(|storage| matches!(storage.coupling, Coupling::DcHybrid { .. }))
            && !island,
        initial_inputs_hash: solarcraft_engine::inputs_hash(&project, &weather_hash),
        warnings, channels: saved, heat_pump_switching, weather_check };
    Ok(Imported { project, weather: bytes, load, consumer_blobs, photo_blobs, reference })
}

fn import_photos(project: &mut Project, root: Node<'_, '_>, archive: &mut ZipArchive<Cursor<Vec<u8>>>,
                 warnings: &mut Vec<String>) -> Vec<archived_photo::PhotoBlob> {
    let wired = derive::modules_by_array(&project.electrical);
    let fields = path_node(root, &["PVModule"]).into_iter().flat_map(|p| children(p, "Modulfelder"));
    let mut blobs = vec![];
    for (area, array) in fields.zip(&mut project.arrays).filter(|(area, _)| flag(*area, &["HasPhotoPlan"])) {
        let Some(module) = project.library.module(&array.module_id.value) else { continue; };
        match archived_photo::import(archive, area, array, module) {
            Ok(Some((photo, assets))) => {
                if array.roof.as_ref().is_none_or(|roof| roof.modules.len() < wired.get(&array.id).copied().unwrap_or(0) as usize) {
                    array.roof = None;
                    warnings.push(format!("PhotoPlan for {} has fewer saved placements than wired modules.", array.name.value));
                } else {
                    project.roof_photos.push(photo);
                    blobs.extend(assets);
                }
            }
            Ok(None) => {}
            Err(error) => warnings.push(format!("PhotoPlan for {} was omitted. {}", array.name.value, error.message)),
        }
    }
    if !project.roof_photos.is_empty() {
        warnings.push(format!("Recovered calibration, source images and placed modules for {} PhotoPlan areas.", project.roof_photos.len()));
    }
    blobs
}

/// Reads the saved PhotoPlan result XML of every module area that has one. The photo and
/// the `.fpl` calibration are not parsed here.
fn read_photoplan_results(project: &Project, root: Node<'_, '_>, archive: &mut ZipArchive<Cursor<Vec<u8>>>,
                          warnings: &mut Vec<String>) -> Vec<photoplan_result::PhotoPlanSummary> {
    const MAX_FILES_PER_AREA: usize = 8;
    let fields = path_node(root, &["PVModule"]).into_iter().flat_map(|p| children(p, "Modulfelder"));
    let mut summaries = vec![];
    for (area, array) in fields.zip(&project.arrays).filter(|(area, _)| flag(*area, &["HasPhotoPlan"])) {
        let Some(id) = value(area, &["ModulfeldID"]) else { continue; };
        let prefix = format!("Photoplan/{id}/");
        let mut names: Vec<String> = archive.file_names().filter_map(|n| n.ok())
            .filter(|n| { let p = archive_path(n); p.strip_prefix(&prefix)
                .is_some_and(|rest| !rest.contains('/') && rest.to_ascii_lowercase().ends_with(".xml")) })
            .map(|n| archive_path(&n).into_owned()).collect();
        names.sort();
        let name = &array.name.value;
        let mut results = vec![];
        for entry in names.iter().take(MAX_FILES_PER_AREA) {
            match member(archive, entry, 4 * 1024 * 1024) {
                Ok(Some(bytes)) => match photoplan_result::parse(&bytes) {
                    Ok(result) => results.push(result),
                    Err(reason) => warnings.push(format!("PhotoPlan result for {name} was not read. {reason}")),
                },
                Ok(None) => {}
                Err(error) => warnings.push(format!("PhotoPlan result for {name} was not read. {}", error.message)),
            }
        }
        if names.len() > MAX_FILES_PER_AREA {
            warnings.push(format!("PhotoPlan result for {name}: only the first {MAX_FILES_PER_AREA} result files were read."));
        }
        if results.is_empty() { continue; }
        let summary = photoplan_result::summarize(name, &results);
        warnings.extend(photoplan_result::cross_check(&summary, number::<u32>(area, &["Modulanzahl"]),
            number::<f64>(area, &["Modulneigung"])));
        summaries.push(summary);
    }
    if !summaries.is_empty() {
        warnings.push("PhotoPlan result geometry (planes, PV polygons, module positions) is summarised for review. The .fpl document itself is not parsed.".into());
    }
    summaries
}

fn equipment_record<'a>(db: &'a Value, family: &str, keys: &[&str], id: Option<&str>, version: Option<i64>, sha: &str)
    -> Result<(&'a Value, CatalogRef)> {
    let (id, version) = id.zip(version).filter(|(id, version)| !id.is_empty() && id.len() <= 80 && *version >= 0)
        .ok_or_else(|| e("PVSOL_IMPORT", format!("Missing embedded {family} ID or revision.")))?;
    let matched = keys.iter().find_map(|key| {
        db.get(key)?.as_array()?.iter().find(|r| {
            r.get("ID").or_else(|| r.get("Id")).and_then(Value::as_str).is_some_and(|x| x.eq_ignore_ascii_case(id))
                && r.get("Version").and_then(Value::as_i64) == Some(version)
        }).map(|record| (*key, record))
    });
    let (dataset, record) = matched.ok_or_else(|| e("PVSOL_IMPORT", format!("Embedded {family} {id}@{version} is missing.")))?;
    Ok((record, CatalogRef { family: family.to_owned(), id: id.to_owned(), version,
        source_sha256: sha.to_owned(), dataset: dataset.to_owned() }))
}

fn equipment(db: &Value, family: &str, keys: &[&str], id: Option<&str>, version: Option<i64>, sha: &str) -> Result<Value> {
    let (record, reference) = equipment_record(db, family, keys, id, version, sha)?;
    // Archive fields use Pascal and acronym casing. Map only the existing catalog
    // normalizer's supported fields, and keep online JSON's case-sensitive path.
    let common = "id version name description cellCount openCircuitVoltage isHalfCellModule cellType height width shortCircuitCurrent mpP_Voltage mpP_Current currentCoefficient voltageCoefficient outputpowerCoefficient specifiedOutputPower maxSysVoltage diodeCount lossVoltagePerBypassDiode increaseU0 onlyTransformerInverter bifacialityFactor depthOfPanel weight g2 umpp2 impp2 uoc2 isc2 iam standardCellConnection standardPartLoadOperation widthOfFrame isAvailable isCorrupt productType dbEntryType e0 e5 e10 e20 e30 e50 e75 e100 maxAC_Power maxInputVoltageDC nightConsumption standbyConsumption maxDC_Power dC_PowerRating nominalVoltageDC numberOfPhases withTransformer feedInFrom changeOfEtaDependentOnVoltage matchingEtaMPP20 matchingEtaMPP100 parallelOperating maxCurrentDC maxShortCircuitCurrentDC dC_InputCount voltageAC aC_PowerRating";
    let mut aliases: Vec<_> = common.split_whitespace().map(str::to_owned).collect();
    for group in 1..=3 {
        for key in ["NrOf", "U_MPP_Min", "U_MPP_Max", "MaxCurrent", "MaxShortCircuitCurrent", "MaxPower"] {
            aliases.push(format!("mppT{group}_{key}"));
        }
    }
    let obj = record.as_object().ok_or_else(|| e("PVSOL_IMPORT", "Invalid embedded equipment record."))?;
    let mut canonical = Map::new();
    for name in aliases {
        let mut matching = obj.iter().filter(|(key, _)| key.eq_ignore_ascii_case(&name));
        if let Some((_, data)) = matching.next() {
            if matching.next().is_some() { return Err(e("PVSOL_IMPORT", format!("Ambiguous equipment field {name}."))); }
            canonical.insert(name, data.clone());
        }
    }
    let company = record.pointer("/Company/Name").map(|value| json!({"name":value}));
    let normalized = solarcraft_catalog::normalize::normalize(family, &Value::Object(canonical), None,
        company.as_ref(), None, sha, &reference.dataset);
    let mut out = normalized.record.ok_or_else(|| e("PVSOL_IMPORT", format!("Cannot normalize {family} {}@{}: {}",
        reference.id, reference.version, normalized.issues.join("; "))))?;
    out["provenance"] = json!("imported");
    out["catalog_ref"] = json!(reference);
    crate::plant_ops::canonical_equipment(if family == "module" { "module" } else { "inverter" }, &out)
}

fn optimizer(node: Node<'_, '_>, area_id: &str, db: &Value, sha: &str) -> Result<BuckOptimizer> {
    if value(node, &["ModulfeldId"]) != Some(area_id) || number::<u32>(node, &["AnzahlInReihe"]) != Some(1)
        || number::<u32>(node, &["AnzahlStrings"]) != Some(1) {
        return Err(e("PVSOL_IMPORT", "Expected one saved optimizer per module in its assigned area."));
    }
    let (record, catalog_ref) = equipment_record(db, "optimizer", &["PowerOptimizers", "PowerOptimizersFrom3D"],
        value(node, &["ProductID"]), number(node, &["ProductVersion"]), sha)?;
    if record["PowerOptimizerMode"].as_i64() != Some(1) {
        return Err(e("PVSOL_IMPORT", "This optimizer uses a mode without a migrated electrical model."));
    }
    let get = |key| record.get(key).and_then(Value::as_f64)
        .ok_or_else(|| e("PVSOL_IMPORT", format!("Optimizer {} has no {key} rating.", catalog_ref.id)));
    let efficiency_curve = [(0.0,"E0"),(0.05,"E5"),(0.1,"E10"),(0.2,"E20"),(0.3,"E30"),(0.5,"E50"),(0.75,"E75"),(1.0,"E100")]
        .into_iter().filter_map(|(load,key)| record[key].as_f64().filter(|v| *v > 0.0).map(|v| [load,v])).collect();
    let model = BuckOptimizer { model: record["Name"].as_str().unwrap_or_default().to_owned(),
        rated_w: get("RatedDCOutputPower")?, mppt_min_v: get("U_MPP_Min")?, mppt_max_v: get("U_MPP_Max")?,
        input_max_v: get("MaxInputVoltage")?, input_max_a: get("MaxInputCurrent")?,
        output_max_v: get("MaxOutputVoltage")?, output_max_a: get("MaxOutputCurrent")?, efficiency_curve, catalog_ref };
    if !model.valid() { return Err(e("PVSOL_IMPORT", "Invalid embedded buck optimizer ratings or efficiency curve.")); }
    Ok(model)
}

fn apply_field_settings(project: &mut Project, root: Node<'_, '_>, warnings: &mut Vec<String>) {
    let Some(areas) = path_node(root, &["PVModule"]) else { return; };
    // With "define losses individually" off, PV*SOL applies the plant-wide loss
    // settings to every module area, even when an area keeps older values.
    let global = path_node(root, &["PVModule2"])
        .filter(|plant| value(*plant, &["VerlusteEinzelnDefinieren"]).is_some_and(|v| v.eq_ignore_ascii_case("false")))
        .and_then(|plant| path_node(plant, &["VerlusteSimulation"]));
    let settings: Vec<_> = match global {
        Some(plant) => vec![plant],
        None => children(areas, "Modulfelder").filter_map(|field| path_node(field, &["Verluste", "VerlusteSimulation"])).collect(),
    };
    if settings.is_empty() { return; }
    let unanimous = |name: &str| {
        let mut values = settings.iter().map(|&node| number::<f64>(node, &[name]));
        let first = values.next().flatten().filter(|v| (0.0..=1.0).contains(v))?;
        values.all(|v| v == Some(first)).then_some(first)
    };
    let unanimous_monthly = |switch: &str, group: &'static str, item: &'static str| {
        let mut values = settings.iter().map(|&node| {
            if !flag(node, &[switch]) { return None; }
            let months: Vec<f64> = children(node, group).flat_map(|month| children(month, item))
                .filter_map(|n| n.text().and_then(|t| t.trim().parse().ok())).filter(|v: &f64| (0.0..=1.0).contains(v)).collect();
            <[f64; 12]>::try_from(months).ok()
        });
        let first = values.next().flatten()?;
        values.all(|v| v == Some(first)).then_some(first)
    };
    if let Some(v) = unanimous("AlbedoJahreswert") { project.site.albedo = Field::user(v); }
    if let Some(months) = unanimous_monthly("HatAlbedoMonatswerte", "AlbedoMonatswerte", "Albedo") {
        project.site.albedo_monthly = Some(months);
    }
    if let Some(v) = unanimous("VerschmutzungJahreswert") { project.losses.soiling_pct = Field::user(v * 100.0); }
    if let Some(months) = unanimous_monthly("HatVerschmutzungsMonatswerte", "VerschmutzungMonatswerte", "Verschmutzung") {
        project.losses.soiling_monthly_pct = Some(months.map(|v| v * 100.0));
        warnings.push("Soiling uses the saved monthly values.".into());
    }
    if let Some(v) = unanimous("MismatchHersteller") { project.losses.mismatch_pct = Field::user(v * 100.0); }
    // PV*SOL's loss chain has no light-induced degradation step; long-term degradation is separate.
    project.losses.lid_pct = Field::user(0.0);
    // DC cable losses come from entered cable lengths; none entered means none simulated.
    let lengths: Vec<f64> = root.descendants().filter(|n| matches!(n.tag_name().name(), "CableLength_Dc" | "CableLength_String"))
        .filter_map(|n| number::<f64>(n, &[]).or_else(|| n.text().and_then(|t| t.trim().parse().ok()))).collect();
    if !lengths.is_empty() && lengths.iter().all(|v| *v == 0.0) {
        project.losses.dc_wiring_pct = Field::user(0.0);
    } else if !lengths.is_empty() {
        warnings.push("Saved DC cable lengths do not activate routed losses on import. The project's current DC wiring loss still applies.".into());
    }
}

fn read_project_load(root: Node<'_, '_>) -> Result<Option<(Vec<f64>, u32)>> {
    let Some(consumption) = path_node(root, &["Verbrauch", "VerbrauchGruppen"]) else { return Ok(None); };
    let profiles: Vec<_> = children(consumption, "Verbrauchsdefinition").flat_map(|node| children(node, "ImportierteProfile"))
        .filter(|node| value(*node, &["Values"]).is_some()).collect();
    let [profile] = profiles.as_slice() else { return Ok(None); };
    let Some(minutes) = number::<u32>(*profile, &["Intervall"]).filter(|v| matches!(*v, 1 | 5 | 15 | 30 | 60)) else { return Ok(None); };
    let count = HOURS * 60 / minutes as usize;
    if number::<usize>(*profile, &["NoOfValues"]) != Some(count) || number::<u32>(*profile, &["NoOfDays"]) != Some(365) {
        return Ok(None);
    }
    let values = read_load_values(value(*profile, &["Values"]).unwrap_or_default(), minutes, count)?;
    Ok(Some((values, minutes)))
}

fn read_tracking(array: &Array, node: Node<'_, '_>) -> Option<Tracker> {
    let mode = number::<u32>(node, &["KindOfTracking"])?;
    let limit = number::<f64>(node, &["RotationLimitOne"])?;
    let azimuth_limit = || number::<f64>(node, &["RotationLimitTwo"]);
    let gcr = if matches!(mode, 1 | 2) && flag(node, &["Backtracking"]) {
        Some(number::<f64>(node, &["GroundUtilization"])?)
    } else { None };
    let tracker = match mode {
        1 | 2 => Tracker::SingleAxis {
            axis_azimuth_deg: if mode == 1 { array.azimuth.value } else { 90.0 },
            axis_tilt_deg: array.tilt.value, max_rotation_deg: limit / 2.0, backtracking_gcr: gcr,
        },
        3 => Tracker::VerticalAxis {
            center_azimuth_deg: if array.azimuth.value == 0.0 { 0.0 } else { 180.0 },
            azimuth_travel_deg: limit,
        },
        4 => Tracker::DualAxis {
            center_azimuth_deg: 180.0, max_tilt_deg: limit, azimuth_travel_deg: azimuth_limit()?,
        },
        _ => return None,
    };
    tracker.valid().then_some(tracker)
}

fn read_bifacial_rows(array: &Array, node: Node<'_, '_>) -> Option<solarcraft_model::BifacialRows> {
    if value(node, &["BacksideIrradianceModel", "Value"]) != Some("ViewFactor") { return None; }
    let rows = solarcraft_model::BifacialRows {
        slant_width_m: number(node, &["WidthOfMountingStructure", "Value"])?,
        row_pitch_m: number(node, &["RowDistanceOfMountingStructure", "Value"])?,
        lower_edge_m: number(node, &["HeightFromGroundOfMountingStructure", "Value"])?,
        mounting_shade: number(node, &["ShadingByMountingStructure", "Value"])?,
        force_geometry: false,
        uniform_ground: false,
    };
    rows.valid(array.tilt.value).then_some(rows)
}

fn read_load_values(encoded: &str, minutes: u32, count: usize) -> Result<Vec<f64>> {
    let encoded: String = encoded.chars().filter(|c| !c.is_whitespace()).collect();
    let packed = STANDARD.decode(encoded).map_err(|error| e("PVSOL_IMPORT", error))?;
    let data = read_limited(GzDecoder::new(&packed[..]), (count * 8) as u64)?;
    if data.len() != count * 8 { return Err(e("PVSOL_IMPORT", "The embedded load profile length does not match its interval count.")); }
    data.as_chunks::<8>().0.iter().map(|b| {
        let watts = f64::from_le_bytes(*b);
        (0.0..=1e12).contains(&watts).then_some(watts * f64::from(minutes) / 60_000.0)
    }).collect::<Option<Vec<_>>>().ok_or_else(|| e("PVSOL_IMPORT", "The embedded load profile contains an invalid power reading."))
}

fn read_weather(bytes: &[u8], label: &str, diffuse: Option<&[f64]>, spectral: f64, model: diffuse::Model, midpoint_default: bool) -> Result<(Weather, f64, String)> {
    use solarcraft_pv::{days_from_civil, spa::{delta_t_estimate, solar_position, Observer}};
    const HEADER: usize = 2517;
    let error = |message| e("PVSOL_IMPORT", message);
    if bytes.len() != HEADER + HOURS * 12 || bytes.get(513..520) != Some(b"T;G;WGS") || bytes[512] != 7 {
        return Err(error("Only the observed 8760-row, three-channel T;G;WGS WBV layout is supported."));
    }
    let f64_at = |i| f64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
    let i32_at = |i| i32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    let (lat, lon, elevation) = (f64_at(781), -f64_at(789), f64_at(866));
    let tz = -f64_at(948);
    if i32_at(768) != 1 || i32_at(772) != HOURS as i32 || bytes[780] != 0
        || !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon)
        || !(-500.0..=10_000.0).contains(&elevation) || !(-12.0..=14.0).contains(&tz) {
        return Err(error("Invalid WBV location, interval range or standard-time reference."));
    }
    let diffuse = diffuse.filter(|rows| rows.len() == HOURS && (0.0..0.5).contains(&spectral));
    let year = 2025;
    let start = days_from_civil(year, 1, 1) * 86400 - (tz * 3600.0).round() as i64;
    let observer = Observer::new(lat, lon, elevation);
    let delta_t = delta_t_estimate(year as f64);
    let zeniths_at = |offset| (0..HOURS).map(|index| {
        let instant = start + index as i64 * 3600 + offset;
        solar_position(instant as f64, &observer, delta_t).zenith
    }).collect::<Vec<_>>();
    let samples: Vec<_> = bytes[HEADER..].as_chunks::<12>().0.iter().map(|row| {
        let at = |i| f64::from(f32::from_le_bytes(row[i..i + 4].try_into().unwrap()));
        let (temp_air, ghi, wind) = (at(0), at(4), at(8));
        if !(-100.0..=100.0).contains(&temp_air) || !(0.0..=1800.0).contains(&ghi) || !(0.0..=100.0).contains(&wind) {
            return Err(error("An embedded WBV weather row is missing or outside the supported range."));
        }
        Ok((temp_air, ghi, wind))
    }).collect::<Result<_>>()?;
    let hour_mark = zeniths_at(0);
    let global: Vec<_> = samples.iter().map(|&(_, ghi, _)| ghi).collect();
    let midpoint = wbv_timing::infer_midpoint(&global, &hour_mark).unwrap_or(midpoint_default);
    let sun_offset = if midpoint { 1800 } else { 0 };
    let zeniths = if midpoint { zeniths_at(sun_offset) } else { hour_mark };
    let mut hours = Vec::with_capacity(HOURS);
    for (index, (temp_air, ghi, wind)) in samples.into_iter().enumerate() {
        let unix_start = start + index as i64 * 3600;
        let unix_mid = unix_start + sun_offset;
        let zenith = zeniths[index];
        let (dni, dhi) = if let Some(saved) = diffuse {
            let cosine = zenith.to_radians().cos();
            let dhi = (saved[index] / (1.0 - spectral)).clamp(0.0, ghi);
            if cosine > 0.065 {
                let dni = ((ghi - dhi) / cosine).min(1450.0);
                (dni, ghi - dni * cosine)
            } else { (0.0, ghi) }
        } else {
            let adjacent_dark = index > 0 && index + 1 < HOURS
                && (zeniths[index - 1] >= 90.0 || zeniths[index + 1] >= 90.0);
            model.split_with_neighbors(ghi, zenith, (index / 24 + 1) as u32, adjacent_dark)
        };
        hours.push(Hour { unix_mid, unix_start: Some(unix_start), ghi, dni, dhi, temp_air, wind, pressure: observer.pressure * 100.0 });
    }
    let basis = if diffuse.is_some() { "saved_hourly_diffuse" } else { model.source() };
    let position = if midpoint { "sun_at_interval_midpoint" } else { "sun_at_hour_mark" };
    let provenance = Provenance { provider: "PV*SOL embedded WBV".into(), dataset: label.into(),
        url: String::new(), retrieved_unix: 0, licence: "Imported from the supplied local project.".into(), notes: vec![basis.into(), position.into()] };
    Ok((Weather { latitude: lat, longitude: lon, elevation, horizon_applied: false, provenance, hours }, tz, basis.into()))
}

/// Standalone PV*SOL weather file (.wbv): the project importer's reader, with the Erbs diffuse split
/// because a bare file carries no saved diffuse series.
pub(crate) fn read_standalone_wbv(bytes: &[u8], label: &str) -> Result<Weather> {
    let (mut weather, timezone, _) = read_weather(bytes, label, None, 0.0, diffuse::Model::Erbs, true)?;
    weather.provenance.provider = "PV*SOL weather file (WBV)".into();
    weather.provenance.licence = "As supplied by the user; check the file's source licence.".into();
    weather.provenance.notes.push(format!("Time zone {timezone:+} h (standard time); DHI and DNI derived from GHI with the Erbs model"));
    Ok(weather)
}

/// True when the bytes have the WBV layout this reader supports.
pub(crate) fn looks_like_wbv(bytes: &[u8]) -> bool {
    bytes.len() == 2517 + HOURS * 12 && bytes.get(513..520) == Some(b"T;G;WGS") && bytes[512] == 7
}

type SavedXml = (BTreeMap<String, Channel>, Option<[f64; 12]>, bool);

fn read_saved_xml(bytes: &[u8], has_thermal: bool) -> Result<SavedXml> {
    let document = document(bytes, "SimResults.xml")?;
    let root = document.root_element();
    if value(root, &["ModelString"]).is_none_or(str::is_empty) { return Ok(SavedXml::default()); }
    let mut saved = BTreeMap::new();
    for (key, group, section) in [(AC, "EnergiebilanzResultsWr", "EB_WR5_PVEnergieAC"),
        (AC_GROSS, "EnergiebilanzResultsWr", "EB_WR6_EingespeisteEnergie"),
        (DC, "EnergiebilanzResultsVerschaltung", "EB_PV17_ErzeugtePVEnergie")] {
        let Some(node) = path_node(root, &[group, section]) else { continue; };
        let annual = number::<f64>(node, &["YearlyValue"]).filter(|v| v.is_finite()).map(|v| v / WS_PER_KWH);
        let monthly: Option<Vec<_>> = children(node, "MonthlyValues").map(|n| number::<f64>(n, &["value"])
            .filter(|v| v.is_finite()).map(|v| v / WS_PER_KWH)).collect();
        let monthly = monthly.filter(|v| v.len() == 12);
        if key == AC_GROSS && annual.or_else(|| monthly.as_ref().map(|m| m.iter().sum())).is_none_or(|value| value <= 0.0) {
            continue;
        }
        if annual.is_some() || monthly.is_some() {
            saved.insert(key.into(), Channel { annual_kwh: annual, monthly_kwh: monthly, ..Default::default() });
        }
    }
    if has_thermal { thermal::read_reference(root, &mut saved); }
    Ok((saved, read_monthly_rear(root), true))
}

/// Monthly mean ambient and module temperature (°C, all hours) of the archived run,
/// when the project has one module temperature series.
fn read_saved_temperatures(bytes: &[u8]) -> Option<([f64; 12], [f64; 12])> {
    let document = document(bytes, "SimResults.xml").ok()?;
    let monthly = |tag: &str| -> Option<[f64; 12]> {
        let nodes: Vec<_> = document.descendants().filter(|n| n.has_tag_name(tag)).collect();
        let [node] = nodes.as_slice() else { return None };
        let values: Vec<f64> = children(*node, "MonthlyValues").filter_map(|m| number::<f64>(m, &["value"]))
            .map(|kelvin| kelvin - 273.15).filter(|c| (-80.0..=120.0).contains(c)).collect();
        values.try_into().ok()
    };
    Some((monthly("Aussentemperatur")?, monthly("Modultemperatur")?))
}

/// Scale the module temperature rise so SolarCraft's monthly all-hours mean module
/// temperature matches the archived run. The Faiman rise is G / (u0 + u1·v), so
/// dividing both coefficients by one factor scales the rise exactly.
fn calibrate_module_temperature(project: &mut Project, weather: &Weather, weather_hash: &str,
    (ambient, module): ([f64; 12], [f64; 12]), warnings: &mut Vec<String>) -> bool {
    if project.arrays.len() != 1 { return false; }
    let mut probe = project.clone();
    probe.storage = None;
    probe.loads.profile = LoadProfile::Synthetic { profile: solarcraft_model::plant::SyntheticProfile::Flat };
    let Ok(result) = solarcraft_engine::simulate(&probe, weather, weather_hash, None, |_| true) else {
        warnings.push("The archived module temperatures could not be used for calibration because the design does not simulate.".into());
        return false;
    };
    let mut sums = [[0.0f64; 3]; 12];
    for (k, hour) in weather.hours.iter().enumerate() {
        let local = result.local_hour.get(k).copied().unwrap_or(0);
        let month = solarcraft_engine::calendar::local_time(local).month as usize - 1;
        let cell = f64::from(result.hourly.t_cell_c[k]);
        sums[month][0] += hour.temp_air; sums[month][1] += cell; sums[month][2] += 1.0;
    }
    let (mut ours, mut theirs) = (0.0, 0.0);
    for m in 0..12 {
        let n = sums[m][2].max(1.0);
        if (sums[m][0] / n - ambient[m]).abs() > 0.5 {
            warnings.push("The archived ambient temperatures differ from the embedded weather; module temperatures are not calibrated.".into());
            return false;
        }
        ours += sums[m][1] / n - sums[m][0] / n;
        theirs += module[m] - ambient[m];
    }
    let ratio = theirs / ours;
    if !(0.3..=3.0).contains(&ratio) {
        warnings.push(format!("The archived module temperature rise differs from SolarCraft's by a factor of {ratio:.2}; not calibrated."));
        return false;
    }
    let sim = &mut project.simulation;
    sim.faiman_u0 = Field::user(sim.faiman_u0.value / ratio);
    sim.faiman_u1 = Field::user(sim.faiman_u1.value / ratio);
    warnings.push(format!("Module temperature: the archived monthly module temperatures rise {:.0} % as much above ambient as SolarCraft's {:?} model; its coefficients are scaled to match (Faiman U0 {:.1} W/m²K).",
        ratio * 100.0, sim.mounting.value, sim.faiman_u0.value));
    true
}

/// Module temperature rise of PV*SOL's roof-mounted designs relative to SolarCraft's
/// `RoofMounted` Faiman coefficients. Every example archive that saves monthly module
/// temperatures for a roof-mounted design calibrates to 55-70 % (median 66 %), so archives
/// without them use the median rather than SolarCraft's own default.
const PVSOL_ROOF_RISE: f64 = 0.66;

fn default_roof_temperature(project: &mut Project, warnings: &mut Vec<String>) {
    let sim = &mut project.simulation;
    if sim.mounting.value != solarcraft_model::Mounting::RoofMounted || sim.faiman_u0.origin == solarcraft_model::Origin::User { return; }
    sim.faiman_u0 = Field::user(sim.faiman_u0.value / PVSOL_ROOF_RISE);
    sim.faiman_u1 = Field::user(sim.faiman_u1.value / PVSOL_ROOF_RISE);
    warnings.push(format!("Module temperature: the archive has no monthly module temperatures; the roof-mounted rise is set to {:.0} % of SolarCraft's default, the value PV*SOL roof-mounted archives calibrate to (Faiman U0 {:.1} W/m²K).",
        PVSOL_ROOF_RISE * 100.0, sim.faiman_u0.value));
}

fn read_monthly_rear(root: Node<'_, '_>) -> Option<[f64; 12]> {
    let mut totals = None;
    for field in children(root, "EnergiebilanzResultsPVFeld") {
        let node = path_node(field, &["EB_Meteo4a_BacksideIrradiance"])?;
        let monthly: Vec<_> = children(node, "MonthlyValues").map(|month| {
            number::<f64>(month, &["value"]).filter(|v| v.is_finite() && *v >= 0.0)
                .map(|ws| ws / WS_PER_KWH)
        }).collect::<Option<_>>()?;
        let monthly: [f64; 12] = monthly.try_into().ok()?;
        let annual = number::<f64>(node, &["YearlyValue"])? / WS_PER_KWH;
        if !annual.is_finite() || annual <= 0.0 || (monthly.iter().sum::<f64>() - annual).abs() > 0.001
            || totals.is_some_and(|earlier| earlier != monthly) {
            return None;
        }
        totals = Some(monthly);
    }
    totals
}

/// WBV rows start on January 1 in local standard time. Weight each month's
/// saved rear energy by its original GHI and preserve the monthly integral.
fn distribute_monthly_rear(monthly: [f64; 12], hours: &[Hour]) -> Option<Vec<f32>> {
    if hours.len() != HOURS { return None; }
    let mut weights = [0.0; 12];
    let month = |index| solarcraft_engine::calendar::local_time(index).month as usize - 1;
    for (index, hour) in hours.iter().enumerate() {
        weights[month(index as u32)] += hour.ghi;
    }
    if monthly.iter().zip(weights).any(|(&rear, ghi)| rear > 0.0 && ghi == 0.0) {
        return None;
    }
    Some(hours.iter().enumerate().map(|(index, hour)| {
        let m = month(index as u32);
        if weights[m] > 0.0 { (hour.ghi * monthly[m] * 1000.0 / weights[m]) as f32 } else { 0.0 }
    }).collect())
}

#[cfg(test)]
#[test]
fn monthly_rear_preserves_energy_in_local_months_and_dark_hours() {
    let monthly = std::array::from_fn(|m| m as f64 + 1.0);
    let mut hours: Vec<_> = (0..HOURS).map(|i| Hour {
        unix_mid: 1800 + i as i64 * 3600, unix_start: None,
        ghi: if i % 24 == 12 { 800.0 } else { 0.0 }, dni: 0.0, dhi: 0.0,
        temp_air: 25.0, wind: 0.0, pressure: 101325.0,
    }).collect();
    let values = distribute_monthly_rear(monthly, &hours).unwrap();
    let mut totals = [0.0; 12];
    for (i, value) in values.into_iter().enumerate() {
        if hours[i].ghi == 0.0 { assert_eq!(value, 0.0); }
        let month = solarcraft_engine::calendar::local_time(i as u32).month as usize - 1;
        totals[month] += f64::from(value) / 1000.0;
    }
    assert!(monthly.into_iter().zip(totals).all(|(a, b)| (a - b).abs() < 1e-6));
    for hour in &mut hours[..31 * 24] { hour.ghi = 0.0; }
    assert!(distribute_monthly_rear(monthly, &hours).is_none());
}

#[cfg(test)]
#[test]
fn weather_check_flags_archives_run_with_other_weather() {
    let hours: Vec<_> = (0..HOURS).map(|i| Hour {
        unix_mid: 1800 + i as i64 * 3600, unix_start: None,
        ghi: if i % 24 == 12 { 1000.0 } else { 0.0 }, dni: 0.0, dhi: 0.0,
        temp_air: 10.0, wind: 1.0, pressure: 101325.0,
    }).collect();
    let provenance = Provenance { provider: String::new(), dataset: String::new(), url: String::new(),
        retrieved_unix: 0, licence: String::new(), notes: vec![] };
    let weather = Weather { latitude: 52.0, longitude: 13.0, elevation: 0.0, horizon_applied: false, provenance, hours };
    let days = [31.0, 28.0, 31.0, 30.0, 31.0, 30.0, 31.0, 31.0, 30.0, 31.0, 30.0, 31.0];
    let same = weather_check(days, &weather).unwrap();
    assert!(same.consistent && same.max_month_deviation_pct < 1e-9 && same.annual_deviation_pct.abs() < 1e-9);
    let mut other = days;
    other[2] *= 1.2;
    other[3] /= 1.2;
    let check = weather_check(other, &weather).unwrap();
    assert!(!check.consistent && check.max_month_deviation_pct > 15.0);
    assert!(weather_check([0.0; 12], &weather).is_none());
}

#[cfg(test)]
#[test]
fn plant_wide_losses_with_monthly_soiling_override_stale_area_values() {
    let monthly = |values: &[f64]| values.iter().map(|v| format!("<VerschmutzungMonatswerte><Verschmutzung>{v}</Verschmutzung></VerschmutzungMonatswerte>")).collect::<String>();
    let soil = [0.05, 0.05, 0.04, 0.03, 0.02, 0.02, 0.02, 0.03, 0.04, 0.05, 0.05, 0.06];
    let xml = |individual: bool| format!("<PVData><PVModule><Modulfelder><Verluste><VerlusteSimulation>\
        <VerschmutzungJahreswert><Value>0</Value></VerschmutzungJahreswert><HatVerschmutzungsMonatswerte>false</HatVerschmutzungsMonatswerte>\
        <MismatchHersteller><Value>0.02</Value></MismatchHersteller></VerlusteSimulation></Verluste></Modulfelder></PVModule>\
        <PVModule2><VerlusteEinzelnDefinieren>{individual}</VerlusteEinzelnDefinieren><VerlusteSimulation>\
        <VerschmutzungJahreswert><Value>0.02</Value></VerschmutzungJahreswert><HatVerschmutzungsMonatswerte>true</HatVerschmutzungsMonatswerte>{}\
        <MismatchHersteller><Value>0.02</Value></MismatchHersteller></VerlusteSimulation></PVModule2></PVData>", monthly(&soil));
    for (individual, expected) in [(false, Some(soil.map(|v| v * 100.0))), (true, None)] {
        let text = xml(individual);
        let document = Document::parse(&text).unwrap();
        let mut project = Project::new("p", "p", 52.0, 14.0);
        let mut warnings = vec![];
        apply_field_settings(&mut project, document.root_element(), &mut warnings);
        assert_eq!(project.losses.soiling_monthly_pct, expected);
        assert_eq!(project.losses.soiling_pct.value, if individual { 0.0 } else { 2.0 });
        assert!((project.losses.mismatch_pct.value - 2.0).abs() < 1e-12);
    }
}

type CoreSeries = (BTreeMap<String, Vec<f64>>, Option<Vec<f64>>, Option<Vec<f32>>);

fn read_core(bytes: &[u8]) -> Result<CoreSeries> {
    let text = std::str::from_utf8(strip_bom(bytes)).map_err(|error| e("PVSOL_REFERENCE", error))?;
    let mut lines = text.lines();
    let header: Vec<_> = lines.next().unwrap_or_default().split('\t').collect();
    let units: Vec<_> = lines.next().unwrap_or_default().split('\t').collect();
    if header.first() != Some(&"time") { return Err(e("PVSOL_REFERENCE", "Expected the saved core time column.")); }
    let recognized = [(AC, "EnergieBilanz.WRAcEnergie", "Ws"), (DC, "EnergieBilanz.PVErzeugteEnergie", "Ws"),
        ("diffuse", "MeteoBlock.IrradiationDiffuseOut", "Ws/m²"),
        ("rear", "EnergieBilanz.Meteo0.MeteoBacksideIrradiance", "W/m²")];
    let mut fields: Vec<_> = recognized.into_iter().filter_map(|(key, label, unit)| {
        let col = header.iter().position(|name| name.trim() == label)?;
        units.get(col).filter(|supplied| supplied.trim() == unit)?;
        Some((key, col, Vec::with_capacity(HOURS)))
    }).collect();
    if fields.is_empty() { return Ok((BTreeMap::new(), None, None)); }
    let mut row_count = 0;
    for line in lines.filter(|line| !line.is_empty()) {
        let columns: Vec<_> = line.split('\t').collect();
        row_count += 1;
        if row_count > HOURS || columns.first().and_then(|s| s.trim().parse::<usize>().ok()) != Some(row_count * 3600) {
            return Err(e("PVSOL_REFERENCE", "Saved hourly results must end each consecutive hour at 3600-second increments."));
        }
        for (name, col, values) in &mut fields {
            let entry = columns.get(*col).ok_or_else(|| e("PVSOL_REFERENCE", "Truncated saved result row."))?.trim();
            let ws = if entry.is_empty() { 0.0 } else {
                entry.replace(',', ".").parse::<f64>().ok().filter(|v| v.is_finite())
                    .ok_or_else(|| e("PVSOL_REFERENCE", "Saved result column contains an invalid numeric reading."))?
            };
            // This rear column's writer stores energy per interval despite its unit label.
            values.push(ws / if matches!(*name, "diffuse" | "rear") { 3600.0 } else { WS_PER_KWH });
        }
    }
    if row_count != HOURS { return Err(e("PVSOL_REFERENCE", "Expected 8760 saved hourly rows.")); }
    let mut saved = BTreeMap::new();
    let mut diffuse = None;
    let mut rear = None;
    for (name, _, values) in fields {
        match name {
            "diffuse" => diffuse = Some(values),
            "rear" if values.iter().all(|v| (0.0..=1800.0).contains(v)) && values.iter().any(|&v| v > 0.0) =>
                rear = Some(values.into_iter().map(|v| v as f32).collect()),
            "rear" => {}
            _ => { saved.insert(name.into(), values); }
        }
    }
    Ok((saved, diffuse, rear))
}

fn children<'a, 'b>(node: Node<'a, 'b>, name: &'static str) -> impl Iterator<Item = Node<'a, 'b>> {
    node.children().filter(move |child| child.has_tag_name(name))
}

fn path_node<'a, 'b>(node: Node<'a, 'b>, path: &[&str]) -> Option<Node<'a, 'b>> {
    path.iter().try_fold(node, |parent, name| parent.children().find(|child| child.has_tag_name(*name)))
}

fn value<'a, 'b>(node: Node<'a, 'b>, path: &[&str]) -> Option<&'a str> {
    let child = path_node(node, path)?;
    children(child, "Value").next().unwrap_or(child).text().map(str::trim)
}

fn number<T: std::str::FromStr>(node: Node<'_, '_>, path: &[&str]) -> Option<T> {
    value(node, path)?.parse().ok()
}

fn flag(node: Node<'_, '_>, path: &[&str]) -> bool {
    value(node, path).is_some_and(|s| s.eq_ignore_ascii_case("true") || s == "1")
}

fn encode<T: Serialize>(value: &T) -> Result<Vec<u8>> {
    serde_json::to_vec(value).map_err(|error| e("PVSOL_IMPORT", error))
}

fn strip_bom(bytes: &[u8]) -> &[u8] { bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes) }

fn document<'a>(data: &'a [u8], name: &str) -> Result<Document<'a>> {
    let text = std::str::from_utf8(strip_bom(data)).map_err(|error| e("PVSOL_IMPORT", format!("{name}: {error}")))?;
    Document::parse(text).map_err(|error| e("PVSOL_IMPORT", format!("{name}: {error}")))
}

fn read_limited(input: impl Read, limit: u64) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    input.take(limit + 1).read_to_end(&mut bytes).map_err(|error| e("PVSOL_IMPORT", error))?;
    if bytes.len() as u64 > limit { return Err(e("PVSOL_IMPORT", "A project input exceeds the supported size.")); }
    Ok(bytes)
}

fn archive_path(name: &str) -> Cow<'_, str> {
    if name.contains('\\') { Cow::Owned(name.replace('\\', "/")) } else { Cow::Borrowed(name) }
}

fn member(archive: &mut ZipArchive<Cursor<Vec<u8>>>, name: &str, limit: u64) -> Result<Option<Vec<u8>>> {
    let raw = {
        let mut matches = archive.file_names().filter_map(|n| n.ok())
            .filter(|n| archive_path(n) == name);
        let Some(raw) = matches.next() else { return Ok(None); };
        if matches.next().is_some() {
            return Err(e("PVSOL_IMPORT", format!("Duplicate project member {name}.")));
        }
        raw.into_owned()
    };
    match archive.by_name(&raw) {
        Ok(entry) if entry.size() <= limit && entry.is_file() => read_limited(entry, limit).map(Some),
        Ok(_) => Err(e("PVSOL_IMPORT", format!("Unexpected size or type for project member {name}."))),
        Err(zip::result::ZipError::FileNotFound) => Ok(None),
        Err(error) => Err(e("PVSOL_IMPORT", error)),
    }
}

/// Orientation of racked modules on a flat roof drawn in a 2D roof layout.
#[derive(Debug, PartialEq)]
struct FlatRoofRack { area: String, tilt_deg: f64, azimuth_deg: f64, rows: Option<solarcraft_model::RowShading> }

/// PV*SOL simulates a module area laid out as racked rows on a flat roof
/// (`AnlagenArt` 3) with the layout's racking angle and azimuth, which can
/// differ from the module area's saved orientation.
fn read_flat_roof_rack(bytes: &[u8]) -> Option<FlatRoofRack> {
    let document = document(bytes, "Roof.xml").ok()?;
    let root = document.root_element();
    let project = path_node(root, &["Projektdaten"])?;
    if number::<u8>(project, &["AnlagenArt"]) != Some(3) || number::<f64>(project, &["DachNeigung"]).is_none_or(|v| v.abs() > 1e-6) {
        return None;
    }
    let module = path_node(root, &["ReferencePVModule"])?;
    let tilt_deg = number::<f64>(module, &["Aufstaenderungswinkel"]).filter(|v| *v > 0.0 && *v <= 90.0)?;
    let azimuth_deg = number::<f64>(module, &["Azimut"]).filter(|v| v.is_finite() && (-360.0..=360.0).contains(v))?.rem_euclid(360.0);
    let rows = flat_roof_rows(root, module, tilt_deg);
    Some(FlatRoofRack { area: value(project, &["ModulflaechenName"])?.to_owned(), tilt_deg, azimuth_deg, rows })
}

/// The rack rows of a flat-roof layout: landscape fields (`IsHorizontal`) put
/// the module width along the slope, portrait fields its height, and
/// `AbstandModuleY` is the clear gap between the rows' footprints. Fields
/// that disagree give no single geometry, so none is read.
fn flat_roof_rows(root: Node<'_, '_>, module: Node<'_, '_>, tilt_deg: f64) -> Option<solarcraft_model::RowShading> {
    let size = |tag| number::<f64>(module, &[tag]).filter(|v| v.is_finite() && *v > 0.0);
    let (width, height) = (size("Width")?, size("Height")?);
    let mut fields = children(root, "AllocationField")
        .filter(|field| children(*field, "AllocationFieldItems").next().is_some())
        .map(|field| {
            let slant = match value(field, &["IsHorizontal"])? { "True" => width, "False" => height, _ => return None };
            let gap = number::<f64>(field, &["AbstandModuleY"]).filter(|v| v.is_finite() && *v >= 0.0)?;
            Some((slant, gap))
        });
    let (slant, gap) = fields.next()??;
    for field in fields {
        let (s, g) = field?;
        if (s - slant).abs() > 1e-6 || (g - gap).abs() > 1e-6 { return None; }
    }
    let rows = solarcraft_model::RowShading { slant_width_m: slant, row_pitch_m: slant * tilt_deg.to_radians().cos() + gap,
        electrical: Default::default() };
    (gap > 0.0 && rows.valid(tilt_deg)).then_some(rows)
}

fn apply_flat_roof_rack(project: &mut Project, rack: &FlatRoofRack, warnings: &mut Vec<String>) {
    let mut matches = project.arrays.iter_mut().filter(|array| array.name.value == rack.area);
    let (Some(array), None) = (matches.next(), matches.next()) else { return };
    if array.tracking.is_some() || array.archived_shading.is_some() { return; }
    if let Some(rows) = rack.rows {
        array.row_shading = Some(rows);
        warnings.push(format!("{}: the flat-roof layout's rack rows (slant {:.3} m, pitch {:.3} m) shade each other; row-to-row shading applies.",
            rack.area, rows.slant_width_m, rows.row_pitch_m));
    }
    let (tilt, azimuth) = (array.tilt.value, array.azimuth.value);
    if (tilt - rack.tilt_deg).abs() < 1e-6 && (azimuth - rack.azimuth_deg).abs() < 1e-6 { return; }
    array.tilt = Field::user(rack.tilt_deg);
    array.azimuth = Field::user(rack.azimuth_deg);
    warnings.push(format!("{}: the flat-roof layout racks the modules at {:.0}° tilt and {:.0}° azimuth, which the archived run simulates instead of the module area's {:.0}° and {:.0}°.",
        rack.area, rack.tilt_deg, rack.azimuth_deg, tilt, azimuth));
}

#[cfg(test)]
#[test]
fn flat_roof_rack_reads_racking_angle_and_azimuth() {
    let field = |horizontal: &str, gap: &str| format!("<AllocationField><RoofItem><Name>Area</Name></RoofItem>\
        <AllocationFieldItems><Point><X>0</X><Y>0</Y></Point></AllocationFieldItems>\
        <IsHorizontal>{horizontal}</IsHorizontal><AbstandModuleY> {gap}</AbstandModuleY><AbstandModuleX>0.02</AbstandModuleX></AllocationField>");
    let xml = |kind: u8, roof: &str, fields: &str| format!("<Roof2D><ReferencePVModule><Azimut> 1.70000000000000E+0002</Azimut>\
        <Neigung> 2.0E+0001</Neigung><Height>1.675</Height><Width>1.001</Width>\
        <Aufstaenderungswinkel> 2.00000000000000E+0001</Aufstaenderungswinkel></ReferencePVModule>{fields}\
        <Projektdaten><AnlagenArt>{kind}</AnlagenArt><DachNeigung>{roof}</DachNeigung><ModulflaechenName>Module area 1</ModulflaechenName></Projektdaten></Roof2D>");
    let rack = |rows| Some(FlatRoofRack { area: "Module area 1".into(), tilt_deg: 20.0, azimuth_deg: 170.0, rows });
    assert_eq!(read_flat_roof_rack(xml(3, " 0.0E+0000", "").as_bytes()), rack(None));
    assert_eq!(read_flat_roof_rack(xml(0, "0", "").as_bytes()), None);
    assert_eq!(read_flat_roof_rack(xml(3, "30", "").as_bytes()), None);
    let landscape = field("True", "1.36600000000000E+0000");
    let read = read_flat_roof_rack(xml(3, "0", &format!("{landscape}{landscape}")).as_bytes()).unwrap().rows.unwrap();
    assert_eq!((read.slant_width_m, read.electrical), (1.001, solarcraft_model::RowShadeElectrical::Linear));
    assert!((read.row_pitch_m - 2.3066).abs() < 1e-4, "{}", read.row_pitch_m);
    let portrait = read_flat_roof_rack(xml(3, "0", &field("False", "2")).as_bytes()).unwrap().rows.unwrap();
    assert!((portrait.slant_width_m - 1.675).abs() < 1e-12 && (portrait.row_pitch_m - (1.675 * 20f64.to_radians().cos() + 2.0)).abs() < 1e-12);
    let mixed = format!("{landscape}{}", field("False", "1.366"));
    assert_eq!(read_flat_roof_rack(xml(3, "0", &mixed).as_bytes()), rack(None));
    assert_eq!(read_flat_roof_rack(xml(3, "0", &field("True", "0")).as_bytes()), rack(None));
}

fn electrical(project: &mut Project, root: Node<'_, '_>, db: &Value, sha: &str, legacy_module_inputs: bool, warnings: &mut Vec<String>) -> Result<(u32, f64)> {
    let fail = |message: String| e("PVSOL_IMPORT", message);
    let fields: Vec<_> = path_node(root, &["PVModule"]).into_iter().flat_map(|p| children(p, "Modulfelder")).collect();
    let wiring: Vec<_> = children(root, "Wechselrichter").flat_map(|root| children(root, "Verschaltung"))
        .flat_map(|group| children(group, "WRObj")).collect();
    if !(1..=100).contains(&fields.len()) || !(1..=256).contains(&wiring.len()) {
        return Err(fail("Expected 1–100 module areas and a wired inverter configuration.".into()));
    }
    let mut ids = HashMap::new();
    let array_seed = project.arrays[0].clone();
    project.arrays.clear();
    project.library = Default::default();
    for (i, node) in fields.iter().copied().enumerate() {
        let id = value(node, &["ModulfeldID"]).ok_or_else(|| fail("Module area ID is missing.".into()))?;
        let record = equipment(db, "module", &["PVModules", "PVModulesFrom3D"],
            value(node, &["ModulID"]), number(node, &["ModulVersion"]), sha)?;
        let mut module: solarcraft_model::equipment::ModuleSpec = serde_json::from_value(record).map_err(|error| e("PVSOL_IMPORT", error))?;
        // PV*SOL applies each module's saved incidence angle modifier at 50°.
        if module.iam.is_none() {
            module.iam = module.unverified.get("iam").and_then(Value::as_f64).and_then(solarcraft_model::IamModel::ashrae_from_iam_at_50);
        }
        let mut array = array_seed.clone();
        array.id = format!("array-{}", i + 1);
        if ids.insert(id, i).is_some() { return Err(fail("Duplicate module area ID.".into())); }
        array.name = Field::user(value(node, &["Modulname"]).unwrap_or(id).to_owned());
        array.tilt = Field::user(number::<f64>(node, &["Modulneigung"]).filter(|v| (0.0..=90.0).contains(v))
            .ok_or_else(|| fail(format!("Missing or invalid tilt for {}.", array.name.value)))?);
        array.azimuth = Field::user(number::<f64>(node, &["Modulausrichtung"]).filter(|v| (-360.0..=360.0).contains(v))
            .ok_or_else(|| fail(format!("Missing or invalid azimuth for {}.", array.name.value)))?.rem_euclid(360.0));
        array.module_id = Field::user(module.id.clone());
        if legacy_module_inputs {
            array.archived_module_mounting = number::<u8>(node, &["Einbausituation"]).filter(|code| *code <= 5);
            array.archived_diode_loss_fraction = number::<f64>(node, &["Verluste", "VerlusteSimulation", "VerlusteInDioden"])
                .filter(|&loss| loss > 0.0 && loss < 1.0);
        }
        if module.bifaciality.is_some() {
            array.bifacial_rows = path_node(node, &["Bifaciality"]).and_then(|settings| read_bifacial_rows(&array, settings));
        }
        if !project.library.modules.iter().any(|m| m.id == module.id) {
            project.library.modules.push(module);
        }
        if let Some(tracking) = path_node(node, &["PVTracking"]).filter(|n| number::<u32>(*n, &["KindOfTracking"]).is_some_and(|kind| kind != 0)) {
            array.tracking = read_tracking(&array, tracking);
            if array.tracking.is_none() {
                warnings.push(format!("{} has unsupported tracking settings. This replay uses its fixed orientation.", array.name.value));
            } else if flag(tracking, &["Backtracking"]) {
                warnings.push(format!("{} uses backtracking after Anderson and Mikofski (2020) with the saved ground coverage ratio.", array.name.value));
            }
        }
        match horizon::read(node) {
            Ok(shade) => array.site_shade = shade,
            Err(reason) => warnings.push(format!("{}: {reason}", array.name.value)),
        }
        project.arrays.push(array);
    }
    let mut units = vec![];
    let mut totals = vec![0_u32; fields.len()];
    let mut assignments = vec![None; fields.len()];
    let mut optimized_modules = 0_u32;
    let mut physical_series = 0_u32;
    for node in wiring {
        let record = equipment(db, "pvinverter", &["PVInverters", "PVInvertersFrom3D"],
            value(node, &["InverterID"]), number(node, &["InverterVersion"]), sha)?;
        let inverter: solarcraft_model::equipment::InverterSpec = serde_json::from_value(record).map_err(|error| e("PVSOL_IMPORT", error))?;
        let quantity = number::<u32>(node, &["Haeufigkeit"]).filter(|n| (1..=128).contains(n))
            .ok_or_else(|| fail("Unsupported inverter multiplicity.".into()))?;
        if units.len() + quantity as usize > 256 || !(1..=64).contains(&inverter.mppt_count) {
            return Err(fail("The project exceeds native inverter or MPPT limits.".into()));
        }
        let mut mppts = vec![vec![]; inverter.mppt_count as usize];
        let mut populated = vec![false; mppts.len()];
        let mut has_optimizer = false;
        for input in children(node, "MPPListe") {
            let slot = number::<usize>(input, &["MPPListe"]).filter(|i| *i < mppts.len() && !populated[*i])
                .ok_or_else(|| fail("Invalid or duplicate inverter MPPT slot.".into()))?;
            populated[slot] = true;
            for field in children(input, "ModulfeldTeil") {
                let sets: Vec<_> = children(field, "PolyStringVerschaltung").collect();
                if sets.iter().all(|&set| children(set,"Straenge").next().is_none()) {
                    if number::<u32>(field, &["AnzahlStrings"]).is_some_and(|n| n > 0) {
                        return Err(fail("The inverter uses an unrecognized legacy string layout.".into()));
                    }
                    continue;
                }
                for set in sets {
                    let chain = flag(set, &["StraengeInReihe"]).then_some(mppts[slot].len() as u32);
                    let mut chain_count = None;
                    for string in children(set, "Straenge") {
                        // An unoccupied MPPT can have a 0 × 0 placeholder and no PV area.
                        let modules = number::<u32>(string, &["AnzahlInReihe"]);
                        let strings = number::<u32>(string, &["AnzahlStrings"]);
                        if (modules, strings) == (Some(0), Some(0)) { continue; }
                        let area_id = value(string, &["ModulfeldId"]).filter(|id| ids.contains_key(id))
                            .ok_or_else(|| fail("A string points to an unknown PV area.".into()))?;
                        let i = ids[area_id];
                        let (modules, strings) = modules.zip(strings).filter(|(m, s)| (1..=1000).contains(m) && (1..=1000).contains(s))
                            .ok_or_else(|| fail("Invalid saved string dimensions.".into()))?;
                        if chain.is_some() && *chain_count.get_or_insert(strings) != strings {
                            return Err(fail("Series-connected segments require equal parallel string counts.".into()));
                        }
                        let count = modules * strings * quantity;
                        totals[i] = totals[i].checked_add(count).filter(|v| *v <= 100_000)
                            .ok_or_else(|| fail("Too many wired modules in a PV area.".into()))?;
                        assignments[i].get_or_insert_with(|| (inverter.id.clone(), modules, strings, quantity));
                        let optimizer = path_node(string, &["powerOptimizer"]).map(|node| optimizer(node, area_id, db, sha)).transpose()?;
                        if optimizer.is_some() { has_optimizer = true; optimized_modules += count; }
                        mppts[slot].push(StringGroup { array_id: project.arrays[i].id.clone(), modules_per_string: modules, strings,
                            series_chain: chain, optimizer });
                    }
                    if let Some(strings) = chain_count { physical_series += strings * quantity; }
                }
            }
        }
        if (flag(node, &["HatLeistungsOpt"]) || flag(node, &["WithPowerOptimizerProduct"])) && !has_optimizer {
            return Err(fail("The source marks this inverter optimized but supplies no supported device assignment.".into()));
        }
        for _ in 0..quantity {
            units.push(InverterUnit { id: format!("inv-{}", units.len() + 1),
                name: format!("{} {}", inverter.model, units.len() + 1), inverter_id: inverter.id.clone(),
                mppts: mppts.clone(), interconnected: vec![] });
        }
        if !project.library.inverters.iter().any(|i| i.id == inverter.id) { project.library.inverters.push(inverter); }
    }
    let mut target_kwp = 0.0;
    for (i, array) in project.arrays.iter_mut().enumerate() {
        let Some((inverter, modules, strings, quantity)) = assignments[i].take() else {
            array.inverter_id = Field::user(units[0].inverter_id.clone());
            array.modules_per_string = Field::user(0);
            array.strings = Field::user(0);
            let declared = number::<u32>(fields[i], &["Modulanzahl"]).unwrap_or(0);
            warnings.push(format!("{} has no saved wire assignment for its {declared} planned modules. Its orientation and equipment remain editable. It contributes zero modules to the replay.", array.name.value));
            continue;
        };
        array.inverter_id = Field::user(inverter);
        array.modules_per_string = Field::user(modules);
        array.strings = Field::user(strings);
        array.inverter_count = Field::user(quantity);
        let model = project.library.module(&array.module_id.value).unwrap();
        let nameplate = model.nameplate_w.filter(|p| *p > 0.0).unwrap_or_else(|| model.pmp_stc());
        let kwp = f64::from(totals[i]) * nameplate / 1000.0;
        array.target_kwp = Field::user(kwp);
        target_kwp += kwp;
        if number::<u32>(fields[i], &["Modulanzahl"]).is_some_and(|total| total != totals[i]) {
            warnings.push(format!("Used wired count {} rather than the design count for {}.", totals[i], array.name.value));
        }
    }
    if totals.iter().all(|&total| total == 0) { return Err(fail("The project contains no wired PV strings.".into())); }
    if physical_series > 0 { warnings.push(format!("Preserved {physical_series} physical series strings spanning multiple module areas.")); }
    if optimized_modules > 0 {
        warnings.push(format!("Applied archived buck converter ratings and efficiency to {optimized_modules} wired modules. Vendor mismatch, subgroup and bypass logic require separate validation."));
    }
    project.electrical = Electrical { manual: true, inverters: units };
    Ok((totals.into_iter().sum(), target_kwp))
}
