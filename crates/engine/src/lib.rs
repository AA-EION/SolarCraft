// SPDX-License-Identifier: GPL-3.0-or-later
#![allow(clippy::needless_range_loop)]
//! Annual grid-connected PV simulation (slice 1).
//!
//! Every loss is the difference between two consecutive stages of one chain
//! of hourly calculations, so the loss waterfall closes exactly (checked).
//! Stages: horizontal → plane of array → IAM → soiling → effective
//! irradiance; nominal STC energy → irradiance level → temperature → MPP
//! voltage window → module quality/LID → mismatch → DC wiring → MPPT adaptation → inverter
//! efficiency → clipping → night tare → AC wiring → availability → grid.
use serde::{Deserialize, Serialize};
use solarcraft_model::validate::Severity;
use solarcraft_model::{CellTemperatureModel, Project, TranspositionModel};
use solarcraft_pv::{decomposition, diode, iam, irradiance as irr, spa, temperature};
use solarcraft_weather::Weather;

pub mod calendar;
pub mod electrical;
pub mod energy;
pub mod finance;
pub mod loads;
pub mod demand;
pub mod wiring;
pub mod flexible;
pub mod islands;
pub mod series;
pub mod sizing;
pub mod snow;
pub mod subhourly;
pub mod lifetime;
pub mod sysext;
pub mod network;
mod cellstate;
pub mod uncertainty;
mod partial_shading;
mod archived_shading;
mod tracking;

