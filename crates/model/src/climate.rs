// SPDX-License-Identifier: GPL-3.0-or-later
//! Site climate extensions: far-horizon profile, monthly albedo, daylight-saving
//! rule for civil-time profiles, additional weather years and the inputs of the
//! P50/P90 yield-uncertainty estimate. Every item is optional so that projects
//! written before they existed load and simulate unchanged.
use crate::horizon::SiteShade;
use serde::{Deserialize, Serialize};

/// A far-horizon profile as the user supplied it: compass azimuth (degrees
/// clockwise from north) and elevation angle, sorted by increasing azimuth.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HorizonProfile {
    /// Where the profile came from (file name, "manual", …).
    #[serde(default)]
    pub source: String,
    /// `[azimuth°, elevation°]`, azimuth in [0, 360), strictly increasing.
    pub points: Vec<[f64; 2]>,
}

impl HorizonProfile {
    /// Check azimuth range, elevation range and strictly increasing azimuths.
    pub fn validate_points(points: &[[f64; 2]]) -> Result<(), String> {
        if points.len() < 2 { return Err("A horizon needs at least two points.".into()); }
        for (i, [az, el]) in points.iter().enumerate() {
            if !az.is_finite() || !(0.0..360.0).contains(az) {
                return Err(format!("Point {}: azimuth {az} must be in [0, 360)° clockwise from north.", i + 1));
            }
            if !el.is_finite() || !(0.0..=90.0).contains(el) {
                return Err(format!("Point {}: elevation {el} must be between 0 and 90°.", i + 1));
            }
        }
        if let Some(i) = points.windows(2).position(|pair| pair[0][0] >= pair[1][0]) {
            return Err(format!("Azimuths must be unique and increasing (points {} and {}).", i + 1, i + 2));
        }
        Ok(())
    }

    pub fn new(source: impl Into<String>, points: Vec<[f64; 2]>) -> Result<Self, String> {
        Self::validate_points(&points)?;
        Ok(Self { source: source.into(), points })
    }

    pub fn valid(&self) -> bool { Self::validate_points(&self.points).is_ok() }

    /// One elevation per compass degree, interpolated linearly and wrapping through north.
    pub fn to_site_shade(&self) -> SiteShade {
        SiteShade::Horizon { elevation_deg: interpolate_horizon_360(&self.points) }
    }
}

/// Linear interpolation of sorted `[azimuth, elevation]` points onto 360 whole
/// compass degrees; the profile wraps through north.
pub fn interpolate_horizon_360(points: &[[f64; 2]]) -> Vec<f64> {
    let first = points[0];
    let last = points[points.len() - 1];
    (0..360).map(|degree| {
        let az = f64::from(degree);
        let i = points.partition_point(|p| p[0] <= az);
        let a = if i == 0 { [last[0] - 360.0, last[1]] } else { points[i - 1] };
        let b = points.get(i).copied().unwrap_or([first[0] + 360.0, first[1]]);
        a[1] + (b[1] - a[1]) * (az - a[0]) / (b[0] - a[0])
    }).collect()
}

/// Daylight-saving rule used to map civil-time schedules (loads, time-of-use
/// tariffs) onto the standard-time simulation. The simulation itself always
/// runs in local standard time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DstRule {
    /// Schedules are already in local standard time.
    #[default]
    None,
    /// European Union: last Sunday of March to last Sunday of October, switching at 01:00 UTC.
    Eu,
    /// United States: second Sunday of March to first Sunday of November, switching at 02:00 local time.
    Us,
}

impl DstRule {
    pub fn is_none(&self) -> bool { matches!(self, DstRule::None) }
}

