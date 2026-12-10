// SPDX-License-Identifier: GPL-3.0-or-later
//! Report settings stored with the project: environmental factors, the
//! hourly channels drawn as carpet plots and attached pictures. None of this
//! changes the simulation, so it is excluded from the design snapshot (and
//! therefore from the results fingerprint and from variants).
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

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

/// Display unit system for reports and the shells. The engine always works in SI.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnitSystem {
    #[default]
    Metric,
    Imperial,
}

impl UnitSystem {
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_lowercase().as_str() { "metric" | "si" => Some(Self::Metric), "imperial" | "us" => Some(Self::Imperial), _ => None }
    }
    pub fn name(self) -> &'static str { match self { Self::Metric => "metric", Self::Imperial => "imperial" } }
}

/// Largest logo kept in a template (decoded bytes).
pub const MAX_LOGO_BYTES: usize = 512 * 1024;

/// A company logo (PNG or JPEG) carried inside a report template.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReportLogo {
    /// `image/png` or `image/jpeg`.
    pub mime: String,
    pub data_base64: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
}

/// Company report settings (RPT-005): identity, colours, footer, default sections per
/// report profile and section display names. Stored per user and optionally in the project.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ReportTemplate {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub company_name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub company_address: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub company_contact: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub footer_text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub logo: Option<ReportLogo>,
    /// `#rrggbb`: headings, rules and chart bars.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub primary_color: Option<String>,
    /// `#rrggbb`: secondary chart colour and highlights.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub accent_color: Option<String>,
    /// Report profile (`customer_short`, `customer_extended`, `system_planner`, `presentation`) to the
    /// section ids it contains; a profile without an entry keeps every section.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub default_sections: BTreeMap<String, Vec<String>>,
    /// Section id to display name (replaces the built-in title in every language).
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub section_names: BTreeMap<String, String>,
    /// Report profile to the section ids in the order they should appear. Listed sections come first in
    /// this order; sections not listed keep their built-in order after them; unknown ids are ignored.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub section_order: BTreeMap<String, Vec<String>>,
}

pub fn valid_color(text: &str) -> bool {
    text.len() == 7 && text.starts_with('#') && text[1..].bytes().all(|c| c.is_ascii_hexdigit())
}

impl ReportTemplate {
    pub fn validate(&self) -> Result<(), String> {
        if self.name.trim().is_empty() { return Err("template name is required".into()); }
        for (label, color) in [("primary_color", &self.primary_color), ("accent_color", &self.accent_color)] {
            if let Some(c) = color { if !valid_color(c) { return Err(format!("{label} must look like #0f5c63")); } }
        }
        for (profile, ids) in &self.section_order {
            let mut seen = std::collections::BTreeSet::new();
            if let Some(dup) = ids.iter().find(|id| !seen.insert(id.as_str())) { return Err(format!("section_order for {profile} lists '{dup}' twice")); }
        }
        if let Some(logo) = &self.logo {
            if !matches!(logo.mime.as_str(), "image/png" | "image/jpeg") { return Err("logo must be PNG or JPEG".into()); }
            if logo.data_base64.len() > MAX_LOGO_BYTES * 4 / 3 + 8 { return Err(format!("logo is larger than {} KiB", MAX_LOGO_BYTES / 1024)); }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartKind { #[default] Line, Bar, StackedBar, Area }

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartAggregation { Hourly, Daily, #[default] Monthly, Annual }

/// Unit of the y axis for energy channels (other channels keep their own unit).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnergyUnit { Wh, #[default] Kwh, Mwh }

impl EnergyUnit {
    pub fn label(self) -> &'static str { match self { Self::Wh => "Wh", Self::Kwh => "kWh", Self::Mwh => "MWh" } }
    /// Factor from Wh.
    pub fn from_wh(self) -> f64 { match self { Self::Wh => 1.0, Self::Kwh => 1e-3, Self::Mwh => 1e-6 } }
}

/// A user-defined chart of hourly result channels (RPT-009).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartSpec {
    /// Short identifier (unique within the project's saved charts).
    #[serde(default)]
    pub id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// Channel keys from `results_channels`.
    pub channels: Vec<String>,
    #[serde(default)]
    pub aggregation: ChartAggregation,
    #[serde(default, rename = "type")]
    pub kind: ChartKind,
    /// First day of the range, 1 to 365 (inclusive). Default 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_day: Option<u32>,
    /// Last day of the range, 1 to 365 (inclusive). Default 365.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_day: Option<u32>,
    #[serde(default)]
    pub energy_unit: EnergyUnit,
    /// Fixed upper bound of the y axis (in the chart unit); automatic when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y_max: Option<f64>,
    /// Channels switched off in the legend: kept in the spec but not drawn (series toggle of an interactive viewer).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hidden_channels: Vec<String>,
}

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
    /// Display unit system for this project's reports; the user's setting applies when absent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unit_system: Option<UnitSystem>,
    /// Company report settings embedded in the project (a template applied by name overrides it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<ReportTemplate>,
    /// Saved chart specs printed as extra figures in the extended and planner reports.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub charts: Vec<ChartSpec>,
}

impl Default for ReportSettings {
    fn default() -> Self {
        Self { grid_co2_g_per_kwh: grid_factor(), show_co2_equivalents: true, car_g_co2_per_km: car_factor(),
               tree_kg_co2_per_year: tree_factor(), heatmap_channels: default_heatmaps(), pictures: vec![],
               unit_system: None, template: None, charts: vec![] }
    }
}
