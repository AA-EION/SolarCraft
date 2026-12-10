// SPDX-License-Identifier: GPL-3.0-or-later
//! Report settings stored with the project: environmental factors, the
//! hourly channels drawn as carpet plots and attached pictures. None of this
//! changes the simulation, so it is excluded from the design snapshot (and
//! therefore from the results fingerprint and from variants).
use serde::{Deserialize, Serialize};

/// Grid emission factor, g CO2 per kWh of electricity. About 480 g/kWh is the
/// rounded global average carbon intensity of electricity generation
/// (Ember, 2023). It is a placeholder: replace it with the local grid factor.
pub const DEFAULT_GRID_CO2_G_PER_KWH: f64 = 480.0;
/// Rule-of-thumb tailpipe emissions of a passenger car, g CO2 per km
/// (the order of the EU new-car fleet average; editable).
pub const DEFAULT_CAR_G_CO2_PER_KM: f64 = 120.0;
/// Rule-of-thumb CO2 uptake of one mature tree, kg CO2 per year
/// (about 21 kg is the commonly quoted figure; editable).
pub const DEFAULT_TREE_KG_CO2_PER_YEAR: f64 = 21.0;
/// Most pictures a project can carry in its reports.
pub const MAX_PICTURES: usize = 24;

fn grid_factor() -> f64 { DEFAULT_GRID_CO2_G_PER_KWH }
fn car_factor() -> f64 { DEFAULT_CAR_G_CO2_PER_KM }
fn tree_factor() -> f64 { DEFAULT_TREE_KG_CO2_PER_YEAR }
fn yes() -> bool { true }
fn default_heatmaps() -> Vec<String> { vec!["pv_ac".into()] }

/// A PNG or JPEG kept in the project file (as a content-addressed blob) with a caption.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportPicture {
    pub id: String,
    #[serde(default)]
    pub caption: String,
    /// SHA-256 of the image bytes (the project's blob store key).
    pub hash: String,
    /// `image/png` or `image/jpeg`.
    pub mime: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReportSettings {
    /// Grid emission factor (g CO2/kWh) used for the avoided emissions.
    #[serde(default = "grid_factor")]
    pub grid_co2_g_per_kwh: f64,
    /// Print car-kilometre and tree equivalents next to the avoided CO2.
    #[serde(default = "yes")]
    pub show_co2_equivalents: bool,
    #[serde(default = "car_factor")]
    pub car_g_co2_per_km: f64,
    #[serde(default = "tree_factor")]
    pub tree_kg_co2_per_year: f64,
    /// Hourly channels (see `results_channels`) drawn as day-by-hour carpet
    /// plots in the extended and planner reports. Empty disables them.
    #[serde(default = "default_heatmaps")]
    pub heatmap_channels: Vec<String>,
    /// Pictures printed in the "Pictures" section of the extended and planner reports.
    #[serde(default)]
    pub pictures: Vec<ReportPicture>,
}

impl Default for ReportSettings {
    fn default() -> Self {
        Self { grid_co2_g_per_kwh: grid_factor(), show_co2_equivalents: true, car_g_co2_per_km: car_factor(),
               tree_kg_co2_per_year: tree_factor(), heatmap_channels: default_heatmaps(), pictures: vec![] }
    }
}
