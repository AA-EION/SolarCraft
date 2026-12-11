// SPDX-License-Identifier: GPL-3.0-or-later
//! SolarCraft project model.
//!
//! One model serves both design modes (owner decision D-06). Every editable
//! value is a [`Field`] that records where the value came from. Easy mode
//! asks for few inputs and *derives* the rest; Detailed mode exposes every
//! field. Switching modes never deletes data: derivation only ever writes
//! fields whose origin is not [`Origin::User`].
pub mod derive;
pub mod equipment;
pub mod tracking;
pub mod pinned;
pub mod horizon;
pub mod climate;
pub mod horizon_import;
pub mod archived_shading;
pub mod plant;
pub mod economics;
pub mod holidays;
pub mod validate;
pub mod workflow;
pub mod cable;
pub mod protection;
pub mod fault;
pub mod fault_network;
pub mod local_cable;
pub mod demand;
pub mod report;
pub mod phases;
pub mod devices;
pub mod bom;
pub mod simmodels;
pub mod sysext;
pub mod single_line;
pub mod cellmodel;
pub use simmodels::{CellTemperatureModel, DiffuseModel, IamModel};

use serde::{Deserialize, Serialize};

/// 2: plant sections (electrical, grid, loads, storage, tariff, economics, variants).
pub const SCHEMA_VERSION: u32 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    /// Entered or confirmed by the user; never overwritten automatically.
    User,
    /// Computed by a derivation rule; recomputed when inputs change.
    Derived,
    /// Initial default; treated like Derived.
    Default,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Field<T> {
    pub value: T,
    pub origin: Origin,
}