/// A recorded, reversible correction of the project's weather (SITE-008). The source series stays in
/// the project file under `original.hash`; `revert` points the project back to it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherCorrection {
    /// Target monthly GHI sums, kWh/m²; `None` months keep their values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ghi_monthly_kwh_m2: Option<[Option<f64>; 12]>,
    #[serde(default)]
    pub temperature_offset_c: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub albedo: Option<f64>,
    /// Factors the monthly scaling applied to GHI, DNI and DHI.
    pub ghi_factors: [f64; 12],
    /// The weather the correction started from.
    pub original: crate::WeatherRef,
    /// The site albedo before the override (value and origin), restored on revert.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_albedo: Option<crate::Field<f64>>,
    pub applied_unix: i64,
}

/// An additional weather year stored in the project (see `import_weather_years`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WeatherYearRef {
    pub year: i32,
    /// SHA-256 of the stored weather JSON.
    pub hash: String,
    pub provider: String,
    pub summary: String,
}

/// Inputs of the P50/P90 estimate. Percentages are one standard deviation
/// relative to the mean annual energy. The defaults are generic planning
/// values, not site-specific; replace them with values from your data provider.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct UncertaintyInputs {
    /// Inter-annual variability σ (%). Used when no multi-year weather is
    /// attached; `None` falls back to [`UncertaintyInputs::DEFAULT_IAV_PCT`].
    pub iav_sigma_pct: Option<f64>,
    /// Years the yield expectation is averaged over (σ_iav / √N).
    pub years_averaged: u32,
    pub weather_data_pct: f64,
    pub transposition_pct: f64,
    pub pv_model_pct: f64,
    pub soiling_pct: f64,
    pub other_pct: f64,
}

impl UncertaintyInputs {
    pub const DEFAULT_IAV_PCT: f64 = 2.5;

    pub fn valid(&self) -> bool {
        self.years_averaged >= 1
            && self.iav_sigma_pct.is_none_or(|v| (0.0..=100.0).contains(&v))
            && self.components().iter().all(|(_, v)| (0.0..=100.0).contains(v))
    }

    pub fn components(&self) -> [(&'static str, f64); 5] {
        [("weather_data", self.weather_data_pct), ("transposition", self.transposition_pct),
         ("pv_model", self.pv_model_pct), ("soiling", self.soiling_pct), ("other", self.other_pct)]
    }
}

impl Default for UncertaintyInputs {
    fn default() -> Self {
        Self { iav_sigma_pct: None, years_averaged: 1, weather_data_pct: 3.0, transposition_pct: 1.5,
            pv_model_pct: 1.5, soiling_pct: 1.0, other_pct: 1.0 }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn horizon_validation() {
        assert!(HorizonProfile::new("t", vec![[0.0, 5.0], [180.0, 20.0]]).is_ok());
        assert!(HorizonProfile::new("t", vec![[0.0, 5.0]]).is_err());
        assert!(HorizonProfile::new("t", vec![[0.0, 5.0], [360.0, 5.0]]).is_err());
        assert!(HorizonProfile::new("t", vec![[0.0, 5.0], [90.0, 91.0]]).is_err());
        assert!(HorizonProfile::new("t", vec![[0.0, 5.0], [90.0, -1.0]]).is_err());
        assert!(HorizonProfile::new("t", vec![[90.0, 5.0], [10.0, 5.0]]).is_err());
        assert!(HorizonProfile::new("t", vec![[10.0, 5.0], [10.0, 6.0]]).is_err());
    }

    #[test]
    fn interpolation_wraps_through_north() {
        let e = interpolate_horizon_360(&[[10.0, 20.0], [350.0, 10.0]]);
        assert_eq!((e[350], e[0], e[10]), (10.0, 15.0, 20.0));
    }

    #[test]
    fn uncertainty_defaults_are_valid() {
        let u = UncertaintyInputs::default();
        assert!(u.valid());
        assert!(!UncertaintyInputs { years_averaged: 0, ..u.clone() }.valid());
        assert!(!UncertaintyInputs { soiling_pct: -1.0, ..u }.valid());
        let partial: UncertaintyInputs = serde_json::from_str(r#"{"pv_model_pct": 2.0}"#).unwrap();
        assert_eq!((partial.pv_model_pct, partial.weather_data_pct), (2.0, 3.0));
    }
}
