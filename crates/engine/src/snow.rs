// SPDX-License-Identifier: GPL-3.0-or-later
//! Snow cover loss (SIM-014): snowfall input and the monthly report. The coverage model itself
//! is `solarcraft_pv::snow`; a screening approximation, off by default.
use serde::{Deserialize, Serialize};
use solarcraft_model::simmodels::Snow;
use solarcraft_pv::{irradiance::clearsky_haurwitz, snow::Coverage, spa::SolarPosition};
use solarcraft_weather::Hour;

/// Hourly snowfall and coverage coefficients of a run.
pub(crate) struct Run {
    pub coverage: Coverage,
    pub snowfall_cm: Vec<f64>,
    pub from_series: bool,
    /// Ground snow depth per hour (cm) and its threshold, when given.
    pub depth: Option<(Vec<f64>, f64)>,
    /// Townsend monthly model: settings and monthly snowfall totals (cm).
    pub townsend: Option<(solarcraft_model::simmodels::TownsendSnow, [f64; 12])>,
}

impl Run {
    /// Covered fraction after hour `k` of the hourly model.
    pub fn step(&self, covered: f64, k: usize, poa_w_m2: f64, temp_air_c: f64, tilt_deg: f64) -> f64 {
        match &self.depth {
            Some((depth, threshold)) => self.coverage.step_with_depth(covered, self.snowfall_cm[k], depth[k], *threshold, poa_w_m2, temp_air_c, tilt_deg),
            None => self.coverage.step(covered, self.snowfall_cm[k], poa_w_m2, temp_air_c, tilt_deg),
        }
    }

    /// Townsend monthly loss fractions for a plane of `tilt_deg` with monthly insolation (Wh/m²) and mean air temperature.
    pub fn townsend_loss(&self, tilt_deg: f64, poa_wh_m2: &[f64; 12], temp_air_c: &[f64; 12]) -> Option<[f64; 12]> {
        let (cfg, totals) = self.townsend.as_ref()?;
        let model = solarcraft_pv::snow::Townsend { tilt_deg, slant_height_m: cfg.slant_height_m, lower_edge_height_m: cfg.lower_edge_height_m,
            string_factor: cfg.string_factor, angle_of_repose_deg: cfg.angle_of_repose_deg };
        Some(solarcraft_pv::snow::townsend(&model, totals, &cfg.events, &cfg.relative_humidity_pct, temp_air_c, poa_wh_m2))
    }
}

/// Most estimated snowfall hours placed on one calendar day.
const MAX_EVENTS_PER_DAY: usize = 6;
/// Air temperature at or below which estimated snowfall can occur, °C.
const SNOW_TEMPERATURE_C: f64 = 1.0;

pub(crate) fn prepare(cfg: &Snow, hours: &[Hour], month_of: &[usize], sun: &[SolarPosition]) -> Option<Run> {
    if !cfg.has_snowfall() { return None; }
    let coverage = Coverage { threshold_cm_per_h: cfg.threshold_cm_per_h, can_slide_coefficient: cfg.can_slide_coefficient,
        slide_amount_coefficient: cfg.slide_amount_coefficient, strings_per_module: cfg.strings_per_module };
    let depth = (cfg.snow_depth_cm.len() == hours.len()).then(|| (cfg.snow_depth_cm.iter().map(|v| f64::from(*v)).collect(), cfg.threshold_depth_cm));
    if cfg.snowfall_cm.len() == hours.len() {
        let snowfall_cm: Vec<f64> = cfg.snowfall_cm.iter().map(|v| f64::from(*v)).collect();
        let mut totals = [0.0; 12];
        for (k, v) in snowfall_cm.iter().enumerate() { totals[month_of[k]] += v; }
        let townsend = cfg.townsend.clone().map(|t| (t, totals));
        return Some(Run { coverage, snowfall_cm, from_series: true, depth, townsend });
    }
    let townsend = cfg.townsend.clone().map(|t| (t, cfg.monthly_snowfall_cm));
    let mut snowfall = vec![0.0; hours.len()];
    for month in 0..12 {
        let total = cfg.monthly_snowfall_cm[month];
        if total <= 0.0 { continue; }
        // Candidate hours: cold, ranked by clear-sky index (cloudiest first); night hours rank as moderately cloudy.
        let mut candidates: Vec<(f64, usize)> = (0..hours.len()).filter(|&k| month_of[k] == month && hours[k].temp_air <= SNOW_TEMPERATURE_C).map(|k| {
            let clear = clearsky_haurwitz(sun[k].apparent_zenith);
            (if clear > 20.0 { (hours[k].ghi.max(0.0) / clear).min(1.5) } else { 0.4 }, k)
        }).collect();
        candidates.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        let wanted = (total / cfg.event_cm).ceil().max(1.0) as usize;
        let mut per_day = std::collections::HashMap::<usize, usize>::new();
        let mut chosen = vec![];
        for (_, k) in candidates {
            if chosen.len() == wanted { break; }
            let day = per_day.entry(k / 24).or_default();
            if *day < MAX_EVENTS_PER_DAY { *day += 1; chosen.push(k); }
        }
        for &k in &chosen { snowfall[k] += total / chosen.len() as f64; }
    }
    Some(Run { coverage, snowfall_cm: snowfall, from_series: false, depth, townsend })
}

/// Snow cover loss of a run, area-weighted over the arrays (irradiation after soiling, before and after snow).
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SnowResult {
    /// `hourly_series` or `monthly_estimate`; with the Townsend model `townsend_monthly`.
    pub source: String,
    pub snowfall_cm: f64,
    pub annual_loss_pct: f64,
    pub annual_loss_kwh_m2: f64,
    pub monthly_loss_pct: [f64; 12],
    pub monthly_loss_kwh_m2: [f64; 12],
    /// Hours with any part of the plane covered (first array).
    pub covered_hours: u32,
}

pub(crate) fn result(run: &Run, before: &[f64; 12], lost: &[f64; 12], covered_hours: u32) -> SnowResult {
    let source = if run.townsend.is_some() { "townsend_monthly" } else if run.from_series { "hourly_series" } else { "monthly_estimate" };
    let mut r = SnowResult { source: source.into(), snowfall_cm: run.snowfall_cm.iter().sum(), covered_hours, ..Default::default() };
    for m in 0..12 {
        r.monthly_loss_kwh_m2[m] = lost[m];
        r.monthly_loss_pct[m] = if before[m] > 0.0 { lost[m] / before[m] * 100.0 } else { 0.0 };
    }
    let (b, l): (f64, f64) = (before.iter().sum(), lost.iter().sum());
    r.annual_loss_kwh_m2 = l;
    r.annual_loss_pct = if b > 0.0 { l / b * 100.0 } else { 0.0 };
    r
}