impl<T> Field<T> {
    pub fn user(value: T) -> Self { Self { value, origin: Origin::User } }
    pub fn default(value: T) -> Self { Self { value, origin: Origin::Default } }
    pub fn derived(value: T) -> Self { Self { value, origin: Origin::Derived } }
    pub fn is_user(&self) -> bool { self.origin == Origin::User }
    /// Set by derivation unless the user owns the value. Returns true if changed origin/value.
    pub fn derive(&mut self, value: T) -> bool where T: PartialEq {
        if self.is_user() { return false; }
        let changed = self.value != value || self.origin != Origin::Derived;
        self.value = value;
        self.origin = Origin::Derived;
        changed
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesignMode { Easy, Detailed }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Customer { pub name: String, pub address: String, pub email: String, pub phone: String, pub notes: String }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Site {
    pub name: Field<String>,
    /// Degrees north (WGS84).
    pub latitude: Field<f64>,
    /// Degrees east (WGS84).
    pub longitude: Field<f64>,
    /// Metres above sea level.
    pub elevation: Field<f64>,
    pub albedo: Field<f64>,
    /// Local standard time offset from UTC, hours (no daylight saving). Derived from longitude unless set.
    #[serde(default)]
    pub utc_offset_h: Option<Field<f64>>,
    /// Twelve monthly albedo values (January first). When set they replace the fixed `albedo`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub albedo_monthly: Option<[f64; 12]>,
    /// Far-horizon profile, applied to every array that has no horizon of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub horizon: Option<climate::HorizonProfile>,
    /// Daylight-saving rule that maps civil-time loads and tariff schedules onto standard time.
    #[serde(default, skip_serializing_if = "climate::DstRule::is_none")]
    pub dst: climate::DstRule,
}

impl Site {
    /// Albedo for each month (January first): the monthly values when set, else the fixed value.
    pub fn albedo_by_month(&self) -> [f64; 12] { self.albedo_monthly.unwrap_or([self.albedo.value; 12]) }

    pub fn utc_offset(&self) -> f64 { self.utc_offset_h.as_ref().map_or((self.longitude.value / 15.0).round(), |f| f.value) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranspositionModel { Isotropic, HayDavies, Klucher, Reindl, Perez }

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PvModel {
    #[default]
    SingleDiode,
    TwoDiode,
    /// Two-diode model with PV*SOL's preferred standard-parameter fit and cell topology.
    TwoDiodePvsol,
    /// PV*SOL's empirical part-load model, anchored at STC and the datasheet
    /// low-irradiance point; modules without that point use the one-diode model.
    PvsolEmpirical,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Array {
    pub id: String,
    pub name: Field<String>,
    /// Degrees from horizontal.
    pub tilt: Field<f64>,
    /// Degrees clockwise from north (180 = south-facing).
    pub azimuth: Field<f64>,
    /// Easy-mode sizing target, kWp (DC at STC).
    pub target_kwp: Field<f64>,
    pub module_id: Field<String>,
    pub modules_per_string: Field<u32>,
    pub strings: Field<u32>,
    pub inverter_id: Field<String>,
    /// Number of identical inverters serving this array.
    pub inverter_count: Field<u32>,
    /// Optional roof face with module layout (2D, roof-plane coordinates).
    #[serde(default)]
    pub roof: Option<RoofLayout>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracking: Option<tracking::Tracker>,
    /// Saved mounting class for the archived dynamic module-temperature model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_module_mounting: Option<u8>,
    /// Saved fixed voltage loss for the legacy module curve when no substring shades apply.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_diode_loss_fraction: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub site_shade: Option<horizon::SiteShade>,
    /// Hourly field-average losses carried in from a saved 3D calculation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_shading: Option<ArchivedShading>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bifacial_rows: Option<BifacialRows>,
    /// Row-to-row shading of fixed parallel racks (front-side beam and sky diffuse).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_shading: Option<RowShading>,
}

/// How a row-to-row shadow on the lower slant edge reduces module output.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RowShadeElectrical {
    /// Beam loss is proportional to the shaded fraction of the slant.
    #[default]
    Linear,
    /// Portrait modules with bypass diodes along the long side: the shadow removes
    /// the beam from every cell row it touches, so loss steps in 1/rows_per_module.
    Substrings { rows_per_module: u32 },
}

/// Fixed, parallel racks that shade each other (infinite rows on horizontal ground).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct RowShading {
    /// Module slant width of one rack row, m.
    pub slant_width_m: f64,
    /// Distance between corresponding edges of neighbouring rows, m.
    pub row_pitch_m: f64,
    #[serde(default)]
    pub electrical: RowShadeElectrical,
}

impl RowShading {
    pub fn valid(self, tilt_deg: f64) -> bool {
        (0.0..=90.0).contains(&tilt_deg)
            && self.slant_width_m.is_finite() && self.row_pitch_m.is_finite()
            && (0.01..=1000.0).contains(&self.slant_width_m)
            && (0.01..=1000.0).contains(&self.row_pitch_m)
            && self.slant_width_m * tilt_deg.to_radians().cos() <= self.row_pitch_m
            && match self.electrical {
                RowShadeElectrical::Linear => true,
                RowShadeElectrical::Substrings { rows_per_module } => (1..=1000).contains(&rows_per_module),
            }
    }
}

/// Fixed, parallel bifacial racks above a horizontal reflecting surface.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct BifacialRows {
    pub slant_width_m: f64,
    pub row_pitch_m: f64,
    pub lower_edge_m: f64,
    pub mounting_shade: f64,
    /// Select the independent model even when an archived rear series applies.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force_geometry: bool,
    /// Average the ground irradiance over the row pitch (pvlib `infinite_sheds` simplification)
    /// instead of resolving the shaded strips the rear sees.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub uniform_ground: bool,
}

impl BifacialRows {
    pub fn valid(self, tilt_deg: f64) -> bool {
        (0.0..=90.0).contains(&tilt_deg)
            && (0.01..=1000.0).contains(&self.slant_width_m)
            && (0.01..=1000.0).contains(&self.row_pitch_m)
            && (0.0..=1000.0).contains(&self.lower_edge_m)
            && (0.0..=1.0).contains(&self.mounting_shade)
            && self.slant_width_m * tilt_deg.to_radians().cos() <= self.row_pitch_m
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ArchivedShading {
    pub beam_loss: Vec<f32>,
    pub diffuse_loss: f64,
    pub tilt_deg: f64,
    pub azimuth_deg: f64,
    /// Latitude, longitude and local standard-time offset at import.
    pub site: [f64; 3],
    pub module_id: String,
    pub installed_modules: u32,
    /// Common isotropic loss before module-level diffuse residuals.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diffuse_baseline: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strings: Option<archived_shading::StringShade>,
    /// Native Hay–Davies clear-sky normalization used by the saved design.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bourges_clear_sky: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rear: Option<archived_shading::RearIrradiance>,
}

impl ArchivedShading {
    pub fn valid(&self) -> bool {
        self.beam_loss.len() == 8760 && self.beam_loss.iter().all(|v| (0.0..=1.0).contains(v))
            && (0.0..=1.0).contains(&self.diffuse_loss)
            && (0.0..=90.0).contains(&self.tilt_deg) && (0.0..360.0).contains(&self.azimuth_deg)
            && (-90.0..=90.0).contains(&self.site[0]) && (-180.0..=180.0).contains(&self.site[1])
            && (-14.0..=14.0).contains(&self.site[2])
            && !self.module_id.is_empty() && self.installed_modules > 0
            && self.diffuse_baseline.is_none_or(|v| v <= 100 && f64::from(v) / 100.0 <= self.diffuse_loss + 1e-12)
            && self.strings.as_ref().is_none_or(|s| s.valid(self.installed_modules as usize))
            && self.rear.as_ref().is_none_or(archived_shading::RearIrradiance::valid)
    }

    pub fn applies_to(&self, array: &Array, site: &Site, installed_modules: u32) -> bool {
        array.tracking.is_none() && (self.tilt_deg - array.tilt.value).abs() < 1e-8
            && (self.azimuth_deg - array.azimuth.value).abs() < 1e-8
            && self.site == [site.latitude.value, site.longitude.value, site.utc_offset()]
            && self.module_id == array.module_id.value && self.installed_modules == installed_modules
    }
}

/// A roof face, its layout parameters and the computed placement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoofLayout {
    pub face: solarcraft_geometry::layout::RoofFace,
    pub params: solarcraft_geometry::layout::LayoutParams,
    /// Computed: placed modules (do not edit; recomputed when inputs change).
    pub modules: Vec<solarcraft_geometry::poly::Rect>,
    pub orientation: solarcraft_geometry::layout::Orientation,
    /// Fingerprint of the inputs the placement was computed from.
    pub inputs_key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoofPhoto {
    pub array_id: String,
    pub source_hash: String,
    pub rectified_hash: String,
    pub control: solarcraft_geometry::photo::Control,
}

/// Loss assumptions in percent of energy at that stage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Losses {
    pub soiling_pct: Field<f64>,
    /// Soiling by calendar month (%, January first); replaces `soiling_pct` when set (SIM-014).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soiling_monthly_pct: Option<[f64; 12]>,
    pub module_quality_pct: Field<f64>,
    pub lid_pct: Field<f64>,
    pub mismatch_pct: Field<f64>,
    pub dc_wiring_pct: Field<f64>,
    pub ac_wiring_pct: Field<f64>,
    pub availability_pct: Field<f64>,
}

/// Module mounting, which sets the thermal model coefficients.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mounting {
    /// Free-standing rack, both sides ventilated (Faiman 2008 open-rack fit).
    OpenRack,
    /// Roof-mounted with a ventilated gap (PVsyst "semi-integrated" Uc = 20 W/m²K).
    RoofMounted,
    /// Building-integrated, rear insulated (PVsyst "integrated" Uc = 15 W/m²K).
    Integrated,
}

impl Mounting {
    /// Faiman (u0, u1). PVsyst U-values are converted with absorptance 0.9 and
    /// efficiency 0.1: u0 = Uc / (0.9 · (1 − 0.1)).
    pub fn faiman(self) -> (f64, f64) {
        match self { Mounting::OpenRack => (25.0, 6.84), Mounting::RoofMounted => (20.0 / 0.81, 0.0), Mounting::Integrated => (15.0 / 0.81, 0.0) }
    }
}

fn legacy_mounting() -> Field<Mounting> { Field::default(Mounting::OpenRack) }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SimulationSettings {
    /// Files of schema 1 have no mounting; their Faiman coefficients are the open-rack ones.
    #[serde(default = "legacy_mounting")]
    pub mounting: Field<Mounting>,
    pub transposition: Field<TranspositionModel>,
    #[serde(default)]
    pub pv_model: PvModel,
    /// Broadband irradiance fraction lost to the archived spectral correction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spectral_loss_fraction: Option<f64>,
    /// Archived string-design cell temperature at 1000 W/m². At this
    /// test point the electrical check uses the datasheet Voc coefficient.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cold_voltage_temperature_c: Option<f64>,
    /// Faiman U0 (W/m²K) and U1 (W·s/m³K).
    pub faiman_u0: Field<f64>,
    pub faiman_u1: Field<f64>,
    /// GHI decomposition for weather whose DNI/DHI were derived from global irradiance (SIM-002).
    #[serde(default, skip_serializing_if = "DiffuseModel::is_default")]
    pub diffuse_model: DiffuseModel,
    /// Apply `diffuse_model` to every weather source, replacing measured DNI/DHI too.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub diffuse_model_all_sources: bool,
    /// Project incidence angle modifier; a module's own `iam` wins when set (SIM-005).
    #[serde(default, skip_serializing_if = "IamModel::is_default")]
    pub iam: IamModel,
    /// Steady-state cell temperature model (SIM-006).
    #[serde(default, skip_serializing_if = "CellTemperatureModel::is_default")]
    pub cell_temperature: CellTemperatureModel,
    /// Thermal-mass time constant in minutes; the cell temperature lags the steady state (SIM-006).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thermal_time_constant_min: Option<f64>,
    /// Sub-hourly self-consumption check with synthesised minute irradiance (SIM-011, SITE-009).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sub_hourly: Option<simmodels::SubHourly>,
    /// Multi-year yield table feeding the cash flow (SIM-013).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lifetime: Option<simmodels::Lifetime>,
    /// Snow cover loss (SIM-014).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snow: Option<simmodels::Snow>,
    /// Rainfall-driven soiling (SIM-014); replaces the soiling percentages when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soiling_rain: Option<simmodels::RainSoiling>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherRef {
    /// SHA-256 of the canonical weather JSON stored in the project.
    pub hash: String,
    pub provider: String,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub schema_version: u32,
    pub id: String,
    pub name: Field<String>,
    pub customer: Customer,
    pub mode: DesignMode,
    pub site: Site,
    pub arrays: Vec<Array>,
    pub losses: Losses,
    pub simulation: SimulationSettings,
    pub weather: Option<WeatherRef>,
    /// Recorded correction of the weather (monthly GHI targets, temperature offset, albedo override); see `weather_correct`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weather_correction: Option<climate::WeatherCorrection>,
    /// Additional weather years for inter-annual variability (not used by the default run).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub weather_years: Vec<climate::WeatherYearRef>,
    /// Inputs of the P50/P90 yield estimate; defaults apply when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uncertainty: Option<climate::UncertaintyInputs>,
    /// Equipment pinned into the project (portable, catalog-independent).
    pub library: equipment::Library,
    #[serde(default)]
    pub electrical: plant::Electrical,
    #[serde(default)]
    pub grid: plant::Grid,
    /// AC phase assignment of inverters and the unbalance limit (ELEC-014).
    #[serde(default, skip_serializing_if = "phases::AcPhases::is_default")]
    pub ac_phases: phases::AcPhases,
    #[serde(default)]
    pub loads: plant::Loads,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consumer_loads: Vec<plant::ConsumerLoad>,
    #[serde(default)]
    pub storage: Option<plant::Storage>,
    /// Additional stationary battery groups on the shared grid-connected AC bus.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub additional_storage: Vec<plant::Storage>,
    #[serde(default, skip_serializing_if = "workflow::Workflow::is_default")]
    pub workflow: workflow::Workflow,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cable_plan: Vec<cable::Circuit>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_fault_studies: Vec<fault_network::Study>,
    /// Applied hourly design-point loss ratios (%); omitted sides keep fixed percentages.
    #[serde(default)]
    pub hourly_cables: cable::HourlyLosses,
    #[serde(default)]
    pub ev: Option<demand::Ev>,
    #[serde(default)]
    pub fleet: Option<demand::Fleet>,
    /// EV source configuration retained separately from the simulated fleet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub imported_ev_groups: Vec<demand::ImportedEvGroup>,
    #[serde(default)]
    pub heating: Option<demand::Heating>,
    #[serde(default)]
    pub heat_store: Option<demand::HeatStore>,
    #[serde(default)]
    pub island_plan: Option<demand::IslandPlan>,
    #[serde(default)]
    pub island_clusters: Vec<demand::IslandCluster>,
    #[serde(default)]
    pub tariff: plant::Tariff,
    #[serde(default)]
    pub economics: plant::Economics,
    #[serde(default)]
    pub variants: Vec<plant::Variant>,
    /// 3D scene: buildings, obstacles, terrain, module fields and strings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene: Option<solarcraft_scene::Scene>,
    /// Initial Visual3D import retains the archived shade calculation until
    /// a native scene edit changes the geometry.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub use_archived_scene_shading: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub roof_photos: Vec<RoofPhoto>,
    /// Report-only settings (emission factor, carpet plots, pictures); not part of the simulation inputs.
    #[serde(default)]
    pub report: report::ReportSettings,
    /// Optional system-level models: MV transformer, monitoring and tracker consumption, backup
    /// transfer time and grid-forming check, heat-pump cooling. Off by default.
    #[serde(default, skip_serializing_if = "sysext::SystemExtras::is_default")]
    pub plant_extras: sysext::SystemExtras,
    /// Editable single-line diagram (positions, labels, added elements); generated from the plant when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub single_line: Option<single_line::SingleLine>,
    /// Unknown top-level fields of a supported schema revision (written by a
    /// newer patch release or another tool). Kept verbatim and written back on
    /// save so a round trip never drops them; never read by the engine.
    #[serde(flatten, default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub extra: std::collections::BTreeMap<String, serde_json::Value>,
}

impl Project {
    /// A new Easy-mode project with sensible defaults for the site.
    pub fn new(id: &str, name: &str, latitude: f64, longitude: f64) -> Self {
        let tilt = derive::default_tilt(latitude);
        let azimuth = if latitude >= 0.0 { 180.0 } else { 0.0 };
        let library = equipment::Library::generic();
        let mut p = Project {
            schema_version: SCHEMA_VERSION,
            id: id.to_string(),
            name: Field::user(name.to_string()),
            customer: Customer::default(),
            mode: DesignMode::Easy,
            site: Site { name: Field::default(String::new()), latitude: Field::user(latitude), longitude: Field::user(longitude), elevation: Field::default(0.0), albedo: Field::default(0.2), utc_offset_h: None, albedo_monthly: None, horizon: None, dst: climate::DstRule::None },
            arrays: vec![Array {
                id: "array-1".into(),
                name: Field::default("Array 1".into()),
                tilt: Field::default(tilt),
                azimuth: Field::default(azimuth),
                target_kwp: Field::default(10.0),
                module_id: Field::default(library.modules[0].id.clone()),
                modules_per_string: Field::default(0),
                strings: Field::default(0),
                inverter_id: Field::default(String::new()),
                inverter_count: Field::default(1),
                roof: None, tracking: None, archived_module_mounting: None, archived_diode_loss_fraction: None,
                site_shade: None, archived_shading: None, bifacial_rows: None, row_shading: None,
            }],
            losses: Losses {
                soiling_pct: Field::default(2.0), soiling_monthly_pct: None, module_quality_pct: Field::default(0.0), lid_pct: Field::default(1.0),
                mismatch_pct: Field::default(1.0), dc_wiring_pct: Field::default(1.5), ac_wiring_pct: Field::default(0.5), availability_pct: Field::default(0.0),
            },
            simulation: SimulationSettings { mounting: Field::default(Mounting::RoofMounted), transposition: Field::default(TranspositionModel::Perez), pv_model: PvModel::default(), spectral_loss_fraction: None, cold_voltage_temperature_c: None, faiman_u0: Field::default(25.0), faiman_u1: Field::default(6.84), diffuse_model: DiffuseModel::default(), diffuse_model_all_sources: false, iam: IamModel::default(), cell_temperature: CellTemperatureModel::default(), thermal_time_constant_min: None, sub_hourly: None, lifetime: None, snow: None, soiling_rain: None },
            weather: None, weather_correction: None, weather_years: vec![], uncertainty: None,
            library,
            electrical: Default::default(), grid: Default::default(), loads: Default::default(), storage: None, workflow: Default::default(), cable_plan: vec![], network_fault_studies: vec![], hourly_cables: Default::default(), ev: None, fleet: None, imported_ev_groups: vec![], heating: None, heat_store: None, island_plan: None, island_clusters: vec![],
            additional_storage: vec![], consumer_loads: vec![], tariff: Default::default(), economics: Default::default(), variants: vec![], scene: None,
            use_archived_scene_shading: false, roof_photos: vec![], report: Default::default(), ac_phases: Default::default(), plant_extras: Default::default(), single_line: None, extra: Default::default(),
        };
        derive::derive(&mut p);
        p
    }

    pub fn storage_banks(&self) -> impl Iterator<Item = &plant::Storage> {
        self.storage.iter().chain(&self.additional_storage)
    }

    /// The design without variants (what a variant snapshot stores).
    pub fn design_snapshot(&self) -> serde_json::Value {
        let mut v = serde_json::to_value(self).unwrap_or_default();
        if let Some(o) = v.as_object_mut() { o.remove("variants"); o.remove("customer"); o.remove("id"); o.remove("name"); o.remove("report"); }
        v
    }

    /// Replace the design with a snapshot, keeping identity, customer and variants.
    pub fn apply_snapshot(&mut self, design: &serde_json::Value) -> Result<(), String> {
        let mut v = design.clone();
        let o = v.as_object_mut().ok_or("variant design is not an object")?;
        o.insert("variants".into(), serde_json::to_value(&self.variants).map_err(|e| e.to_string())?);
        o.insert("customer".into(), serde_json::to_value(&self.customer).map_err(|e| e.to_string())?);
        o.insert("id".into(), serde_json::Value::from(self.id.clone()));
        o.insert("name".into(), serde_json::to_value(&self.name).map_err(|e| e.to_string())?);
        o.insert("report".into(), serde_json::to_value(&self.report).map_err(|e| e.to_string())?);
        let p: Project = serde_json::from_value(v).map_err(|e| format!("invalid variant design: {e}"))?;
        *self = p;
        Ok(())
    }

    /// Switch design mode. Never modifies values (D-06).
    pub fn set_mode(&mut self, mode: DesignMode) { self.mode = mode; }

    /// Set any field by JSON pointer relative to the project (for example
    /// `/arrays/0/strings`). The field becomes user-owned, derived values are
    /// recomputed, and Easy-mode sizing rules are applied. Used by CLI, MCP and shells.
    pub fn set_by_pointer(&mut self, pointer: &str, value: serde_json::Value) -> Result<(), String> {
        if pointer.split('/').nth(1) == Some("network_fault_studies") {
            return Err("Use network fault studies to validate and save these inputs.".into());
        }
        let parts: Vec<_> = pointer.split('/').collect();
        if let ["", "arrays", index, "tracking"] = parts.as_slice() {
            let array = index.parse::<usize>().ok().and_then(|i| self.arrays.get_mut(i))
                .ok_or_else(|| format!("no such field: {pointer}"))?;
            let tracking: Option<tracking::Tracker> = serde_json::from_value(value).map_err(|err| err.to_string())?;
            if tracking.is_some_and(|tracker| !tracker.valid()) {
                return Err("Tracking requires valid rotation, axis and ground coverage values.".into());
            }
            array.tracking = tracking;
            return Ok(());
        }
        if let ["", "arrays", index, "bifacial_rows"] = parts.as_slice() {
            let array = index.parse::<usize>().ok().and_then(|i| self.arrays.get_mut(i))
                .ok_or_else(|| format!("no such field: {pointer}"))?;
            let rows: Option<BifacialRows> = serde_json::from_value(value).map_err(|err| err.to_string())?;
            if rows.is_some_and(|rows| !rows.valid(array.tilt.value)) {
                return Err("Bifacial rows need valid dimensions, with pitch covering the projected row width and shading between 0 and 1.".into());
            }
            array.bifacial_rows = rows;
            return Ok(());
        }
        if let ["", "arrays", index, "row_shading"] = parts.as_slice() {
            let array = index.parse::<usize>().ok().and_then(|i| self.arrays.get_mut(i))
                .ok_or_else(|| format!("no such field: {pointer}"))?;
            let rows: Option<RowShading> = serde_json::from_value(value).map_err(|err| err.to_string())?;
            if rows.is_some_and(|rows| !rows.valid(array.tilt.value)) {
                return Err("Row shading needs positive row dimensions, a pitch covering the projected row width and at least one cell row per module.".into());
            }
            array.row_shading = rows;
            return Ok(());
        }
        let mut doc = serde_json::to_value(&*self).map_err(|e| e.to_string())?;
        if pointer == "/additional_storage" && self.additional_storage.is_empty() {
            doc["additional_storage"] = serde_json::json!([]);
        }
        if pointer == "/consumer_loads" && self.consumer_loads.is_empty() {
            doc["consumer_loads"] = serde_json::json!([]);
        }
        // Optional climate sections are omitted from the JSON while unset; allow setting them.
        match pointer {
            "/site/albedo_monthly" | "/site/horizon" | "/site/dst" => {
                if let Some(site) = doc.get_mut("site").and_then(serde_json::Value::as_object_mut) {
                    site.entry(pointer.rsplit('/').next().unwrap_or_default().to_string()).or_insert(serde_json::Value::Null);
                }
            }
            "/losses/soiling_monthly_pct" => {
                if let Some(losses) = doc.get_mut("losses").and_then(serde_json::Value::as_object_mut) { losses.entry("soiling_monthly_pct").or_insert(serde_json::Value::Null); }
            }
            "/uncertainty" | "/ac_phases" => {
                if let Some(root) = doc.as_object_mut() { root.entry(pointer[1..].to_string()).or_insert(serde_json::Value::Null); }
            }
            // Simulation model selections are omitted from the JSON while at their defaults.
            "/simulation/diffuse_model" | "/simulation/diffuse_model_all_sources" | "/simulation/iam" | "/simulation/cell_temperature" | "/simulation/thermal_time_constant_min"
            | "/simulation/sub_hourly" | "/simulation/lifetime" | "/simulation/snow" | "/simulation/soiling_rain" => {
                let key = pointer.rsplit('/').next().unwrap_or_default();
                let default = match key {
                    "diffuse_model" => serde_json::to_value(DiffuseModel::default()),
                    "iam" => serde_json::to_value(IamModel::default()),
                    "cell_temperature" => serde_json::to_value(CellTemperatureModel::default()),
                    "diffuse_model_all_sources" => Ok(serde_json::json!(false)),
                    _ => Ok(serde_json::Value::Null),
                }.unwrap_or_default();
                if let Some(sim) = doc.get_mut("simulation").and_then(serde_json::Value::as_object_mut) { sim.entry(key.to_string()).or_insert(default); }
            }
            _ => {
                if let ["", "library", "modules", index, "iam"] = parts.as_slice() {
                    let module = index.parse::<usize>().ok().and_then(|i| doc.pointer_mut("/library/modules").and_then(serde_json::Value::as_array_mut).and_then(|m| m.get_mut(i)));
                    if let Some(module) = module.and_then(serde_json::Value::as_object_mut) { module.entry("iam").or_insert(serde_json::Value::Null); }
                }
            }
        }
        // Optional economics sections are omitted while empty; make them addressable.
        for (parent, key, empty) in [("/economics", "tax", serde_json::to_value(economics::Taxes::default()).unwrap_or_default()),
            ("/economics", "loans", serde_json::json!([])), ("/economics", "incentives", serde_json::json!([])),
            ("/tariff", "export_changes", serde_json::json!([])), ("/tariff", "phases", serde_json::json!([])),
            ("/tariff", "dynamic", serde_json::Value::Null)] {
            if pointer.strip_prefix(parent).and_then(|rest| rest.strip_prefix('/')).is_some_and(|rest| rest.split('/').next() == Some(key)) {
                if let Some(section) = doc.pointer_mut(parent).and_then(serde_json::Value::as_object_mut) { section.entry(key).or_insert(empty); }
            }
        }
        // Optional plant-extras and storage-strategy blocks are omitted while unset; make them addressable.
        if pointer == "/plant_extras" || pointer.starts_with("/plant_extras/") {
            if let Some(root) = doc.as_object_mut() {
                let extras = root.entry("plant_extras").or_insert_with(|| serde_json::json!({}));
                if let (Some(key), Some(map)) = (pointer.strip_prefix("/plant_extras/").and_then(|r| r.split('/').next()), extras.as_object_mut()) {
                    map.entry(key.to_string()).or_insert(serde_json::Value::Null);
                }
            }
        }
        if pointer == "/storage/strategy" || pointer.starts_with("/storage/strategy/") {
            if let Some(storage) = doc.get_mut("storage").and_then(serde_json::Value::as_object_mut) {
                let strategy = storage.entry("strategy").or_insert_with(|| serde_json::json!({}));
                if let (Some(key), Some(map)) = (pointer.strip_prefix("/storage/strategy/").and_then(|r| r.split('/').next()), strategy.as_object_mut()) {
                    map.entry(key.to_string()).or_insert(serde_json::Value::Null);
                }
            }
        }
        let target = doc.pointer_mut(pointer).ok_or_else(|| format!("no such field: {pointer}"))?;
        let is_field = target.as_object().is_some_and(|o| o.contains_key("value") && o.contains_key("origin"));
        if is_field {
            target["value"] = value;
            target["origin"] = serde_json::json!("user");
        } else {
            *target = value;
        }
        let mut updated: Project = serde_json::from_value(doc).map_err(|e| format!("invalid value for {pointer}: {e}"))?;
        if pointer.split('/').nth(1) == Some("scene") && updated.scene != self.scene
            && [self.scene.as_ref(), updated.scene.as_ref()].into_iter().flatten()
                .any(solarcraft_scene::Scene::has_bound_modules) {
            updated.use_archived_scene_shading = false;
        }
        // Easy mode: the kWp target is authoritative, so editing it hands the
        // string layout back to derivation (previous values stay in history).
        if updated.mode == DesignMode::Easy && pointer.ends_with("/target_kwp") {
            if let Some(i) = pointer.split('/').nth(2).and_then(|s| s.parse::<usize>().ok()) {
                if let Some(a) = updated.arrays.get_mut(i) {
                    a.modules_per_string.origin = Origin::Derived;
                    a.strings.origin = Origin::Derived;
                }
            }
        }
        derive::derive(&mut updated);
        *self = updated;
        Ok(())
    }
}