pub const ENGINE_VERSION: &str = concat!("solarcraft-engine ", env!("CARGO_PKG_VERSION"), " (electrical 9)");

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Step { pub key: String, pub label: String, pub value: f64, pub delta: f64, pub delta_pct: f64 }

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Month { pub month: u32, pub ghi_kwh_m2: f64, pub poa_kwh_m2: f64, pub dc_kwh: f64, pub ac_kwh: f64 }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Annual {
    pub dc_kwp: f64, pub ac_kw: f64, pub ghi_kwh_m2: f64, pub poa_kwh_m2: f64,
    pub ac_kwh: f64, pub specific_yield_kwh_kwp: f64, pub performance_ratio: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunManifest {
    /// SHA-256 of the design inputs (project without customer, name and variants), weather and engine version.
    #[serde(default)]
    pub inputs_hash: String,
    #[serde(default)]
    pub pv_model: solarcraft_model::PvModel,
    pub engine: String, pub weather_hash: String, pub weather_provider: String, pub transposition: String, pub hours: usize, pub ledger_closure_error_kwh: f64 }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hourly {
    pub unix_mid: Vec<i64>, pub poa_w_m2: Vec<f32>, pub t_cell_c: Vec<f32>, pub dc_w: Vec<f32>, pub ac_w: Vec<f32>,
    #[serde(default)] pub ev_wh: Vec<f32>,
    #[serde(default)] pub heating_wh: Vec<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")] pub consumer_loads: Vec<ConsumerLoadHours>,
    #[serde(default)] pub dc_cable_wh: Vec<f32>,
    #[serde(default)] pub ev_discharge_wh: Vec<f32>,
    #[serde(default)] pub fleet_soc_pct: Vec<Vec<f32>>,
    #[serde(default)] pub heat_store_kwh: Vec<f32>,
    #[serde(default)] pub tank_top_c: Vec<f32>,
    #[serde(default)] pub tank_bottom_c: Vec<f32>,
    #[serde(default)] pub cluster_unserved_wh: Vec<Vec<f32>>,
    #[serde(default)] pub cluster_load_wh: Vec<Vec<f32>>,
    #[serde(default)] pub cluster_soc_pct: Vec<Vec<f32>>,
    #[serde(default)] pub routed_cable_wh: Vec<Vec<f32>>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsumerLoadHours {
    pub id: String,
    pub name: String,
    pub wh: Vec<f32>,
}

/// A result note with a stable code (translated by reports/UI) and English text.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Note { pub code: String, pub subject: String, pub value: f64, pub text: String }

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SimResult {
    pub manifest: RunManifest,
    /// Per inverter and MPPT: stringing and simulated energy.
    #[serde(default)]
    pub electrical: Vec<UnitResult>,
    /// Irradiation incident on the plane and effective at the module cells,
    /// averaged across each assigned array.
    #[serde(default)]
    pub array_irradiation: Vec<ArrayIrradiation>,
    /// Hourly energy flows (PV, consumption, battery, grid).
    #[serde(default)]
    pub flows: energy::Flows,
    #[serde(default)]
    pub balance: energy::Balance,
    #[serde(default)]
    pub finance: Option<finance::Finance>,
    #[serde(default)] pub island_finance: Option<finance::IslandFinance>,
    #[serde(default)] pub ev: Option<demand::EvResult>,
    #[serde(default)] pub heating: Option<demand::HeatingResult>,
    /// Heat-pump cooling mode (STO-010), when `plant_extras.cooling` is set.
    #[serde(default, skip_serializing_if = "Option::is_none")] pub cooling: Option<sysext::CoolingResult>,
    #[serde(default)] pub fleet: Option<flexible::FleetResult>,
    #[serde(default)] pub heat_store: Option<flexible::TankResult>,
    #[serde(default)] pub clusters: Vec<islands::ClusterResult>,
    #[serde(default)] pub routed_cables: Vec<wiring::CircuitResult>,
    /// Local hour of year (reference calendar) for each simulated hour.
    #[serde(default)]
    pub local_hour: Vec<u32>,
    pub annual: Annual,
    /// Irradiance chain (kWh/m², area-weighted over arrays).
    pub irradiance_ledger: Vec<Step>,
    /// Energy chain (kWh).
    pub energy_ledger: Vec<Step>,
    pub monthly: Vec<Month>,
    pub hourly: Hourly,
    pub warnings: Vec<Note>,
    /// Per module of each 3D field: annual beam loss and sky view (for the shading map).
    #[serde(default)]
    pub module_shading: Vec<FieldShade>,
    /// Snow cover loss by month (only when `simulation.snow` is set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snow: Option<snow::SnowResult>,
    /// Sub-hourly self-consumption check (only when `simulation.sub_hourly` is set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_hourly: Option<subhourly::SubHourlyResult>,
    /// Per-year energy table over the economic horizon (only when `simulation.lifetime` is set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifetime: Option<lifetime::LifetimeResult>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct FieldShade {
    pub field: String,
    pub array_id: String,
    pub diffuse_factor: f64,
    pub beam_loss_pct: f64,
    pub beam_area_loss_pct: f64,
    pub traced_directions: usize,
    pub modules: Vec<solarcraft_scene::shade::ModuleShade>,
    #[serde(default)]
    pub nonlinear: bool,
    #[serde(default)]
    pub half_cell: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ArrayIrradiation {
    pub array_id: String,
    pub name: String,
    pub poa_kwh_m2: [f64; 12],
    pub effective_kwh_m2: [f64; 12],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rear: Option<RearIrradiation>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RearIrradiation {
    pub source: RearSource,
    /// Rear plane irradiance after geometric and mounting shade, before
    /// incidence-angle correction and the module's bifaciality factor.
    pub monthly_kwh_m2: [f64; 12],
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RearSource {
    SavedHourly,
    SavedMonthly,
    RowGeometry,
    SceneGeometry,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MpptResult { pub index: u32, pub strings: String, pub stc_kw: f64, pub dc_kwh: f64, pub limited_hours: u32, pub mismatch_kwh: f64, pub limit_loss_kwh: f64 }

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UnitResult {
    pub id: String, pub name: String, pub inverter_id: String, pub stc_kw: f64, pub ac_kw: f64, pub dc_ac_ratio: f64,
    pub dc_kwh: f64, pub ac_kwh: f64, pub clipped_kwh: f64, pub mppts: Vec<MpptResult>,
    /// Signed AC energy after wiring, availability and night consumption.
    #[serde(default)]
    pub monthly_net_ac_kwh: [f64; 12],
}

#[derive(Debug)]
pub struct SimError(pub String);
impl std::fmt::Display for SimError { fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.write_str(&self.0) } }
impl std::error::Error for SimError {}

const IRR_KEYS: [(&str, &str); 9] = [
    ("ghi", "Global horizontal irradiation"), ("spectral", "After spectral correction"),
    ("poa", "Global incident in plane (transposition)"), ("shading", "After near shading (obstacles)"),
    ("bypass", "After partial-shading mismatch (bypass diodes)"),
    ("iam", "After incidence angle (reflection)"), ("soiling", "After soiling"), ("snow", "After snow cover"), ("effective", "Effective irradiation on modules"),
];
const E_KEYS: [(&str, &str); 17] = [
    ("nominal", "Nominal energy at STC efficiency"), ("irradiance_level", "Irradiance level"), ("temperature", "Module temperature"),
    ("strings", "Parallel-string mismatch"), ("mpp_window", "Inverter input limits (MPP window, current)"), ("quality", "Module quality"), ("lid", "Light-induced degradation"),
    ("mismatch", "Mismatch"), ("dc_wiring", "DC wiring"), ("dc_out", "Array DC output"),
    ("mppt_adaptation", "MPPT adaptation"), ("inverter", "Inverter efficiency"), ("clipping", "Inverter clipping (power limit)"), ("night", "Inverter night consumption"),
    ("ac_wiring", "AC wiring"), ("availability", "Availability"), ("grid", "Energy to grid"),
];

/// `progress(fraction) -> continue?`
pub fn simulate(p: &Project, w: &Weather, weather_hash: &str, load_series: Option<&[f64]>, progress: impl FnMut(f64) -> bool) -> Result<SimResult, SimError> {
    simulate_with_island_profiles(p, w, weather_hash, load_series, &[], progress)
}

pub fn simulate_with_island_profiles(p: &Project, w: &Weather, weather_hash: &str, load_series: Option<&[f64]>, island_series: &[Option<Vec<f64>>],
    progress: impl FnMut(f64) -> bool) -> Result<SimResult, SimError> {
    simulate_with_load_profiles(p, w, weather_hash, load_series, island_series, &[], progress)
}

pub fn simulate_with_load_profiles(p: &Project, w: &Weather, weather_hash: &str, load_series: Option<&[f64]>,
    island_series: &[Option<Vec<f64>>], consumer_series: &[Option<Vec<f64>>],
    progress: impl FnMut(f64) -> bool) -> Result<SimResult, SimError> {
    simulate_with_prices(p, w, weather_hash, load_series, island_series, consumer_series, None, progress)
}

/// As [`simulate_with_load_profiles`], with the hourly import/export price series that the
/// project's `tariff.dynamic` refers to.
#[allow(clippy::too_many_arguments)]
pub fn simulate_with_prices(p: &Project, w: &Weather, weather_hash: &str, load_series: Option<&[f64]>,
    island_series: &[Option<Vec<f64>>], consumer_series: &[Option<Vec<f64>>],
    prices: Option<std::sync::Arc<solarcraft_model::economics::SpotSeries>>,
    mut progress: impl FnMut(f64) -> bool) -> Result<SimResult, SimError> {
    let inputs_hash = inputs_hash(p, weather_hash);
    let active = solarcraft_model::workflow::Workflow::active(p);
    let p = active.as_ref();
    let errors: Vec<_> = solarcraft_model::validate::validate_active(p).into_iter().filter(|i| i.severity == Severity::Error).collect();
    if !errors.is_empty() {
        return Err(SimError(format!("project has errors: {}", errors.iter().map(|e| format!("{} ({})", e.message, e.code)).collect::<Vec<_>>().join("; "))));
    }
    if let Some(dynamic) = p.tariff.dynamic.as_ref().filter(|_| !p.workflow.system.islanded()) {
        let loaded = prices.as_deref();
        for (wanted, got, which) in [(&dynamic.import, loaded.and_then(|x| x.import.as_ref()), "import"), (&dynamic.export, loaded.and_then(|x| x.export.as_ref()), "export")] {
            if wanted.is_some() && got.is_none_or(|series| series.len() != 8760) {
                return Err(SimError(format!("The hourly {which} price series is missing or does not have 8760 values.")));
            }
        }
    }
    let n = w.hours.len();
    if n != 8760 {
        return Err(SimError(format!("Expected 8760 hourly weather intervals, found {n}.")));
    }
    let local_hour: Vec<u32> = w.hours.iter().map(|hour| {
        calendar::local_interval_hour(w.interval_start(hour), p.site.utc_offset())
    }).collect();
    if let Some(index) = w.hours.iter().position(|hour| {
        ![hour.ghi, hour.dni, hour.dhi, hour.temp_air].iter().all(|v| v.is_finite())
    }) {
        return Err(SimError(format!("Weather row {} is missing an irradiance or air temperature value.", index + 1)));
    }
    if let Some(index) = local_hour.windows(2).position(|pair| (pair[0] + 1) % 8760 != pair[1]) {
        return Err(SimError(format!("Weather rows {} and {} are not consecutive hours.", index + 1, index + 2)));
    }
    let obs = spa::Observer::new(p.site.latitude.value, p.site.longitude.value, if w.elevation.is_finite() { w.elevation } else { p.site.elevation.value });
    let model = match p.simulation.transposition.value {
        TranspositionModel::Isotropic => irr::SkyModel::Isotropic, TranspositionModel::HayDavies => irr::SkyModel::HayDavies,
        TranspositionModel::Klucher => irr::SkyModel::Klucher, TranspositionModel::Reindl => irr::SkyModel::Reindl, TranspositionModel::Perez => irr::SkyModel::Perez,
    };
    let l = &p.losses;
    let f = |x: f64| 1.0 - x / 100.0;
    let spectral = 1.0 - p.simulation.spectral_loss_fraction.unwrap_or(0.0);
    let elec = solarcraft_model::derive::electrical(p);
    let assigned = solarcraft_model::derive::modules_by_array(&elec);
    let mut irr_tot = [0.0f64; IRR_KEYS.len()];
    let per_array_lifetime = p.simulation.lifetime.as_ref().is_some_and(|l| !l.array_degradation_pct_per_year.is_empty());
    let mut tracker_series = TrackerSeries::new();
    let mut e_tot = [0.0f64; E_KEYS.len()];
    // ELEC-007 (opt-in): DC power below the inverter start threshold gets its own loss step.
    let threshold_booking = p.plant_extras.inverter_threshold_loss;
    let mut threshold_total = 0.0f64;
    let mut area_tot = 0.0;
    let mut monthly = vec![Month::default(); 12];
    for (i, m) in monthly.iter_mut().enumerate() { m.month = i as u32 + 1; }
    let albedo_by_month = p.site.albedo_by_month();
    let site_horizon = p.site.horizon.as_ref().map(solarcraft_model::climate::HorizonProfile::to_site_shade);
    // Civil-clock hour of each simulated hour: loads and tariff schedules are written in civil time.
    let schedule_hour: Vec<u32> = local_hour.iter().map(|&h| calendar::civil_hour(p.site.dst, p.site.utc_offset(), h)).collect();
    let month_of: Vec<usize> = local_hour.iter().map(|&hour| calendar::local_time(hour).month as usize - 1).collect();
    let mut hourly = Hourly { unix_mid: w.hours.iter().map(|h| h.unix_mid).collect(), poa_w_m2: vec![0.0; n], t_cell_c: vec![0.0; n], dc_w: vec![0.0; n], ac_w: vec![0.0; n], ev_wh: vec![], heating_wh: vec![], consumer_loads: vec![], dc_cable_wh: vec![0.0; n], ev_discharge_wh: vec![], fleet_soc_pct: vec![], heat_store_kwh: vec![], tank_top_c: vec![], tank_bottom_c: vec![], cluster_unserved_wh: vec![], cluster_load_wh: vec![], cluster_soc_pct: vec![], routed_cable_wh: vec![] };
    let mut warnings: Vec<Note> = vec![];
    let mut module_shading: Vec<FieldShade> = vec![];
    let mut array_irradiation = vec![];
    if w.horizon_applied { warnings.push(Note { code: "HORIZON_IN_WEATHER".into(), subject: String::new(), value: 0.0, text: "Weather beam irradiance already includes far-horizon shading; no additional horizon applied.".into() }); }
    let sun: Vec<spa::SolarPosition> = w.hours.iter().map(|h| spa::solar_position(h.unix_mid as f64, &obs, spa::delta_t_estimate(2025.0))).collect();
    let split = decomposed_components(p, w, &sun, &mut warnings);
    let snow_run = p.simulation.snow.as_ref().and_then(|cfg| snow::prepare(cfg, &w.hours, &month_of, &sun));
    let (mut snow_before, mut snow_lost, mut snow_covered_hours) = ([0.0f64; 12], [0.0f64; 12], 0u32);
    let rain_soiling = rain_soiling(p, w.hours.len(), &mut warnings);
    let temperature_model = &p.simulation.cell_temperature;
    let thermal_tau_s = p.simulation.thermal_time_constant_min.map(|minutes| minutes * 60.0);
    let user_temperature = p.simulation.mounting.is_user()
        || p.simulation.faiman_u0.is_user() || p.simulation.faiman_u1.is_user();

    // 1. Per array: plane-of-array irradiance, shading, cell temperature and module diode parameters.
    struct ArrayHours {
        params: Vec<Option<diode::DiodeParams>>,
        voc: Vec<f64>,
        shaded: Option<partial_shading::ShadedArray>,
        archived: Option<archived_shading::ArchiveArray>,
        area_average_shade: bool,
    }
    let mut arr_hours: std::collections::HashMap<String, ArrayHours> = Default::default();
    let mut dc_kwp = 0.0;
    for (ai, a) in p.arrays.iter().enumerate() {
        let module = p.library.module(&a.module_id.value).ok_or_else(|| SimError("module missing".into()))?;
        let installed_modules = assigned.get(&a.id).copied().unwrap_or(0);
        if installed_modules == 0 { continue; }
        let n_mod = f64::from(installed_modules);
        let iam_model = module.iam.as_ref().unwrap_or(&p.simulation.iam);
        let iam_beam = |aoi: f64| iam_model.beam(aoi);
        let tracking_iam = a.tracking.is_some().then(|| tracking::DiffuseIam::new(iam_beam));
        let module_efficiency = module.pmp_stc() / (module.area() * 1000.0);
        let mut previous_cell_c = f64::NAN;
        let mut snow_covered = 0.0f64;
        let mut hsu_state = solarcraft_pv::soiling::HsuState::default();
        let mut irradiation = ArrayIrradiation { array_id: a.id.clone(), name: a.name.value.clone(), ..Default::default() };
        use partial_shading::ModuleCurve;
        let module_curve = match p.simulation.pv_model {
            solarcraft_model::PvModel::SingleDiode => ModuleCurve::Single(module.desoto().ok_or_else(|| SimError("module not fitted".into()))?),
            solarcraft_model::PvModel::TwoDiode => ModuleCurve::Two(diode::fit_two_diode(&module.datasheet()).map_err(|error|
                SimError(format!("Module '{} {}' could not be fitted with the two-diode model ({error:?}).", module.manufacturer, module.model)))?),

            solarcraft_model::PvModel::TwoDiodePvsol => {
                match diode::fit_two_diode_pvsol_module(&module.datasheet(), module.declared_cells(), module.half_cell) {
                    Ok(fit) => ModuleCurve::Two(fit),
                    // PV*SOL keeps its one-diode model for modules its two-diode fit rejects.
                    Err(_) => ModuleCurve::Single(module.desoto().ok_or_else(|| SimError("module not fitted".into()))?),
                }
            }
            solarcraft_model::PvModel::PvsolEmpirical => match module.empirical() {
                Some(reference) => ModuleCurve::Empirical(reference),
                None => ModuleCurve::Single(module.desoto().ok_or_else(|| SimError("module not fitted".into()))?),
            },
        };
        let area = n_mod * module.area();
        let mut archived_temperature = a.archived_module_mounting.filter(|_| !user_temperature).and_then(|mounting| {
            temperature::ClassicModuleTemperature::new(mounting, module.area(), module.weight_kg,
                module.half_cell, w.hours[0].temp_air)
        });
        let p_stc = n_mod * module.pmp_stc();
        dc_kwp += p_stc / 1000.0;
        area_tot += area;
        let fixed_iam = if a.tracking.is_none() { iam_model.diffuse(a.tilt.value) } else { (0.0, 0.0) };
        let archive = a.archived_shading.as_ref().filter(|saved| {
            saved.applies_to(a, &p.site, installed_modules)
                && (p.scene.is_none() || p.use_archived_scene_shading)
                && a.roof.as_ref().is_none_or(|roof| roof.face.obstacles.is_empty())
        });
        let archived_iam_at_50 = archive.filter(|saved| saved.diffuse_baseline.is_some())
            .and_then(|_| module.unverified.get("iam").and_then(serde_json::Value::as_f64))
            .filter(|value| (0.01..=1.0).contains(value));
        if archived_iam_at_50.is_some_and(|at_50| !iam_model.is_default()
            && solarcraft_model::IamModel::ashrae_from_iam_at_50(at_50).as_ref() != Some(iam_model)) {
            warnings.push(Note { code: "IAM_MODEL_ARCHIVED".into(), subject: a.name.value.clone(), value: 0.0,
                text: "The saved Visual3D reflection factors take precedence over the selected incidence angle model for this array.".into() });
        }
        if archived_temperature.is_some() && (!temperature_model.is_default() || thermal_tau_s.is_some()) {
            warnings.push(Note { code: "TEMPERATURE_MODEL_ARCHIVED".into(), subject: a.name.value.clone(), value: 0.0,
                text: "The saved module temperature model takes precedence over the selected cell temperature model for this array. Set the mounting or Faiman values to override it.".into() });
        }
        let bifaciality = module.bifaciality.filter(|f| *f > 0.0 && f.is_finite());
        let rear_profile = archive.and_then(|saved| saved.rear.as_ref()).filter(|rear| {
            bifaciality.is_some() && rear.weather_hash == weather_hash
                && rear.albedo.is_none_or(|albedo| albedo == p.site.albedo.value) && p.site.albedo_monthly.is_none()
                && !a.bifacial_rows.is_some_and(|rows| rows.force_geometry)
        });
        // Rows of horizontal single-axis trackers use the periodic-row model at each hour's rotation.
        let tracked_rows = matches!(a.tracking, Some(solarcraft_model::tracking::Tracker::SingleAxis { .. })) && a.bifacial_rows.is_some();
        let estimate_rear = bifaciality.is_some() && (a.tracking.is_none() || tracked_rows) && rear_profile.is_none();
        let finite_rows = p.scene.as_ref().filter(|_| estimate_rear && a.tracking.is_none()).and_then(|scene| {
            let suns: Vec<_> = sun.iter().map(|sp| (sp.apparent_elevation, sp.azimuth)).collect();
            solarcraft_scene::rear::ground_racks(scene, &a.id, &suns)
        });
        let mut row_model = a.bifacial_rows.filter(|_| estimate_rear && finite_rows.is_none()).and_then(|rows| {
            let model = if tracked_rows {
                // The axis sits half a slant width above the lower edge at the nominal tilt.
                let axis = rows.lower_edge_m + rows.slant_width_m / 2.0 * a.tilt.value.to_radians().sin();
                solarcraft_pv::bifacial::TrackerRows::new(rows.slant_width_m, rows.row_pitch_m, axis)
                    .map(|m| RowModel::Tracked(if rows.uniform_ground { m.uniform_ground() } else { m }))
            } else {
                solarcraft_pv::bifacial::Rows::new(a.tilt.value, rows.slant_width_m, rows.row_pitch_m, rows.lower_edge_m)
                    .map(|m| RowModel::Fixed(Box::new(if rows.uniform_ground { m.uniform_ground() } else { m })))
            };
            model.map(|model| (model, 1.0 - rows.mounting_shade))
        });
        let rear_source = rear_profile.map(|profile| if profile.estimated_hourly { RearSource::SavedMonthly } else { RearSource::SavedHourly })
            .or_else(|| finite_rows.as_ref().map(|_| RearSource::SceneGeometry))
            .or_else(|| row_model.as_ref().map(|_| RearSource::RowGeometry));
        irradiation.rear = rear_source.map(|source| RearIrradiation { source, monthly_kwh_m2: [0.0; 12] });
        let modeled_rear = row_model.is_some() || finite_rows.is_some();
        let rear_diffuse_iam = modeled_rear.then(|| {
            (iam::diffuse_average(iam_beam, 180.0 - a.tilt.value, true),
                iam::diffuse_average(iam_beam, 180.0 - a.tilt.value, false))
        });
        // Trackers: the rear (tilt 180 - t) sees as sky what the front at tilt t sees as ground.
        let rear_iam_at = |tilt: f64| match (tracked_rows, tracking_iam.as_ref(), rear_diffuse_iam) {
            (true, Some(optics), Some(_)) => { let (sky, ground) = optics.at(tilt); Some((ground, sky)) }
            (_, _, fixed) => fixed,
        };
        if finite_rows.is_some() {
            warnings.push(Note { code: "BIFACIAL_REAR_SCENE".into(), subject: a.name.value.clone(), value: 0.0,
                text: "Rear irradiance uses the placed finite rows and nearby scene shadows. Single-bounce reflection uses horizontal ground.".into() });
        } else if row_model.is_some() {
            warnings.push(Note { code: "BIFACIAL_REAR_ROWS".into(), subject: a.name.value.clone(), value: 0.0,
                text: "Rear irradiance uses parallel rows over a horizontal reflecting surface. Nearby objects and finite row ends are outside this model.".into() });
        } else if bifaciality.is_some() && rear_profile.is_none() {
            warnings.push(Note { code: "BIFACIAL_REAR_MISSING".into(), subject: a.name.value.clone(), value: 0.0,
                text: "Rear irradiance needs applicable saved readings or fixed-row geometry.".into() });
        }
        let mut ah = ArrayHours { params: vec![None; n], voc: vec![0.0; n], shaded: None, area_average_shade: false,
            archived: archive.and_then(|saved| archived_shading::ArchiveArray::new(saved, &elec, &a.id, module, module_curve)) };
        let shade = if a.tracking.is_some() || archive.is_some() {
            None
        } else if let Some((scene, index)) = bound_field(p, a)? {
            let field = &scene.fields[index];
            let routes = partial_shading::routes(field, module, &elec, &a.id);
            let (summary, diagnostic, trace) = trace_field(&scene, field, a, &sun, w, routes.is_ok(), module.half_cell, &obs)?;
            if let Some(step) = scene.shading_step_min {
                warnings.push(Note { code: "SUBHOURLY_SHADING".into(), subject: a.name.value.clone(), value: f64::from(step),
                    text: format!("{} traces the scene every {step} minutes inside each hour and averages the beam shading factor; the electrical partial-shading model uses the field-average factor.", a.name.value) });
            }
            match (routes, trace) {
                (Ok(routes), Some(trace)) => {
                    ah.shaded = Some(partial_shading::ShadedArray {
                        trace, routes, module: module_curve, hours: vec![partial_shading::Light::default(); n],
                        diodes: field.module.bypass_diodes,
                        forward_v: module.bypass_diode_voltage_v.filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.5),
                        half_cell: module.half_cell,
                    });
                }
                (Err(reason), _) => warnings.push(Note { code: "SCENE_SHADING_APPROXIMATION".into(), subject: a.name.value.clone(),
                    value: 0.0, text: format!("{} uses field-average electrical shading because {reason}.", a.name.value) }),
                _ => {}
            }
            module_shading.push(diagnostic);
            Some(summary)
        } else if let Some(roof) = a.roof.as_ref().filter(|roof| !roof.face.obstacles.is_empty() && !roof.modules.is_empty()) {
            match partial_shading::roof_routes(module, &elec, &a.id, roof.modules.len()) {
                Ok(routes) => {
                    let diodes = module.bypass_diodes.unwrap_or(3);
                    let (summary, diagnostic, trace) = trace_roof(a, roof, &sun, w, &routes, diodes, module.half_cell);
                    module_shading.push(diagnostic);
                    ah.shaded = Some(partial_shading::ShadedArray {
                        trace, routes: partial_shading::Routes::Sequential(routes), module: module_curve, hours: vec![partial_shading::Light::default(); n], diodes,
                        forward_v: module.bypass_diode_voltage_v.filter(|v| v.is_finite() && *v > 0.0).unwrap_or(0.5),
                        half_cell: module.half_cell,
                    });
                    Some(summary)
                }
                Err(reason) => {
                    warnings.push(Note { code: "ROOF_SHADING_APPROXIMATION".into(), subject: a.name.value.clone(),
                        value: 0.0, text: format!("{} uses roof-average electrical shading because {reason}.", a.name.value) });
                    near_shading(a, &sun)
                }
            }
        } else {
            None
        };
        let inter_row = a.row_shading.and_then(|rows| {
            let geometry = solarcraft_pv::row_shading::RowGeometry::new(a.tilt.value, rows.slant_width_m, rows.row_pitch_m)
                .filter(|_| rows.valid(a.tilt.value));
            let (applies, reason) = if a.tracking.is_some() { (false, "the array tracks the sun") }
                else if archive.is_some() { (false, "saved 3D shading applies") }
                else if shade.is_some() { (false, "roof or scene shading applies") }
                else if geometry.is_none() { (false, "the row geometry is invalid") }
                else { (true, "") };
            if applies {
                warnings.push(Note { code: "ROW_SHADING".into(), subject: a.name.value.clone(), value: 1.0,
                    text: format!("{}: row-to-row shading from parallel rows (slant {:.2} m, pitch {:.2} m) on horizontal ground. Beam and isotropic sky diffuse are reduced; ground-reflected light is not.", a.name.value, rows.slant_width_m, rows.row_pitch_m) });
            } else {
                warnings.push(Note { code: "ROW_SHADING".into(), subject: a.name.value.clone(), value: 0.0,
                    text: format!("{}: row-to-row shading is ignored because {reason}.", a.name.value) });
            }
            geometry.filter(|_| applies).map(|geometry| (geometry, match rows.electrical {
                solarcraft_model::RowShadeElectrical::Linear => None,
                solarcraft_model::RowShadeElectrical::Substrings { rows_per_module } => Some(rows_per_module),
            }, geometry.sky_factor()))
        });
        ah.area_average_shade = (archive.is_some() && ah.archived.is_none()) || (shade.is_some() && ah.shaded.is_none());
        let voltage_factor = if archive.is_none() && shade.is_none() {
            1.0 - a.archived_diode_loss_fraction.unwrap_or(0.0)
        } else { 1.0 };
        if archive.is_some() {
            let treatment = if ah.archived.is_some() { "Saved Visual3D rates drive per-string I–V curves with module-level shading and diffuse residuals." }
                else { "Saved Visual3D shading uses field averages for the current wiring." };
            warnings.push(Note { code: "ARCHIVED_3D_SHADING".into(), subject: a.name.value.clone(), value: 0.0,
                text: treatment.into() });
        }
        let site_shade = a.site_shade.as_ref().or(site_horizon.as_ref()).filter(|shade| archive.is_none()
            && (!w.horizon_applied || matches!(shade, solarcraft_model::horizon::SiteShade::Uniform { .. })));
        let fixed_site_diffuse = site_shade.filter(|_| a.tracking.is_none())
            .map(|shade| shade.isotropic_transmission(a.tilt.value, a.azimuth.value));
        // Townsend monthly snow loss: needs the month's plane-of-array insolation before the hourly pass.
        let townsend_loss = snow_run.as_ref().filter(|run| run.townsend.is_some()).and_then(|run| {
            let (mut poa_wh, mut temp_sum, mut count) = ([0.0f64; 12], [0.0f64; 12], [0u32; 12]);
            for (k, h) in w.hours.iter().enumerate() {
                let sp = &sun[k];
                let (hour_dni, hour_dhi) = split.as_ref().map_or((h.dni, h.dhi), |series| series[k]);
                let (tilt, surface_azimuth) = match a.tracking {
                    Some(tracker) => tracking::plane(tracker, sp, a.tilt.value, a.azimuth.value),
                    None => (a.tilt.value, a.azimuth.value),
                };
                let geo = irr::Geometry { tilt, surface_azimuth, zenith: sp.apparent_zenith, sun_azimuth: sp.azimuth };
                let doy = solarcraft_pv::day_of_year_utc(h.unix_mid as f64) as f64;
                let comp = irr::Components { ghi: h.ghi.max(0.0), dni: hour_dni.max(0.0), dhi: hour_dhi.max(0.0), dni_extra: irr::dni_extra(doy, 1366.1) };
                poa_wh[month_of[k]] += irr::poa(model, &geo, &comp, albedo_by_month[month_of[k]]).global;
                temp_sum[month_of[k]] += h.temp_air;
                count[month_of[k]] += 1;
            }
            let temp = std::array::from_fn(|m| if count[m] > 0 { temp_sum[m] / f64::from(count[m]) } else { 0.0 });
            // For trackers the largest rotation stands for the tilt (Townsend and Powers 2011).
            let tilt = match a.tracking {
                Some(solarcraft_model::tracking::Tracker::SingleAxis { max_rotation_deg, .. }) => max_rotation_deg,
                Some(solarcraft_model::tracking::Tracker::DualAxis { max_tilt_deg, .. }) => max_tilt_deg,
                _ => a.tilt.value,
            };
            run.townsend_loss(tilt, &poa_wh, &temp)
        });
        for (k, h) in w.hours.iter().enumerate() {
            if ai == 0 && k % 876 == 0 && !progress(0.6 * k as f64 / n as f64) { return Err(SimError("cancelled".into())); }
            let sp = &sun[k];
            let raw_ghi = h.ghi.max(0.0);
            let (hour_dni, hour_dhi) = split.as_ref().map_or((h.dni, h.dhi), |series| series[k]);
            let (ghi, dni, dhi) = (raw_ghi * spectral, hour_dni.max(0.0) * spectral, hour_dhi.max(0.0) * spectral);
            let (tilt, surface_azimuth, (iam_sky, iam_gnd)) = match a.tracking.zip(tracking_iam.as_ref()) {
                Some((tracker, optics)) => {
                    let (tilt, surface_azimuth) = tracking::plane(tracker, sp, a.tilt.value, a.azimuth.value);
                    (tilt, surface_azimuth, optics.at(tilt))
                }
                None => (a.tilt.value, a.azimuth.value, fixed_iam),
            };
            let geo = irr::Geometry { tilt, surface_azimuth, zenith: sp.apparent_zenith, sun_azimuth: sp.azimuth };
            let doy = solarcraft_pv::day_of_year_utc(h.unix_mid as f64) as f64;
            let comp = irr::Components { ghi, dni, dhi, dni_extra: irr::dni_extra(doy, 1366.1) };
            let albedo = albedo_by_month[month_of[k]];
            let mut poa = irr::poa(model, &geo, &comp, albedo);
            let aoi = irr::aoi_projection(geo.tilt, geo.surface_azimuth, geo.zenith, geo.sun_azimuth).clamp(-1.0, 1.0).acos().to_degrees();
            let (beam_f, beam_geo, diff_f) = if let Some(s) = &shade {
                (1.0 - f64::from(s.beam_shaded[k]), 1.0 - f64::from(s.beam_area_shaded[k]), s.diffuse_factor)
            } else if let Some(s) = archive {
                let beam = 1.0 - f64::from(s.beam_loss[local_hour[k] as usize]);
                (beam, beam, 1.0 - s.diffuse_loss)
            } else if let Some((rows, substrings, sky)) = &inter_row {
                let geometric = rows.shaded_fraction(surface_azimuth, sp.apparent_zenith, sp.azimuth);
                (1.0 - solarcraft_pv::row_shading::beam_loss(geometric, *substrings), 1.0 - geometric, *sky)
            } else { (1.0, 1.0, 1.0) };
            let (beam_iam, iam_sky, iam_gnd) = if let Some(at_50) = archived_iam_at_50 {
                let b0 = (1.0 - at_50) / (50.0_f64.to_radians().cos().recip() - 1.0);
                (iam::ashrae(aoi, b0), at_50, at_50)
            } else { (iam_beam(aoi), iam_sky, iam_gnd) };
            let mut directional = poa.direct;
            let mut sky_s = poa.sky_diffuse * diff_f;
            let mut ground = poa.ground_diffuse;
            if let Some(site) = site_shade {
                let beam = site.directional_transmission(sp.apparent_elevation, sp.azimuth);
                let sky = fixed_site_diffuse.unwrap_or_else(|| site.isotropic_transmission(tilt, surface_azimuth));
                let circumsolar = irr::directional_sky(model, &geo, &comp).min(poa.sky_diffuse);
                directional *= beam;
                sky_s = ((poa.sky_diffuse - circumsolar) * sky + circumsolar * beam) * diff_f;
                ground *= sky;
            }
            let mut archived_light = None;
            let soil_only = match &rain_soiling {
                Some(RainSoilingRun::Kimber(loss)) => 1.0 - loss[k],
                Some(RainSoilingRun::Hsu(model, rain)) => model.step(&mut hsu_state, rain[k], geo.tilt, 1.0),
                None => f(l.soiling_monthly_pct.map_or(l.soiling_pct.value, |months| months[month_of[k]])),
            };
            let snow_f = match (&snow_run, &townsend_loss) {
                (_, Some(loss)) => {
                    snow_covered = loss[month_of[k]];
                    1.0 - snow_covered
                }
                (Some(run), None) => {
                    snow_covered = run.step(snow_covered, k, poa.global, h.temp_air, geo.tilt);
                    1.0 - run.coverage.dc_loss(snow_covered)
                }
                (None, None) => 1.0,
            };
            let soiling = soil_only * snow_f;
            let (rear_poa, rear_effective, rear_thermal) = if let Some(profile) = rear_profile {
                let irradiance = f64::from(profile.w_m2[local_hour[k] as usize]);
                let effective = irradiance * bifaciality.unwrap_or_default();
                (irradiance, effective, effective)
            } else if let Some((sky_iam, ground_iam)) = rear_iam_at(geo.tilt) {
                let (rear, transmission) = if let Some(rows) = &finite_rows {
                    let beam_horizontal = dni * geo.zenith.to_radians().cos().max(0.0);
                    (solarcraft_pv::bifacial::RearPoa { direct: dni * rows.beam[k], sky: dhi * rows.sky,
                        reflected: albedo * (dhi * rows.ground_diffuse + beam_horizontal * rows.ground_beam[k]) },
                        a.bifacial_rows.map_or(1.0, |rows| 1.0 - rows.mounting_shade))
                } else if let Some((model, transmission)) = &mut row_model {
                    (model.irradiance(&geo, &comp, albedo), *transmission)
                } else { unreachable!("modeled rear source must exist") };
                let incident = transmission * (rear.direct + rear.sky + rear.reflected);
                let absorbed = transmission * (rear.direct * iam_beam(180.0 - aoi) + rear.sky * sky_iam + rear.reflected * ground_iam);
                let effective = absorbed * bifaciality.unwrap_or_default();
                (incident, effective * soiling, effective)
            } else { (0.0, 0.0, 0.0) };
            if let Some((s, baseline)) = archive.and_then(|s| s.diffuse_baseline.map(|baseline| (s, baseline))) {
                let mut sky_directional = irr::directional_sky(model, &geo, &comp).min(poa.sky_diffuse);
                if let (irr::SkyModel::HayDavies, Some(bourges)) = (model, s.bourges_clear_sky) {
                    let day = local_hour[k] / 24 + 1;
                    let (background, sunward) = irr::archived_hay_davies(&geo, &comp, day, bourges);
                    sky_directional = sunward;
                    poa.sky_diffuse = background + sunward;
                    poa.global = poa.direct + poa.sky_diffuse + poa.ground_diffuse;
                }
                directional += sky_directional;
                let base = f64::from(baseline) * 0.01;
                let iso_unshaded = poa.sky_diffuse - sky_directional;
                let residual = (s.diffuse_loss - base).max(0.0);
                let field_transmission = (1.0 - base) * (1.0 - residual);
                sky_s = iso_unshaded * field_transmission;
                ground *= field_transmission;
                archived_light = Some(archived_shading::Light {
                    directional: directional * beam_iam * soiling,
                    isotropic: (iso_unshaded * iam_sky + poa.ground_diffuse * iam_gnd) * (1.0 - base) * soiling,
                    rear: rear_effective, temperature: 0.0,
                });
            }
            let dir_s = directional * if ah.shaded.is_some() { beam_geo } else { beam_f };
            let after_geo = directional * beam_geo + sky_s + ground;
            let after_shade = dir_s + sky_s + ground;
            let diffuse_iam = sky_s * iam_sky + ground * iam_gnd;
            let after_iam = dir_s * beam_iam + diffuse_iam;
            let e_eff = after_iam * soiling + rear_effective;
            for (s, v) in [raw_ghi, ghi, poa.global, after_geo, after_shade, after_iam, after_iam * soil_only, after_iam * soiling, e_eff].into_iter().enumerate() { irr_tot[s] += v * area; }
            if snow_run.is_some() {
                snow_before[month_of[k]] += after_iam * soil_only * area;
                snow_lost[month_of[k]] += after_iam * soil_only * (1.0 - snow_f) * area;
                if ai == 0 && snow_covered > 0.0 { snow_covered_hours += 1; }
            }
            let thermal_poa = poa.global + if modeled_rear { rear_poa } else { 0.0 };
            let tc = match &mut archived_temperature {
                Some(classic) => classic.step(after_iam + rear_thermal, h.temp_air),
                None => {
                    let wind = h.wind.max(0.0);
                    let steady = match temperature_model {
                        CellTemperatureModel::Faiman => temperature::faiman(thermal_poa, h.temp_air, wind, p.simulation.faiman_u0.value, p.simulation.faiman_u1.value),
                        CellTemperatureModel::Noct { noct_c, tau_alpha, wind_correction } =>
                            temperature::noct(thermal_poa, h.temp_air, wind_correction.then_some(wind), *noct_c, module_efficiency, *tau_alpha),
                        CellTemperatureModel::Pvsyst { uc, uv, absorptance } => temperature::pvsyst(thermal_poa, h.temp_air, wind, *uc, *uv, *absorptance, module_efficiency),
                        CellTemperatureModel::Sandia { a, b, delta_t } => temperature::sapm_cell(thermal_poa, h.temp_air, wind, *a, *b, *delta_t),
                    };
                    match thermal_tau_s {
                        Some(tau) => { previous_cell_c = temperature::lag(previous_cell_c, steady, 3600.0, tau); previous_cell_c }
                        None => steady,
                    }
                }
            };
            if let Some(shaded) = &mut ah.shaded {
                shaded.hours[k] = partial_shading::Light { direct: directional * beam_iam * soiling,
                    diffuse: diffuse_iam * soiling + rear_effective, temperature: tc };
            }
            if let (Some(shaded), Some(light)) = (&mut ah.archived, archived_light) {
                shaded.hours[k] = archived_shading::Light { temperature: tc, ..light };
            }
            e_tot[0] += e_eff / 1000.0 * p_stc;
            if e_eff > 0.0 {
                e_tot[1] += module_curve.at(e_eff, 25.0).mpp().2 * n_mod;
                let unadjusted = module_curve.at(e_eff, tc);
                let dp = unadjusted.scale_voltage(voltage_factor);
                e_tot[2] += unadjusted.mpp().2 * n_mod;
                ah.voc[k] = dp.voc();
                ah.params[k] = Some(dp);
            }
            monthly[month_of[k]].ghi_kwh_m2 += raw_ghi * area / 1000.0;
            monthly[month_of[k]].poa_kwh_m2 += poa.global * area / 1000.0;
            irradiation.poa_kwh_m2[month_of[k]] += poa.global / 1000.0;
            irradiation.effective_kwh_m2[month_of[k]] += e_eff / 1000.0;
            if let Some(rear) = &mut irradiation.rear { rear.monthly_kwh_m2[month_of[k]] += rear_poa / 1000.0; }
            hourly.poa_w_m2[k] += (poa.global * area) as f32;
            hourly.t_cell_c[k] += (tc * area) as f32;
        }
        if let Some(sh) = &shade {
            let text = if sh.scene {
                let treatment = match &ah.shaded {
                    Some(shaded) if shaded.half_cell => "parallel half-cell substrings with shared bypass diodes",
                    Some(_) => "string I–V curves with explicit bypass diodes",
                    None => "field-average electrical approximation",
                };
                format!("{}: near shading from the 3D scene ({} occluding objects, {} substrings per module, diffuse sky-view factor {:.3}). Electrical treatment: {treatment}.", a.name.value, sh.obstacles, sh.diodes, sh.diffuse_factor)
            } else {
                let treatment = match &ah.shaded {
                    Some(shaded) if shaded.half_cell => "parallel half-cell substrings and shared bypass diodes",
                    Some(_) => "string I–V curves and explicit bypass diodes",
                    None => "roof-average electrical approximation",
                };
                let routing = if ah.shaded.is_some() { " Installed modules and string membership follow roof placement order and electrical string lengths." } else { "" };
                format!("{}: near shading from {} roof obstacle(s), diffuse sky-view factor {:.3}. Electrical treatment: {treatment}.{routing}", a.name.value, sh.obstacles, sh.diffuse_factor)
            };
            warnings.push(Note { code: if sh.scene { "SCENE_SHADING".into() } else { "NEAR_SHADING".into() }, subject: a.name.value.clone(), value: sh.obstacles as f64, text });
        }
        arr_hours.insert(a.id.clone(), ah);
        array_irradiation.push(irradiation);
    }
    if area_tot <= 0.0 { return Err(SimError("no modules assigned to inverters".into())); }

    // 2. Per inverter unit and MPPT: tracker operating point, DC losses, inverter.
    let dc_chain = f(l.module_quality_pct.value) * f(l.lid_pct.value) * f(l.mismatch_pct.value);
    let dc_wire = wiring::Delivery { fixed_pct: l.dc_wiring_pct.value, hourly_pct: p.hourly_cables.dc_pct, availability: 1.0 };
    let ac_wire = wiring::Delivery { fixed_pct: l.ac_wiring_pct.value, hourly_pct: p.hourly_cables.ac_pct, availability: f(l.availability_pct.value) };
    let routed = wiring::Routed::new(p, &elec).map_err(SimError)?;
    hourly.routed_cable_wh = vec![vec![0.0; n]; routed.labels.len()];
    let mut unit_inputs = vec![];
    let mut unit_results = vec![];
    let mut ac_kw = 0.0;
    let mut p_independent_wh = 0.0;
    let mut nonlinear_hours = 0;
    let mut route_offsets = std::collections::HashMap::<(&str, u32), usize>::new();
    let nu = elec.inverters.len().max(1);
    // Module-level units: the aggregate of identical microinverters is simulated as one scaled inverter.
    let micro_specs: Vec<Option<solarcraft_model::equipment::InverterSpec>> = elec.inverters.iter().map(|u| {
        let base = p.library.inverter(&u.inverter_id)?;
        solarcraft_model::derive::module_level_unit_count(base, u).map(|units| base.scaled(f64::from(units.max(1))))
    }).collect();
    let mut micro_archived_notes = std::collections::BTreeSet::new();
    for (ui, u) in elec.inverters.iter().enumerate() {
        let inv = p.library.inverter(&u.inverter_id).ok_or_else(|| SimError("inverter missing".into()))?;
        let inv = micro_specs[ui].as_ref().unwrap_or(inv);
        let micro = micro_specs[ui].is_some();
        let unit_ac_wire = routed.ac_delivery(ac_wire, &u.id, inv.pac_max_w);
        ac_kw += inv.pac_max_w / 1000.0;
        let mut dc = vec![0.0f64; n];
        let mut before_wiring = vec![0.0f64; n];
        let mut after_wiring = vec![0.0f64; n];
        let mut ur = UnitResult { id: u.id.clone(), name: u.name.clone(), inverter_id: inv.id.clone(), ac_kw: inv.pac_max_w / 1000.0, ..Default::default() };
        // Trackers: interconnected MPPT inputs act as one tracker (parallel), the rest singly.
        let mut trackers: Vec<Vec<usize>> = u.interconnected.iter().filter(|g| !g.is_empty()).cloned().collect();
        for mi in 0..u.mppts.len() { if !trackers.iter().any(|g| g.contains(&mi)) { trackers.push(vec![mi]); } }
        trackers.sort_by_key(|g| g[0]);
        let mut vw = vec![0.0f64; n]; // Σ V·P for the power-weighted unit voltage
        for members in &trackers {
            let inputs = || members.iter().filter_map(|&mi| u.mppts.get(mi).map(|input| (mi, input)));
            let groups_with_keys: Vec<_> = inputs().flat_map(|(mi, input)| {
                input.iter().enumerate().map(move |(gi, group)| ((u.id.as_str(), mi, gi), group))
            }).collect();
            let groups: Vec<_> = groups_with_keys.iter().map(|&(_, group)| group).collect();
            if groups.is_empty() { continue; }
            let composite = !micro && groups.iter().any(|g| g.series_chain.is_some() || g.optimizer.is_some());
            let offsets: std::collections::HashMap<_, _> = groups_with_keys.iter().map(|&(key, group)| {
                let start = route_offsets.entry((&group.array_id, group.modules_per_string)).or_default();
                let old = *start;
                *start += group.strings as usize;
                (key, old)
            }).collect();
            let strings: Vec<_> = if composite {
                inputs().flat_map(|(mi, input)| {
                    solarcraft_model::plant::physical_strings(input).into_iter().map(move |positions| {
                        positions.into_iter().map(|gi| {
                            let group = &input[gi];
                            let item = p.arrays.iter().find(|a| a.id == group.array_id)
                                .and_then(|a| p.library.module(&a.module_id.value));
                            let bypass = item.map_or(1.5, |m| f64::from(m.bypass_diodes.unwrap_or(3).max(1))
                                * m.bypass_diode_voltage_v.unwrap_or(0.5).clamp(0.05, 2.0));
                            ((u.id.as_str(), mi, gi), group, bypass)
                        }).collect::<Vec<_>>()
                    }).collect::<Vec<_>>()
                }).collect()
            } else { vec![] };
            let mi = members[0];
            let circuit_links = routed.dc.get(&(u.id.clone(), mi));
            let mut mr = MpptResult { index: mi as u32 + 1, ..Default::default() };
            mr.strings = groups.iter().map(|g| format!("{} × {} ({})", g.strings, g.modules_per_string, p.arrays.iter().find(|a| a.id == g.array_id).map_or(g.array_id.clone(), |a| a.name.value.clone()))).collect::<Vec<_>>().join(" + ");
            if composite {
                mr.strings = strings.iter().map(|chain| format!("{} × [{}]", chain[0].1.strings, chain.iter().map(|&(_, g, _)| {
                    let area = p.arrays.iter().find(|a| a.id == g.array_id).map_or(&g.array_id, |a| &a.name.value);
                    let optimizer = g.optimizer.as_ref().map_or("", |o| o.model.as_str());
                    format!("{} {} {optimizer}", g.modules_per_string, area).trim().to_owned()
                }).collect::<Vec<_>>().join(" in series with "))).collect::<Vec<_>>().join(" || ");
                if groups.iter().any(|g| arr_hours.get(&g.array_id).is_some_and(|a| a.area_average_shade)) {
                    warnings.push(Note { code: "COMPOSITE_STRING_SHADE_AVERAGE".into(), subject: u.name.clone(), value: 0.0,
                        text: "Series or optimizer segments without a verified physical shade route use area-average irradiance.".into() });
                }
            }
            if members.len() > 1 { mr.strings = format!("MPPT {} interconnected: {}", members.iter().map(|m| (m + 1).to_string()).collect::<Vec<_>>().join("+"), mr.strings); }
            mr.stc_kw = groups.iter().filter_map(|g| { let a = p.arrays.iter().find(|a| a.id == g.array_id)?; let m = p.library.module(&a.module_id.value)?; Some(g.strings as f64 * g.modules_per_string as f64 * m.pmp_stc() / 1000.0) }).sum();
            ur.stc_kw += mr.stc_kw;
            // Combined limits: common voltage window, summed current and power.
            let ins: Vec<_> = members.iter().map(|&m| inv.input(m)).collect();
            let v_min = ins.iter().map(|i| i.v_min).fold(f64::MIN, f64::max);
            let v_max = ins.iter().map(|i| i.v_max).fold(f64::MAX, f64::min);
            // Each module of a module-level unit has its own input: the limits are those of one input.
            let i_max: f64 = if micro { ins[0].i_max } else { ins.iter().map(|i| i.i_max).sum() };
            let tracker_rating = inv.tracker_dc_rating(i_max);
            let p_max: f64 = if micro { ins[0].p_max_w.unwrap_or(f64::INFINITY) }
                else if ins.iter().all(|i| i.p_max_w.is_some()) { ins.iter().filter_map(|i| i.p_max_w).sum() } else { f64::INFINITY };
            let mut native_composite_hours = 0;
            // Per-array lifetime degradation (SIM-013): keep this tracker's DC series and its arrays' STC weights.
            let mut tracker_dc: Vec<f64> = if per_array_lifetime { vec![0.0; n] } else { vec![] };
            for k in 0..n {
                if k % 2190 == 0 && !progress(0.6 + 0.3 * (ui as f64 + k as f64 / n as f64) / nu as f64) { return Err(SimError("cancelled".into())); }
                let state = |g: &solarcraft_model::plant::StringGroup| {
                    let ah = arr_hours.get(&g.array_id)?;
                    let dp = ah.params[k].as_ref()?;
                    Some(electrical::StringState { params: dp, voc_module: ah.voc[k], modules: g.modules_per_string as f64, strings: g.strings as f64 })
                };
                let resolved = |g: &solarcraft_model::plant::StringGroup| arr_hours.get(&g.array_id)
                    .and_then(|ah| ah.shaded.as_ref()).filter(|shaded| shaded.active(k));
                let archived = |g: &solarcraft_model::plant::StringGroup| arr_hours.get(&g.array_id)
                    .and_then(|ah| ah.archived.as_ref()).filter(|shaded| shaded.active(k, local_hour[k] as usize));
                let t = if micro {
                    // Every module has its own tracker: no string mismatch and no string voltage window.
                    nonlinear_hours += usize::from(groups.iter().any(|group| resolved(group).is_some() || archived(group).is_some()));
                    let mut total = electrical::TrackerPoint::default();
                    for &(key, group) in &groups_with_keys {
                        if let Some(shaded) = resolved(group) {
                            for copy in 0..group.strings as usize {
                                for (curve, count) in shaded.module_curves(k, key, group.modules_per_string, offsets[&key], group.strings as usize, copy) {
                                    if let Some(curve) = curve {
                                        total.add_independent(&electrical::operate_curves(&[(curve, 1.0)], v_min, v_max, i_max, p_max), f64::from(count));
                                    }
                                }
                            }
                        } else if let Some(saved) = archived(group) {
                            // Saved string curves cannot be split into modules: each string keeps its internal mismatch.
                            micro_archived_notes.insert(u.name.clone());
                            for (curve, copies) in saved.curves(k, local_hour[k] as usize, group.modules_per_string, key) {
                                total.add_independent(&electrical::operate_curves(&[(curve, 1.0)], 0.0, f64::INFINITY, f64::INFINITY, f64::INFINITY), copies);
                            }
                        } else if let Some(state) = state(group) {
                            let one = electrical::StringState { params: state.params, voc_module: state.voc_module, modules: 1.0, strings: 1.0 };
                            total.add_independent(&electrical::operate_limited(&[one], v_min, v_max, i_max, p_max), f64::from(group.strings * group.modules_per_string));
                        }
                    }
                    total.finish_independent();
                    total
                } else if composite {
                    let mut available = 0.0;
                    let mut curves = Vec::new();
                    let mut nonlinear = false;
                    let mut native = false;
                    for chain in &strings {
                        let active: Vec<_> = chain.iter().map(|&(_, group, _)| (resolved(group), archived(group))).collect();
                        let copies = chain[0].1.strings;
                        let detailed = active.iter().any(|(local, saved)| local.is_some() || saved.is_some());
                        native |= active.iter().any(|(local, _)| local.is_some());
                        nonlinear |= detailed;
                        let (iterations, multiplicity) = if detailed { (copies, 1.0) } else { (1, f64::from(copies)) };
                        for copy in 0..iterations {
                            let profiles: Vec<_> = chain.iter().zip(&active).map(|(&(key, group, _), &(local, saved))| {
                                if let Some(a) = local {
                                    Some(a.module_curves(k, key, group.modules_per_string, offsets[&key], group.strings as usize, copy as usize))
                                } else {
                                    saved.map(|a| a.module_curves(k, local_hour[k] as usize, key, copy as usize))
                                }
                            }).collect();
                            let mut segments = Vec::new();
                            for (&(_, group, bypass_drop), modules) in chain.iter().zip(&profiles) {
                                let optimizer = group.optimizer.as_ref();
                                if let Some(modules) = modules {
                                    segments.extend(modules.iter().map(|(curve, count)| electrical::SeriesSegment {
                                        module: curve.as_ref().map(electrical::ModuleIv::Shaded),
                                        modules: f64::from(*count), bypass_drop, optimizer,
                                    }));
                                } else {
                                    segments.push(electrical::SeriesSegment {
                                        module: state(group).map(|state| electrical::ModuleIv::Uniform(state.params)),
                                        modules: f64::from(group.modules_per_string), bypass_drop, optimizer,
                                    });
                                }
                            }
                            available += segments.iter().map(|s| s.module.map_or(0.0, electrical::ModuleIv::max_power) * s.modules)
                                .sum::<f64>() * multiplicity;
                            if let Some(curve) = electrical::series_curve(&segments) {
                                curves.push((curve, multiplicity));
                            }
                        }
                    }
                    nonlinear_hours += usize::from(nonlinear);
                    native_composite_hours += usize::from(native);
                    let mut point = electrical::operate_curves(&curves, v_min, v_max, i_max, p_max);
                    point.p_independent = point.p_independent.max(available);
                    point
                } else if groups.iter().any(|group| resolved(group).is_some() || archived(group).is_some()) {
                    nonlinear_hours += 1;
                    let mut curves = vec![];
                    for &(key, group) in &groups_with_keys {
                        if let Some(shaded) = resolved(group) {
                            curves.extend(shaded.curves(k, key, group.modules_per_string, offsets[&key], group.strings as usize));
                        } else if let Some(shaded) = archived(group) {
                            curves.extend(shaded.curves(k, local_hour[k] as usize, group.modules_per_string, key));
                        } else if let Some(state) = state(group) {
                            curves.push((electrical::IvCurve::uniform(&state), state.strings));
                        }
                    }
                    electrical::operate_curves(&curves, v_min, v_max, i_max, p_max)
                } else {
                    let states: Vec<_> = groups.iter().filter_map(|&g| state(g)).collect();
                    electrical::operate_limited(&states, v_min, v_max, i_max, p_max)
                };
                p_independent_wh += t.p_independent;
                e_tot[3] += t.p_combined;
                e_tot[4] += t.p_operating;
                if t.window_limited { mr.limited_hours += 1; }
                mr.mismatch_kwh += (t.p_independent - t.p_combined) / 1000.0;
                mr.limit_loss_kwh += (t.p_combined - t.p_operating) / 1000.0;
                before_wiring[k] += t.p_operating;
                let raw = t.p_operating * dc_chain;
                let wired = if let Some(links) = circuit_links {
                    let squared_current = |link: &wiring::Link| (raw / if t.v_operating > 0.0 { t.v_operating } else { link.design_voltage }).powi(2);
                    let loss: f64 = links.iter().map(|link| link.resistance * squared_current(link)).sum();
                    let scale = if loss > 0.0 { (0.45 * raw / loss).min(1.0) } else { 1.0 };
                    for link in links {
                        hourly.routed_cable_wh[link.index][k] = (link.resistance * squared_current(link) * scale) as f32;
                    }
                    raw - loss * scale
                } else { dc_wire.after_wire(raw, mr.stc_kw * 1000.0) };
                let d = inv.adapted_tracker_dc(wired, tracker_rating);
                if per_array_lifetime { tracker_dc[k] = d; }
                after_wiring[k] += wired;
                mr.dc_kwh += d / 1000.0;
                dc[k] += d;
                vw[k] += t.v_operating * d;
            }
            if native_composite_hours > 0 {
                let explicit = groups.iter().filter_map(|group| arr_hours.get(&group.array_id)?.shaded.as_ref())
                    .all(|layout| layout.routes.explicit());
                warnings.push(Note { code: "COMPOSITE_STRING_SHADE_GEOMETRY".into(),
                    subject: format!("{} MPPT {}", u.name, mi + 1), value: native_composite_hours as f64,
                    text: if explicit { "Scene substring shading drives the series and optimizer curves through explicit MPPT assignments." }
                        else { "Scene or roof substring shading drives the series and optimizer curves. Some segment memberships follow the layout's string order." }.into() });
            }
            if mr.limited_hours > 0 { warnings.push(Note { code: "MPP_WINDOW_HOURS".into(), subject: format!("{} MPPT {}", u.name, mi + 1), value: mr.limited_hours as f64, text: format!("{} MPPT {}: {} h limited by the MPP voltage window or input current", u.name, mi + 1, mr.limited_hours) }); }
            ur.mppts.push(mr);
            if per_array_lifetime {
                let weights: Vec<(String, f64)> = groups.iter().map(|g| {
                    let kw = p.arrays.iter().find(|a| a.id == g.array_id).and_then(|a| p.library.module(&a.module_id.value))
                        .map_or(0.0, |m| g.strings as f64 * g.modules_per_string as f64 * m.pmp_stc());
                    (g.array_id.clone(), kw)
                }).collect();
                tracker_series.entry(u.id.clone()).or_default().push((weights, tracker_dc));
            }
        }
        if micro_archived_notes.remove(&u.name) {
            warnings.push(Note { code: "MICRO_ARCHIVED_SHADE".into(), subject: u.name.clone(), value: 0.0,
                text: "Saved string shading cannot be split into modules; each string keeps its internal mismatch in the module-level model.".into() });
        }
        let v_dc: Vec<f64> = (0..n).map(|k| if dc[k] > 0.0 { vw[k] / dc[k] } else { 0.0 }).collect();
        // PV-only inverter chain for the loss ledger.
        for k in 0..n {
            let q = before_wiring[k];
            let qual = q * f(l.module_quality_pct.value);
            let lid = qual * f(l.lid_pct.value);
            let mm = lid * f(l.mismatch_pct.value);
            let dcw = dc[k];
            let wired = after_wiring[k];
            hourly.dc_cable_wh[k] += (mm - wired).max(0.0) as f32;
            let vk = Some(v_dc[k]).filter(|v| *v > 0.0);
            let (unclipped, clipped) = if dcw > 0.0 {
                let (ac, used) = energy::inverter_ac_capped(inv, dcw, vk, if inv.temperature_derating.is_empty() { inv.pac_max_w } else { inv.ac_limit_at(w.hours[k].temp_air) });
                if threshold_booking && used <= 0.0 && inv.start_power_w.is_some_and(|start| dcw < start) { threshold_total += dcw; }
                (if used > 0.0 { dcw * inv.efficiency_v(dcw, vk) } else { 0.0 }, ac)
            } else { (0.0, 0.0) };
            let night = if dcw > 0.0 { clipped } else { -inv.night_w };
            let acw = unit_ac_wire.after_wire(night, inv.pac_max_w);
            let avail = acw * f(l.availability_pct.value);
            for (s, v) in [qual, lid, mm, wired, wired, dcw, unclipped, clipped, night, acw, avail, avail].into_iter().enumerate() { e_tot[5 + s] += v; }
            ur.dc_kwh += dcw / 1000.0; ur.ac_kwh += avail.max(0.0) / 1000.0; ur.clipped_kwh += (unclipped - clipped) / 1000.0;
            monthly[month_of[k]].dc_kwh += dcw / 1000.0;
            monthly[month_of[k]].ac_kwh += avail / 1000.0;
            ur.monthly_net_ac_kwh[month_of[k]] += avail / 1000.0;
            hourly.dc_w[k] += dcw as f32;
            hourly.ac_w[k] += avail as f32;
        }
        ur.dc_ac_ratio = if ur.ac_kw > 0.0 { ur.stc_kw / ur.ac_kw } else { 0.0 };
        unit_results.push(ur);
        unit_inputs.push((u.id.clone(), inv, dc, v_dc));
    }
    for m in &mut monthly { m.ghi_kwh_m2 /= area_tot; m.poa_kwh_m2 /= area_tot; }
    for v in &mut hourly.poa_w_m2 { *v /= area_tot as f32; }
    for v in &mut hourly.t_cell_c { *v /= area_tot as f32; }

    // 3. Consumption, storage and grid.
    let no_shared_load = p.workflow.system.islanded() && !p.island_clusters.is_empty()
        && p.island_clusters.iter().all(|c| c.load.is_some());
    let profile: Vec<f64> = match (&p.loads.profile, load_series) {
        _ if no_shared_load => vec![0.0; n],
        (solarcraft_model::plant::LoadProfile::None, _) => vec![0.0; 8760],
        (solarcraft_model::plant::LoadProfile::Synthetic { profile }, _) => loads::synthetic(*profile, p.loads.annual_kwh, p.site.latitude.value),
        (solarcraft_model::plant::LoadProfile::Series { .. }, Some(s)) => loads::hourly_from_series(s).map_err(SimError)?,
        (solarcraft_model::plant::LoadProfile::Series { name, .. }, None) => return Err(SimError(format!("load series '{name}' is missing from the project file"))),
    };
    let mut load_w: Vec<f64> = schedule_hour.iter().map(|&h| profile[h as usize % profile.len()]).collect();
    for (i, consumer) in p.consumer_loads.iter().enumerate() {
        use solarcraft_model::plant::LoadProfile;
        let profile = match &consumer.profile {
            LoadProfile::None => vec![0.0; 8760],
            LoadProfile::Synthetic { profile } => loads::synthetic(*profile, consumer.annual_kwh, p.site.latitude.value),
            LoadProfile::Series { values, name, .. } => {
                let data = consumer_series.get(i).and_then(Option::as_deref).filter(|rows| rows.len() == *values)
                    .ok_or_else(|| SimError(format!("Consumer '{}' has a missing or incomplete load series '{name}'.", consumer.name)))?;
                loads::hourly_from_series(data).map_err(SimError)?
            }
        };
        let wh = schedule_hour.iter().map(|&h| profile[h as usize]).zip(&mut load_w).map(|(extra, total)| {
            *total += extra;
            extra as f32
        }).collect();
        hourly.consumer_loads.push(ConsumerLoadHours { id: consumer.id.clone(), name: consumer.name.clone(), wh });
    }
    let mut reference_load = load_w.clone();
    let mut reference_heating = vec![];
    let mut reference_ev = vec![];
    let mut heat_store = None;
    let units: Vec<energy::UnitInput> = unit_inputs.iter().map(|(id, spec, dc, v)| energy::UnitInput { id, spec, dc_w: dc.clone(), v_dc: v.clone(), ac_cap_w: derating_caps(spec, &w.hours) }).collect();
    // Battery-first priority: a preliminary ledger without the thermal store fixes the battery charge
    // from PV, and the store sees only the surplus left after it.
    let store_pv: Vec<f32> = match &p.heat_store {
        Some(tank) if tank.battery_first && p.heating.is_some() && !p.workflow.system.islanded() && p.storage_banks().next().is_some() => {
            let first = energy::dispatch_bus(p, &units, &load_w, &local_hour, ac_wire, energy::VehiclePower::default(), &routed).map_err(SimError)?;
            hourly.ac_w.iter().zip(&first.flows.batt_charge).zip(&first.flows.batt_charge_grid)
                .map(|((&pv, &charge), &grid)| (pv - (charge - grid).max(0.0)).max(0.0)).collect()
        }
        _ => hourly.ac_w.clone(),
    };
    let heating = p.heating.as_ref().map(|config| {
        let (series, reference, result) = if let Some(tank) = &p.heat_store {
            let temperatures: Vec<_> = w.hours.iter().map(|h| h.temp_air).collect();
            let facades = tank.controls.as_ref().and_then(|controls| controls.space.as_ref())
                .filter(|schedule| schedule.building_gains.is_some())
                .map(|_| flexible::facade_irradiance(w, &sun, &local_hour, &albedo_by_month));
            let run = flexible::thermal_store_with_facades(config, tank, &temperatures, &local_hour, &load_w, &store_pv, facades.as_deref());
            let reference = flexible::thermal_store_with_facades(config, tank, &temperatures, &local_hour, &reference_load,
                &vec![0.0; n], facades.as_deref());
            heat_store = Some(run.result);
            hourly.heat_store_kwh = run.stored;
            hourly.tank_top_c = run.top_c;
            hourly.tank_bottom_c = run.bottom_c;
            (run.electrical, reference.electrical, run.demand)
        } else {
            let (series, result) = demand::heating(config, w.hours.iter().map(|h| h.temp_air));
            (series.clone(), series, result)
        };
        for (load, extra) in load_w.iter_mut().zip(&series) { *load += f64::from(*extra); }
        for (load, &extra) in reference_load.iter_mut().zip(&reference) { *load += f64::from(extra); }
        if !p.tariff.consumer_rates.is_empty() { reference_heating = reference; }
        hourly.heating_wh = series;
        result
    });
    let cooling = p.plant_extras.cooling.as_ref().map(|config| {
        let temperatures: Vec<f64> = w.hours.iter().map(|h| h.temp_air).collect();
        let (series, mut result) = sysext::cooling(config, &temperatures, |k| schedule_hour[k] % 24);
        for ((load, reference), &extra) in load_w.iter_mut().zip(&mut reference_load).zip(&series) {
            *load += f64::from(extra);
            *reference += f64::from(extra);
        }
        result.hourly_wh = series;
        result
    });
    let ev = p.ev.as_ref().filter(|_| p.fleet.is_none()).map(|config| {
        let surplus: Vec<_> = hourly.ac_w.iter().zip(&load_w).map(|(&pv, &load)| (f64::from(pv) - load).max(0.0)).collect();
        let (series, result) = demand::charging(config, &local_hour, &surplus);
        for ((load, reference), extra) in load_w.iter_mut().zip(&mut reference_load).zip(&series) {
            *load += f64::from(*extra);
            *reference += f64::from(*extra);
        }
        if !p.tariff.consumer_rates.is_empty() { reference_ev.clone_from(&series); }
        hourly.ev_wh = series;
        result
    });
    let mut vehicle_export = vec![];
    let mut fleet = p.fleet.as_ref().map(|config| {
        let outage: std::collections::HashSet<_> = p.storage_banks().flat_map(|s| &s.outages)
            .flat_map(|o| (0..o.hours.min(8760)).map(|h| (o.start_hour + h) % 8760)).collect();
        let online: Vec<_> = local_hour.iter().map(|h| !outage.contains(h)).collect();
        let bidirectional = p.grid.feed_in != solarcraft_model::plant::FeedIn::Full;
        let run = flexible::fleet(config, &local_hour, &load_w, &hourly.ac_w, &online, bidirectional, p.grid.export_limit_kw.map(|limit| limit * 1000.0));
        let reference = flexible::fleet(config, &local_hour, &reference_load, &vec![0.0; n], &online, false, None);
        for (load, extra) in load_w.iter_mut().zip(&run.charge) { *load += f64::from(*extra); }
        for (load, &extra) in reference_load.iter_mut().zip(&reference.charge) { *load += f64::from(extra); }
        if !p.tariff.consumer_rates.is_empty() { reference_ev = reference.charge; }
        hourly.ev_wh = run.charge;
        hourly.ev_discharge_wh = run.discharge;
        vehicle_export = run.export;
        hourly.fleet_soc_pct = run.soc;
        run.result
    });
    let mut clusters = vec![];
    let mut lifetime_table: Option<lifetime::LifetimeResult> = None;
    let mut lifetime_factors: Option<lifetime::YieldFactors> = None;
    let mut ledger: Option<subhourly::LedgerComparison> = None;
    let en = if p.workflow.system.islanded() && !p.island_clusters.is_empty() {
        let run = islands::simulate(p, &units, &load_w, &local_hour, ac_wire, &routed, island_series).map_err(SimError)?;
        clusters = run.clusters;
        hourly.cluster_unserved_wh = run.unserved_wh;
        hourly.cluster_load_wh = run.requested_wh;
        hourly.cluster_soc_pct = run.soc_pct;
        let years = p.economics.horizon_years.min(60);
        if let (Some(settings), true) = (p.simulation.lifetime.as_ref(), years > 0) {
            let engine = |aged: &solarcraft_model::Project, scaled: &[energy::UnitInput]| {
                islands::simulate(aged, scaled, &load_w, &local_hour, ac_wire, &routed, island_series).map(|run| run.energy.balance)
            };
            let (table, _) = lifetime_run(p, settings, years, &units, &tracker_series, &run.energy.balance, &engine).map_err(SimError)?;
            lifetime_table = Some(table);
        }
        run.energy
    } else {
        let optimized = p.storage.as_ref().is_some_and(|s| s.strategy.optimized.is_some());
        let dispatch_prices = optimized.then(|| {
            let mut tariff = p.tariff.clone();
            tariff.phases.clear();
            if p.tariff.dynamic.is_some() { tariff.spot = prices.clone(); }
            energy::DispatchPrices::from_tariff(&tariff, &schedule_hour)
        });
        let ambient_c: Vec<f32> = if p.storage_banks().any(|st| st.strategy.effects.is_some()) { w.hours.iter().map(|h| h.temp_air as f32).collect() } else { vec![] };
        let ev = energy::VehiclePower { site: &hourly.ev_discharge_wh, grid: &vehicle_export, prices: dispatch_prices.as_ref(), ambient_c: &ambient_c, step_h: 0.0 };
        let en = energy::dispatch_bus(p, &units, &load_w, &local_hour, ac_wire, ev, &routed).map_err(SimError)?;
        let years = p.economics.horizon_years.min(60);
        if let (Some(settings), true) = (p.simulation.lifetime.as_ref(), years > 0) {
            let engine = |aged: &solarcraft_model::Project, scaled: &[energy::UnitInput]| {
                let vehicles = energy::VehiclePower { site: &hourly.ev_discharge_wh, grid: &vehicle_export, prices: dispatch_prices.as_ref(), ambient_c: &ambient_c, step_h: 0.0 };
                energy::dispatch_bus(aged, scaled, &load_w, &local_hour, ac_wire, vehicles, &routed).map(|run| run.balance)
            };
            let (table, factors) = lifetime_run(p, settings, years, &units, &tracker_series, &en.balance, &engine).map_err(SimError)?;
            lifetime_table = Some(table);
            // Island finance does not use per-year factors.
            if !p.workflow.system.islanded() { lifetime_factors = Some(factors); }
        }
        if let Some(cfg) = p.simulation.sub_hourly.as_ref().filter(|c| c.full_ledger) {
            let inputs = subhourly::LedgerInputs { units: &units, load_w: &load_w, local_hour: &local_hour, ac: ac_wire, routed: &routed,
                ev_site: &hourly.ev_discharge_wh, ev_grid: &vehicle_export, ambient_c: &ambient_c };
            match subhourly::full_ledger(p, w, cfg, &inputs, &en) {
                Ok(result) => ledger = Some(result),
                Err(reason) => warnings.push(Note { code: "SUB_HOURLY_LEDGER".into(), subject: String::new(), value: 0.0, text: reason }),
            }
        }
        en
    };
    if let Some(result) = &mut fleet {
        result.v2h_kwh = en.balance.ev_to_load_kwh;
        result.v2g_kwh = en.balance.ev_to_grid_kwh;
        let flows = &en.flows;
        result.pv_kwh = hourly.ev_wh.iter().zip(&flows.load).zip(&flows.pv_to_load)
            .map(|((&ev, &load), &pv)| f64::from(ev).min((f64::from(pv) - f64::from(load - ev)).max(0.0))).sum::<f64>() / 1000.0;
        result.pv_share_pct = if result.charge_kwh > 0.0 { 100.0 * result.pv_kwh / result.charge_kwh } else { 0.0 };
        hourly.ev_discharge_wh = en.flows.ev_to_load.iter().zip(&en.flows.ev_to_grid).map(|(site, grid)| site + grid).collect();
    }
    for (&idx, series) in &en.flows.routed_ac_wh { hourly.routed_cable_wh[idx].clone_from(series); }
    let routed_cables = routed.labels.into_iter().zip(&hourly.routed_cable_wh).map(|(label, series)| wiring::CircuitResult {
        label, loss_kwh: series.iter().map(|&w| f64::from(w)).sum::<f64>() / 1000.0,
    }).collect();
    progress(0.95);
    let mut sub_hourly = p.simulation.sub_hourly.as_ref().and_then(|cfg| subhourly::run(p, w, cfg, &hourly.ac_w, &load_w, &month_of, ac_kw, (en.balance.self_consumption_rate, en.balance.autarky)));
    if let (Some(sub), Some(full)) = (sub_hourly.as_mut(), ledger.take()) { sub.ledger = Some(full); }
    if p.simulation.sub_hourly.is_some() && sub_hourly.is_none() {
        warnings.push(Note { code: "SUB_HOURLY_UNSUPPORTED".into(), subject: String::new(), value: 0.0,
            text: "The sub-hourly check is not available for off-grid systems or full feed-in.".into() });
    }
    if p.simulation.lifetime.is_some() && lifetime_table.is_none() {
        warnings.push(Note { code: "LIFETIME_UNSUPPORTED".into(), subject: String::new(), value: 0.0,
            text: "The lifetime energy table needs an economic horizon of at least one year.".into() });
    }

    // 4. Bills and cash flow.
    let island_finance = if p.workflow.system.islanded() { finance::island_cost(p, dc_kwp, &en.balance, &clusters) } else { None };
    let fin = if p.workflow.system.islanded() {
        warnings.push(Note { code: "ISLAND_FINANCE".into(), subject: String::new(), value: 0.0,
            text: "Off-grid results include unserved demand and generator fuel. Grid-tariff ROI is unavailable for this system.".into() });
        None
    } else {
        let battery_kwh = p.storage_banks().filter_map(|s| p.library.battery(&s.battery_id)
            .map(|b| b.capacity_kwh * f64::from(s.units))).sum();
        let load_f32: Vec<f32> = reference_load.iter().map(|&x| x as f32).collect();
        let base_load_kwh = match &p.loads.profile {
            solarcraft_model::plant::LoadProfile::None => 0.0,
            solarcraft_model::plant::LoadProfile::Synthetic { .. } => p.loads.annual_kwh,
            solarcraft_model::plant::LoadProfile::Series { .. } => load_series.unwrap_or_default().iter().sum(),
        };
        let annual_load_kwh = base_load_kwh + ev.as_ref().map_or(0.0, |r| r.electrical_kwh)
            + heating.as_ref().map_or(0.0, |r| r.pump_electric_kwh + r.backup_kwh)
            + cooling.as_ref().map_or(0.0, |r| r.electric_kwh)
            + fleet.as_ref().map_or(0.0, |r| r.charge_kwh)
            + hourly.consumer_loads.iter().flat_map(|c| &c.wh).map(|&wh| f64::from(wh) / 1000.0).sum::<f64>();
        let price = |tariff: &solarcraft_model::plant::Tariff| {
            if tariff.consumer_rates.is_empty() {
                let zero = vec![0.0; n];
                let mut without = finance::bill(tariff, &load_f32, &zero, &schedule_hour);
                let mut with = finance::bill_with_meter_basis(tariff, &en.flows.import, &en.flows.export, &schedule_hour,
                     finance::consumers::production(tariff, &en.flows), &en.flows.load);
                // Demand on 15 or 30-minute peaks when the metered load series is that fine (ECO-003).
                let native = match (&p.loads.profile, load_series) {
                    (solarcraft_model::plant::LoadProfile::Series { step_minutes, .. }, Some(s)) => Some(finance::subhourly_demand::Native { kwh: s, step_minutes: *step_minutes }),
                    _ => None,
                };
                // Net-metering bills take demand from the same monthly import peaks, so the rebill applies to them too.
                if let Some(interval) = finance::subhourly_demand::interval_for(tariff, native) {
                    let native = native.unwrap();
                    finance::subhourly_demand::rebill(tariff, &mut without, &finance::subhourly_demand::monthly_peaks(interval, native, &schedule_hour, &load_f32, &load_f32));
                    finance::subhourly_demand::rebill(tariff, &mut with, &finance::subhourly_demand::monthly_peaks(interval, native, &schedule_hour, &en.flows.load, &en.flows.import));
                }
                (without, with, vec![])
            } else {
                use finance::consumers::Demand;
                use solarcraft_model::plant::Consumer;
                let demands: Vec<_> = [
                    Demand { consumer: Consumer::Heating, actual: &hourly.heating_wh, reference: &reference_heating },
                    Demand { consumer: Consumer::ElectricVehicles, actual: &hourly.ev_wh, reference: &reference_ev },
                ].into_iter().chain(hourly.consumer_loads.iter().map(|load| Demand {
                    consumer: Consumer::Custom(load.id.clone()), actual: &load.wh, reference: &load.wh,
                })).collect();
                // The metered base load stays on the site meter, so its 15 or 30-minute peaks bill that meter (ECO-003).
                let native = match (&p.loads.profile, load_series) {
                    (solarcraft_model::plant::LoadProfile::Series { step_minutes, .. }, Some(s)) => Some(finance::subhourly_demand::Native { kwh: s, step_minutes: *step_minutes }),
                    _ => None,
                };
                let interval = finance::subhourly_demand::interval_for(tariff, native);
                let peaks = |load: &[f32], import: &[f32]| finance::subhourly_demand::monthly_peaks(interval.unwrap_or(60), native.unwrap(), &schedule_hour, load, import);
                finance::consumers::bills_with_site_demand(tariff, &demands, &en.flows, &load_f32, &schedule_hour, interval.map(|_| &peaks as finance::consumers::SitePeaks<'_>))
            }
        };
        let mut tariff = p.tariff.for_run(annual_load_kwh, dc_kwp);
        tariff.phases.clear();
        if p.tariff.dynamic.is_some() { tariff.spot = prices.clone(); }
        if tariff.capacity.as_ref().is_some_and(|c| c.demand_interval_minutes.is_some()) {
            let native = match (&p.loads.profile, load_series) {
                (solarcraft_model::plant::LoadProfile::Series { step_minutes, .. }, Some(s)) => Some(finance::subhourly_demand::Native { kwh: s, step_minutes: *step_minutes }),
                _ => None,
            };
            if finance::subhourly_demand::interval_for(&tariff, native).is_none() {
                warnings.push(Note { code: "DEMAND_INTERVAL_HOURLY".into(), subject: String::new(), value: 0.0,
                    text: "The demand interval needs an imported base-load series at least that fine. Demand is billed on the hourly import.".into() });
            }
        }
        let (without, with, consumers) = price(&tariff);
        let later: Vec<_> = p.tariff.phases.iter().map(|phase| {
            let mut phase_tariff = phase.tariff.for_run(annual_load_kwh, dc_kwp);
            phase_tariff.phases.clear();
            let (without, with, consumers) = price(&phase_tariff);
            finance::PhaseBills { from_year: phase.from_year, tariff: phase_tariff, without, with, consumers }
        }).collect();
        Some(finance::cash_flow_phased_with(&tariff, &p.economics, &finance::Plant {
            dc_kwp, ac_kw, battery_kwh, pv_ac_kwh: en.balance.pv_generation_kwh,
        }, without, with, consumers, later, lifetime_factors.as_ref()))
    };
    progress(1.0);
    if en.balance.pv_to_battery_dc_kwh > 0.0 {
        warnings.push(Note { code: "DC_BATTERY_LEDGER".into(), subject: String::new(), value: en.balance.pv_to_battery_dc_kwh,
            text: format!("The loss waterfall shows PV production as if all of it were converted by the inverters; {:.0} kWh charged the DC-coupled battery before conversion (see the energy balance).", en.balance.pv_to_battery_dc_kwh) });
    }

    let mk = |keys: &[(&str, &str)], vals: &[f64], scale: f64| -> Vec<Step> {
        let mut out: Vec<Step> = vec![];
        for (i, (k, lbl)) in keys.iter().enumerate() {
            let v = vals[i] * scale;
            let prev = if i == 0 { v } else { out[i - 1].value };
            out.push(Step { key: k.to_string(), label: lbl.to_string(), value: v, delta: v - prev, delta_pct: if prev != 0.0 { (v - prev) / prev * 100.0 } else { 0.0 } });
        }
        out
    };
    let mut irradiance_ledger = mk(&IRR_KEYS, &irr_tot, 1.0 / area_tot / 1000.0);
    let poa = irradiance_ledger[2].value;
    // Without snow the step equals the soiling step; it is left out so default ledgers keep their eight steps.
    if snow_run.is_none() { irradiance_ledger.remove(7); }
    if spectral == 1.0 { irradiance_ledger.remove(1); }
    let snow_result = snow_run.as_ref().map(|run| {
        let scale = 1.0 / area_tot / 1000.0;
        snow::result(run, &snow_before.map(|v| v * scale), &snow_lost.map(|v| v * scale), snow_covered_hours)
    });
    let energy_ledger = if nonlinear_hours > 0 || threshold_total > 0.0 {
        let mut keys = E_KEYS.to_vec();
        let mut totals = e_tot.to_vec();
        if threshold_total > 0.0 {
            keys.insert(11, ("inverter_threshold", "Inverter start threshold (standby)"));
            totals.insert(11, e_tot[10] - threshold_total);
        }
        if nonlinear_hours > 0 {
            keys.insert(3, ("substring_shading", "Within-string partial shading"));
            totals.insert(3, p_independent_wh);
        }
        mk(&keys, &totals, 1.0 / 1000.0)
    } else { mk(&E_KEYS, &e_tot, 1.0 / 1000.0) };
    let mut energy_ledger = energy_ledger;
    if p.workflow.system.islanded() {
        if let Some(ac) = energy_ledger.last_mut() { ac.label = "PV energy at the AC bus".into(); }
    }
    if let Some(t) = p.plant_extras.transformer.as_ref().filter(|_| !p.workflow.system.islanded()) {
        // The MV transformer sits after the inverters: its losses in producing hours (no-load loss only
        // while energised for feed-in) come off the energy delivered to the grid.
        let loss_kwh: f64 = hourly.ac_w.iter().map(|&w| f64::from(w)).filter(|w| *w > 0.0)
            .map(|w| { let (no_load, copper) = sysext::chain_hour(&p.plant_extras, t, w); (no_load + copper).min(w) }).sum::<f64>() / 1000.0;
        let grid = energy_ledger.pop().expect("ledger has steps");
        let before = energy_ledger.last().map_or(0.0, |s| s.value);
        let after = before - loss_kwh;
        energy_ledger.push(Step { key: "transformer".into(), label: "Transformer losses".into(), value: after, delta: after - before,
            delta_pct: if before != 0.0 { (after - before) / before * 100.0 } else { 0.0 } });
        energy_ledger.push(Step { value: after, delta: 0.0, delta_pct: 0.0, ..grid });
    }
    let closure = energy_ledger[0].value + energy_ledger.iter().skip(1).map(|s| s.delta).sum::<f64>() - energy_ledger.last().unwrap().value;
    let ac_kwh = energy_ledger.last().unwrap().value;
    Ok(SimResult {
        manifest: RunManifest { inputs_hash, engine: ENGINE_VERSION.into(), weather_hash: weather_hash.into(), weather_provider: w.provenance.provider.clone(), transposition: format!("{:?}", p.simulation.transposition.value), pv_model: p.simulation.pv_model, hours: n, ledger_closure_error_kwh: closure },
        annual: Annual { dc_kwp, ac_kw, ghi_kwh_m2: irradiance_ledger[0].value, poa_kwh_m2: poa, ac_kwh, specific_yield_kwh_kwp: ac_kwh / dc_kwp, performance_ratio: ac_kwh / (poa * dc_kwp) },
        electrical: unit_results, array_irradiation, flows: en.flows, balance: en.balance, finance: fin, island_finance, ev, heating, fleet, heat_store, clusters, routed_cables, local_hour, cooling,
        irradiance_ledger, energy_ledger, monthly, hourly, warnings, module_shading,
        snow: snow_result, sub_hourly, lifetime: lifetime_table,
    })
}

/// MPP tracker DC series of each inverter unit with the STC weights of its arrays (per-array lifetime degradation).
type TrackerSeries = std::collections::HashMap<String, Vec<(Vec<(String, f64)>, Vec<f64>)>>;
/// Repeats the ledger for a project and scaled inverter inputs.
type LifetimeEngine<'a> = dyn Fn(&Project, &[energy::UnitInput<'_>]) -> Result<energy::Balance, String> + 'a;

/// Lifetime table over the economic horizon (SIM-013): every year's DC power is rebuilt from the
/// per-tracker series (or scaled when no array has its own rate) and the full ledger, including the
/// inverter conversion, is run again by `engine`.
fn lifetime_run(p: &Project, settings: &solarcraft_model::simmodels::Lifetime, years: u32, units: &[energy::UnitInput<'_>],
    trackers: &TrackerSeries, base: &energy::Balance,
    engine: &LifetimeEngine) -> Result<(lifetime::LifetimeResult, lifetime::YieldFactors), String> {
    let econ = p.economics.degradation_pct_per_year;
    let per_array = !settings.array_degradation_pct_per_year.is_empty() && !trackers.is_empty();
    let mut array_weight: std::collections::BTreeMap<&str, f64> = std::collections::BTreeMap::new();
    for (weights, _) in trackers.values().flatten() { for (id, kw) in weights { *array_weight.entry(id.as_str()).or_default() += kw; } }
    let total_weight: f64 = array_weight.values().sum();
    let mean_factor = |year: u32| -> f64 {
        if per_array && total_weight > 0.0 { array_weight.iter().map(|(id, w)| settings.array_factor(id, year, econ) * w).sum::<f64>() / total_weight }
        else { settings.pv_factor(year, econ) }
    };
    let cycle_life = p.storage_banks().filter_map(|bank| p.library.battery(&bank.battery_id)).map(|b| b.cycle_life).reduce(f64::min);
    let mut aged = p.clone();
    let nominal: Vec<f64> = aged.library.batteries.iter().map(|b| b.capacity_kwh).collect();
    let rerun = |year: u32, pv: f64, capacity: f64| -> Result<energy::Balance, String> {
        for (battery, kwh) in aged.library.batteries.iter_mut().zip(&nominal) { battery.capacity_kwh = kwh * capacity; }
        let scaled: Vec<energy::UnitInput> = units.iter().map(|u| {
            let dc_w = match trackers.get(u.id).filter(|t| per_array && !t.is_empty()) {
                Some(list) => {
                    let mut out = vec![0.0; u.dc_w.len()];
                    for (weights, series) in list {
                        let total: f64 = weights.iter().map(|w| w.1).sum();
                        let factor = if total > 0.0 { weights.iter().map(|(id, kw)| settings.array_factor(id, year, econ) * kw).sum::<f64>() / total } else { settings.pv_factor(year, econ) };
                        for (o, v) in out.iter_mut().zip(series) { *o += v * factor; }
                    }
                    out
                }
                None => u.dc_w.iter().map(|w| w * pv).collect(),
            };
            energy::UnitInput { id: u.id, spec: u.spec, dc_w, v_dc: u.v_dc.clone(), ac_cap_w: u.ac_cap_w.clone() }
        }).collect();
        engine(&aged, &scaled)
    };
    lifetime::build(settings, econ, years, base, cycle_life, mean_factor, rerun)
}

/// Fingerprint of everything that determines a result.
pub fn inputs_hash(p: &Project, weather_hash: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    let mut design = p.design_snapshot();
    if let Some(fields) = design.as_object_mut() {
        fields.remove("cable_plan"); // The simulation reads only applied loss percentages.
        fields.remove("network_fault_studies"); // Independent design study, reported with the current cable plan.
        fields.remove("weather_years"); // Extra years feed the multi-year run only.
        fields.remove("uncertainty"); // Post-processing inputs; the hourly simulation does not read them.
        fields.remove("ac_phases"); // Phase assignment only feeds the grid-code unbalance check.
        if let Some(library) = fields.get_mut("library").and_then(serde_json::Value::as_object_mut) { library.remove("pinned_categories"); } // Pinned category records feed the BOM and checks only.
        for key in p.extra.keys() { fields.remove(key); } // Preserved unknown fields are never read by the engine.
        if p.workflow.system == solarcraft_model::workflow::SystemType::Custom {
            fields.remove("workflow");
        } else if let Some(workflow) = fields.get_mut("workflow").and_then(serde_json::Value::as_object_mut) {
            workflow.remove("tools");
        }
    }
    h.update(serde_json::to_vec(&design).unwrap_or_default());
    h.update(weather_hash.as_bytes());
    h.update(ENGINE_VERSION.as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Near shading of an array's modules by its roof obstacles.
pub struct NearShading {
    /// Shaded fraction of the beam on the modules, per hour (electrical: with bypass diodes).
    pub beam_shaded: Vec<f32>,
    /// Geometric shaded fraction (share of module area), per hour.
    pub beam_area_shaded: Vec<f32>,
    pub scene: bool,
    pub diodes: u32,
    /// Fraction of isotropic sky diffuse still reaching the modules.
    pub diffuse_factor: f64,
    pub obstacles: usize,
}

/// Ray-traced near shading for arrays with a roof layout and obstacles
/// (3 × 6 samples per module; deterministic cosine-weighted hemisphere for diffuse).
pub fn near_shading(a: &solarcraft_model::Array, sun: &[spa::SolarPosition]) -> Option<NearShading> {
    use solarcraft_geometry::roof3d::{obstacle_triangles, Frame};
    use solarcraft_shading::{sun_dir, Bvh, Triangle};
    let roof = a.roof.as_ref()?;
    if roof.face.obstacles.is_empty() || roof.modules.is_empty() { return None; }
    let frame = Frame::new(a.tilt.value, a.azimuth.value, 3.0);
    let tris: Vec<Triangle> = obstacle_triangles(&roof.face, &frame).into_iter().map(|(t, i)| Triangle::opaque(t[0], t[1], t[2], i as u32 + 1)).collect();
    let bvh = Bvh::from_triangles(&tris);
    let mut samples = vec![];
    for m in &roof.modules {
        for i in 0..3 { for j in 0..6 {
            let p = [m.x0 + (m.x1 - m.x0) * (i as f64 + 0.5) / 3.0, m.y0 + (m.y1 - m.y0) * (j as f64 + 0.5) / 6.0];
            samples.push(frame.above(p, 0.05));
        } }
    }
    let n = frame.n;
    let beam_shaded: Vec<f32> = sun.iter().map(|sp| {
        if sp.apparent_elevation <= 0.0 { return 0.0; }
        let d = sun_dir(sp.apparent_elevation, sp.azimuth);
        if d[0] * n[0] + d[1] * n[1] + d[2] * n[2] <= 0.0 { return 0.0; }
        samples.iter().filter(|&&o| bvh.occluded(o, d, 0)).count() as f32 / samples.len() as f32
    }).collect();
    // Cosine-weighted directions around the module normal; only sky directions (z > 0) count.
    let (t1, t2) = { let up = if n[2].abs() < 0.9 { [0.0, 0.0, 1.0] } else { [1.0, 0.0, 0.0] };
        let c = |a: [f64; 3], b: [f64; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        let norm = |v: [f64; 3]| { let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt(); [v[0] / l, v[1] / l, v[2] / l] };
        let t1 = norm(c(up, n)); (t1, c(n, t1)) };
    let (nr, nphi) = (12usize, 24usize);
    let probe: Vec<_> = samples.iter().step_by(6).copied().collect();
    let (mut sky, mut visible) = (0usize, 0usize);
    for ir in 0..nr { for ip in 0..nphi {
        let r = ((ir as f64 + 0.5) / nr as f64).sqrt();
        let phi = (ip as f64 + 0.5) / nphi as f64 * std::f64::consts::TAU;
        let (x, y, z) = (r * phi.cos(), r * phi.sin(), (1.0 - r * r).sqrt());
        let d = [0, 1, 2].map(|k| t1[k] * x + t2[k] * y + n[k] * z);
        if d[2] <= 0.0 { continue; }
        for &o in &probe { sky += 1; if !bvh.occluded(o, d, 0) { visible += 1; } }
    } }
    let diffuse_factor = if sky > 0 { visible as f64 / sky as f64 } else { 1.0 };
    Some(NearShading { beam_area_shaded: beam_shaded.clone(), beam_shaded, diffuse_factor, obstacles: roof.face.obstacles.len(), scene: false, diodes: 0 })
}

/// Shading of an array from the 3D scene field bound to it (module samples per
/// bypass-diode substring, every scene object and module as occluder).
pub fn scene_shading(p: &Project, a: &solarcraft_model::Array, sun: &[spa::SolarPosition], w: &Weather) -> Result<Option<(NearShading, FieldShade)>, SimError> {
    let Some((scene, index)) = bound_field(p, a)? else { return Ok(None) };
    let obs = spa::Observer::new(p.site.latitude.value, p.site.longitude.value, if w.elevation.is_finite() { w.elevation } else { p.site.elevation.value });
    let (summary, diagnostic, _) = trace_field(&scene, &scene.fields[index], a, sun, w, false, false, &obs)?;
    Ok(Some((summary, diagnostic)))
}

fn bound_field<'a>(p: &'a Project, a: &solarcraft_model::Array) -> Result<Option<(std::borrow::Cow<'a, solarcraft_scene::Scene>, usize)>, SimError> {
    use std::borrow::Cow;
    let Some(sc) = &p.scene else { return Ok(None) };
    let matches = |f: &solarcraft_scene::place::ModuleField| f.array_id.as_deref() == Some(a.id.as_str()) && !f.modules.is_empty();
    let mut fields = sc.fields.iter().enumerate().filter(|(_, f)| matches(f));
    let Some((index, first)) = fields.next() else { return Ok(None) };
    let mut others = fields.map(|(_, f)| f).peekable();
    if others.peek().is_none() { return Ok(Some((Cow::Borrowed(sc), index))); }
    let mut merged = first.clone();
    let (tilt, azimuth) = sc.field_orientation(first).ok_or_else(|| SimError(format!("Field {} has no module orientation.", first.id)))?;
    for f in others {
        if f.module != first.module || sc.field_orientation(f).is_none_or(|(t, az)| {
            (tilt - t).abs() > 1.0 || ((az - azimuth + 180.0).rem_euclid(360.0) - 180.0).abs() > 1.0
        }) {
            return Err(SimError(format!("Array {} needs matching module sizes and orientations across its roof fields.", a.id)));
        }
        let route_start = merged.strings.len() as u32;
        merged.modules.extend(f.modules.iter().cloned().map(|mut m| { m.string = m.string.map(|s| s + route_start); m }));
        merged.strings.extend(f.strings.iter().cloned().map(|mut r| { r.index += route_start; r }));
    }
    let mut scene = sc.clone();
    scene.fields.retain(|f| !matches(f));
    let index = scene.fields.len();
    scene.fields.push(merged);
    Ok(Some((Cow::Owned(scene), index)))
}

fn trace_roof(a: &solarcraft_model::Array, roof: &solarcraft_model::RoofLayout, sun: &[spa::SolarPosition],
    weather: &Weather, routes: &std::collections::BTreeMap<u32, Vec<Vec<usize>>>, diodes: u32, half_cell: bool)
    -> (NearShading, FieldShade, solarcraft_scene::shade::SubstringTrace)
{
    use solarcraft_geometry::{layout::Orientation, roof3d::{Frame, obstacle_triangles}};
    use solarcraft_scene::{place::{ModuleDims, ModuleField, Mount, PlacedModule}, shade::shade_planar_substrings};
    use solarcraft_shading::Triangle;

    let frame = Frame::new(a.tilt.value, a.azimuth.value, 3.0);
    let triangles: Vec<_> = obstacle_triangles(&roof.face, &frame).into_iter()
        .map(|(t, i)| Triangle::opaque(t[0], t[1], t[2], i as u32 + 1)).collect();
    let installed = routes.values().flatten().map(Vec::len).sum();
    let mut modules: Vec<_> = roof.modules.iter().take(installed).enumerate().map(|(i, m)| PlacedModule {
        id: format!("{}-roof-{}", a.id, i + 1),
        corners: [[m.x0, m.y0], [m.x1, m.y0], [m.x1, m.y1], [m.x0, m.y1]].map(|p| frame.above(p, 0.03)),
        normal: frame.n, row: 0, col: 0, portrait: roof.orientation == Orientation::Portrait, string: None,
    }).collect();
    for (i, route) in routes.values().flatten().enumerate() {
        for &m in route { modules[m].string = Some(i as u32); }
    }
    let field = ModuleField { id: format!("{}-roof", a.id), name: a.name.value.clone(), array_id: Some(a.id.clone()),
        mount: Mount::Roof { face: String::new(), standoff: 0.03 },
        module: ModuleDims { bypass_diodes: diodes, ..Default::default() }, layout: Default::default(),
        modules, strings: vec![], inverter_at: None, source: None, module_seq: 0 };
    let (suns, weights) = shade_inputs(sun, weather);
    let (summary, trace) = shade_planar_substrings(&field, &triangles, &suns, &weights, half_cell);
    let (near, diagnostic) = shade_summary(summary, a, &weights, roof.face.obstacles.len(), false, diodes, true, half_cell);
    (near, diagnostic, trace)
}

/// Prepared rainfall soiling: Kimber loss fractions per hour, or the Hsu model with its rain series.
enum RainSoilingRun { Kimber(Vec<f64>), Hsu(solarcraft_pv::soiling::Hsu, Vec<f64>) }

fn rain_soiling(p: &Project, hours: usize, warnings: &mut Vec<Note>) -> Option<RainSoilingRun> {
    use solarcraft_model::simmodels::RainSoiling;
    use solarcraft_pv::soiling;
    let cfg = p.simulation.soiling_rain.as_ref()?;
    let rain: Vec<f64> = cfg.rainfall_mm().iter().map(|&v| f64::from(v)).collect();
    if rain.len() != hours {
        warnings.push(Note { code: "SOILING_RAIN_LENGTH".into(), subject: String::new(), value: rain.len() as f64,
            text: format!("The rainfall series has {} values but the weather has {hours} hours; the soiling percentages were used instead.", rain.len()) });
        return None;
    }
    Some(match cfg {
        RainSoiling::Kimber { cleaning_threshold_mm, loss_rate_pct_per_day, grace_days, max_loss_pct, initial_loss_pct, rain_accum_hours, manual_wash_days, .. } => {
            let k = soiling::Kimber { cleaning_threshold_mm: *cleaning_threshold_mm, loss_rate_per_day: loss_rate_pct_per_day / 100.0, grace_days: *grace_days,
                max_loss: max_loss_pct / 100.0, initial_loss: initial_loss_pct / 100.0, rain_accum_hours: *rain_accum_hours };
            let washes: Vec<usize> = manual_wash_days.iter().map(|d| (*d as usize - 1) * 24).collect();
            RainSoilingRun::Kimber(soiling::kimber(&rain, 1.0, &k, &washes))
        }
        RainSoiling::Hsu { cleaning_threshold_mm, pm2_5_ug_m3, pm10_ug_m3, velocity_2_5_m_s, velocity_10_m_s, rain_accum_hours, .. } => RainSoilingRun::Hsu(soiling::Hsu {
            cleaning_threshold_mm: *cleaning_threshold_mm, pm2_5_ug_m3: *pm2_5_ug_m3, pm10_ug_m3: *pm10_ug_m3,
            velocity_2_5: *velocity_2_5_m_s, velocity_10: *velocity_10_m_s, rain_accum_hours: *rain_accum_hours }, rain),
    })
}

/// Hourly (DNI, DHI) from the selected decomposition model (SIM-002). Applies when the
/// weather's components were themselves derived from GHI, or for every source on request.
fn decomposed_components(p: &Project, w: &Weather, sun: &[spa::SolarPosition], warnings: &mut Vec<Note>) -> Option<Vec<(f64, f64)>> {
    let method = p.simulation.diffuse_model.method()?;
    let derived = w.provenance.notes.iter().any(|n| n.contains("derived from GHI with the Erbs model"));
    if !derived && !p.simulation.diffuse_model_all_sources {
        warnings.push(Note { code: "DIFFUSE_MODEL_SKIPPED".into(), subject: String::new(), value: 0.0,
            text: "The weather file carries its own direct and diffuse irradiance, so the selected GHI decomposition model was not applied.".into() });
        return None;
    }
    let lon = w.longitude;
    let samples: Vec<decomposition::Sample> = w.hours.iter().zip(sun).map(|(h, sp)| {
        let day_seconds = (h.unix_mid as f64).rem_euclid(86400.0);
        decomposition::Sample {
            ghi: h.ghi.max(0.0), zenith: sp.apparent_zenith,
            dni_extra: irr::dni_extra(solarcraft_pv::day_of_year_utc(h.unix_mid as f64) as f64, 1366.1),
            temp_air: h.temp_air, pressure_pa: h.pressure,
            ast_h: (day_seconds / 3600.0 + lon / 15.0 + sp.equation_of_time / 60.0).rem_euclid(24.0),
        }
    }).collect();
    let day: Vec<u32> = w.hours.iter().map(|h| ((h.unix_mid as f64 + lon / 15.0 * 3600.0) / 86400.0).floor().max(0.0) as u32).collect();
    if method == decomposition::Method::ReindlFull {
        warnings.push(Note { code: "DIFFUSE_MODEL_RH_ASSUMED".into(), subject: String::new(), value: decomposition::ASSUMED_RH * 100.0,
            text: "The Reindl model with temperature needs relative humidity, which hourly weather rows do not carry; 60 % is assumed.".into() });
    }
    Some(decomposition::split_series(method, &samples, &day))
}

fn shade_inputs(sun: &[spa::SolarPosition], weather: &Weather) -> (Vec<(f64, f64)>, Vec<f64>) {
    let suns = sun.iter().map(|s| (s.apparent_elevation, s.azimuth)).collect();
    let weights = weather.hours.iter().map(|h| h.dni.max(0.0)).collect();
    (suns, weights)
}

#[allow(clippy::too_many_arguments)]
fn trace_field(sc: &solarcraft_scene::Scene, f: &solarcraft_scene::place::ModuleField, a: &solarcraft_model::Array,
    sun: &[spa::SolarPosition], w: &Weather, nonlinear: bool, half_cell: bool, obs: &spa::Observer)
    -> Result<(NearShading, FieldShade, Option<solarcraft_scene::shade::SubstringTrace>), SimError>
{
    use solarcraft_scene::shade::{shade_field, shade_field_substrings, ShadeOptions};
    let (suns, weights) = shade_inputs(sun, w);
    let opts = ShadeOptions::default();
    if let Some(step) = sc.shading_step_min.filter(|s| solarcraft_scene::shade::SHADING_STEPS_MIN.contains(s)) {
        let delta_t = spa::delta_t_estimate(2025.0);
        let sub: Vec<Vec<(f64, f64)>> = w.hours.iter().map(|h| (0..60 / step).map(|k| {
            let offset_s = ((f64::from(k) + 0.5) * f64::from(step) - 30.0) * 60.0;
            let sp = spa::solar_position(h.unix_mid as f64 + offset_s, obs, delta_t);
            (sp.apparent_elevation, sp.azimuth)
        }).collect()).collect();
        let fs = solarcraft_scene::shade::shade_field_subhourly(sc, &f.id, &sub, &weights, &opts)
            .map_err(|err| SimError(format!("Shading field {}: {err}", f.id)))?;
        let obstacles = sc.objects.iter().filter(|o| !o.hidden).count();
        let (near, field) = shade_summary(fs, a, &weights, obstacles, true, f.module.bypass_diodes, false, half_cell);
        return Ok((near, field, None));
    }
    let (fs, trace) = if nonlinear {
        shade_field_substrings(sc, &f.id, &suns, &weights, &opts, half_cell).map(|(summary, trace)| (summary, Some(trace)))
    } else {
        shade_field(sc, &f.id, &suns, &weights, &opts).map(|summary| (summary, None))
    }.map_err(|err| SimError(format!("Shading field {}: {err}", f.id)))?;
    let obstacles = sc.objects.iter().filter(|o| !o.hidden).count();
    let (near, field) = shade_summary(fs, a, &weights, obstacles, true, f.module.bypass_diodes, nonlinear, half_cell);
    Ok((near, field, trace))
}

#[allow(clippy::too_many_arguments)]
fn shade_summary(fs: solarcraft_scene::shade::FieldShading, array: &solarcraft_model::Array, weights: &[f64],
    obstacles: usize, scene: bool, diodes: u32, nonlinear: bool, half_cell: bool) -> (NearShading, FieldShade)
{
    let wsum: f64 = weights.iter().sum::<f64>().max(1e-9);
    let loss = |v: &[f32]| v.iter().zip(weights).map(|(x, w)| (1.0 - *x as f64) * w).sum::<f64>() / wsum * 100.0;
    let field = FieldShade { field: fs.field, array_id: array.id.clone(), diffuse_factor: fs.diffuse_factor,
        beam_loss_pct: loss(&fs.beam_bypass), beam_area_loss_pct: loss(&fs.beam_area), traced_directions: fs.traced_directions,
        modules: fs.modules, nonlinear, half_cell: nonlinear && half_cell };
    (NearShading { beam_shaded: fs.beam_bypass.iter().map(|x| 1.0 - x).collect(),
        beam_area_shaded: fs.beam_area.iter().map(|x| 1.0 - x).collect(), diffuse_factor: fs.diffuse_factor,
        obstacles, scene, diodes }, field)
}

/// Hourly AC limits of an inverter with a temperature derating curve, from the air temperature
/// (empty without a curve).
fn derating_caps(spec: &solarcraft_model::equipment::InverterSpec, hours: &[solarcraft_weather::Hour]) -> Vec<f64> {
    if spec.temperature_derating.is_empty() { return vec![]; }
    hours.iter().map(|h| spec.ac_limit_at(h.temp_air)).collect()
}

/// Periodic-row rear irradiance model of one array: fixed rows or single-axis tracker rows.
enum RowModel {
    Fixed(Box<solarcraft_pv::bifacial::Rows>),
    Tracked(solarcraft_pv::bifacial::TrackerRows),
}

impl RowModel {
    fn irradiance(&mut self, sun: &irr::Geometry, light: &irr::Components, albedo: f64) -> solarcraft_pv::bifacial::RearPoa {
        match self {
            Self::Fixed(rows) => rows.irradiance(sun, light, albedo),
            Self::Tracked(rows) => rows.irradiance(sun, light, albedo),
        }
    }
}
