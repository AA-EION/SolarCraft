// SPDX-License-Identifier: GPL-3.0-or-later
//! Weather correction workflow (SITE-008): monthly GHI scaling to target values, an air
//! temperature offset, and the provider mismatch table of two datasets for one site.
//!
//! A correction never edits the stored source series: it computes a new series and a record
//! (the spec, the factors actually applied and the original series' hash) that the project
//! keeps, so the correction can be shown, changed and reverted.
use crate::Weather;
use serde::{Deserialize, Serialize};
use solarcraft_pv::civil_from_days;

/// What the user asks for. Every part is optional; an empty spec changes nothing.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct CorrectionSpec {
    /// Target monthly GHI sums (kWh/m²). A month with `null` keeps its values.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ghi_monthly_kwh_m2: Option<[Option<f64>; 12]>,
    /// Added to every air temperature, K.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub temperature_offset_c: f64,
    /// Ground albedo replacing the site value (applied to the project, not to the series).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub albedo: Option<f64>,
}

fn is_zero(v: &f64) -> bool { *v == 0.0 }

impl CorrectionSpec {
    pub fn is_empty(&self) -> bool { self.ghi_monthly_kwh_m2.is_none() && self.temperature_offset_c == 0.0 && self.albedo.is_none() }

    pub fn validate(&self) -> Result<(), String> {
        if let Some(targets) = &self.ghi_monthly_kwh_m2 {
            for (m, t) in targets.iter().enumerate() {
                if let Some(t) = t { if !t.is_finite() || *t < 0.0 || *t > 400.0 { return Err(format!("the GHI target of month {} must be between 0 and 400 kWh/m²", m + 1)); } }
            }
        }
        if !self.temperature_offset_c.is_finite() || self.temperature_offset_c.abs() > 15.0 { return Err("the temperature offset must be within ±15 K".into()); }
        if let Some(a) = self.albedo { if !a.is_finite() || !(0.0..=1.0).contains(&a) { return Err("the albedo must be between 0 and 1".into()); } }
        Ok(())
    }
}

/// Month (0-based) of a record in the site's standard time.
fn month_of(unix_mid: i64, utc_offset_h: f64) -> usize {
    let local = unix_mid + (utc_offset_h * 3600.0).round() as i64;
    civil_from_days(local.div_euclid(86400)).1 as usize - 1
}

/// Monthly GHI sums, kWh/m², and mean air temperature, °C (months without data are NaN).
pub fn monthly(w: &Weather, utc_offset_h: f64) -> ([f64; 12], [f64; 12]) {
    let (mut ghi, mut t, mut n) = ([0.0; 12], [0.0; 12], [0usize; 12]);
    for h in &w.hours {
        let m = month_of(h.unix_mid, utc_offset_h);
        if h.ghi.is_finite() { ghi[m] += h.ghi / 1000.0; }
        if h.temp_air.is_finite() { t[m] += h.temp_air; n[m] += 1; }
    }
    for m in 0..12 { t[m] = if n[m] > 0 { t[m] / n[m] as f64 } else { f64::NAN }; }
    (ghi, t)
}

/// Result of applying a spec: the corrected series and the factors that were used.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Applied {
    /// Factor applied to GHI, DNI and DHI of each month (1 when untouched).
    pub ghi_factors: [f64; 12],
    pub ghi_before_kwh_m2: [f64; 12],
    pub ghi_after_kwh_m2: [f64; 12],
    pub temperature_offset_c: f64,
}

/// Scale the irradiance components of each month so that the GHI sum matches its target and shift the
/// temperature. DNI and DHI use the month's GHI factor, keeping the component closure `GHI = DHI + DNI·cos z`.
pub fn apply(source: &Weather, spec: &CorrectionSpec, utc_offset_h: f64) -> Result<(Weather, Applied), String> {
    spec.validate()?;
    let (before, _) = monthly(source, utc_offset_h);
    let mut factors = [1.0; 12];
    if let Some(targets) = &spec.ghi_monthly_kwh_m2 {
        for m in 0..12 {
            let Some(target) = targets[m] else { continue };
            if before[m] > 0.0 { factors[m] = target / before[m]; }
            else if target > 0.0 { return Err(format!("month {} has no irradiance to scale towards {target} kWh/m²", m + 1)); }
        }
    }
    let mut w = source.clone();
    for h in &mut w.hours {
        let m = month_of(h.unix_mid, utc_offset_h);
        if factors[m] != 1.0 { h.ghi *= factors[m]; h.dni *= factors[m]; h.dhi *= factors[m]; }
        h.temp_air += spec.temperature_offset_c;
    }
    let (after, _) = monthly(&w, utc_offset_h);
    let mut notes = vec![];
    if let Some(targets) = &spec.ghi_monthly_kwh_m2 { notes.push(format!("Monthly GHI scaled to targets for {} months.", targets.iter().flatten().count())); }
    if spec.temperature_offset_c != 0.0 { notes.push(format!("Air temperature offset {:+.2} K applied.", spec.temperature_offset_c)); }
    if !notes.is_empty() {
        w.provenance.dataset = format!("{} (corrected)", w.provenance.dataset);
        w.provenance.notes.push(format!("Correction: {}", notes.join(" ")));
    }
    Ok((w, Applied { ghi_factors: factors, ghi_before_kwh_m2: before, ghi_after_kwh_m2: after, temperature_offset_c: spec.temperature_offset_c }))
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MonthRow {
    pub month: u32,
    pub ghi_a_kwh_m2: f64,
    pub ghi_b_kwh_m2: f64,
    /// B / A.
    pub ghi_ratio: Option<f64>,
    pub temp_a_c: Option<f64>,
    pub temp_b_c: Option<f64>,
    pub temp_diff_c: Option<f64>,
    pub flagged: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Comparison {
    pub months: Vec<MonthRow>,
    pub annual_ghi_a_kwh_m2: f64,
    pub annual_ghi_b_kwh_m2: f64,
    pub annual_ratio: Option<f64>,
    pub threshold_pct: f64,
    pub flagged_months: usize,
    pub annual_flagged: bool,
    pub messages: Vec<String>,
}

fn finite(v: f64) -> Option<f64> { v.is_finite().then_some(v) }

/// Monthly ratio table of two datasets for the same site. A month is flagged when the GHI differs by more than
/// `threshold_pct`; the annual total is flagged by the same rule.
pub fn compare(a: &Weather, b: &Weather, utc_offset_h: f64, threshold_pct: f64) -> Comparison {
    let ((ga, ta), (gb, tb)) = (monthly(a, utc_offset_h), monthly(b, utc_offset_h));
    let months: Vec<MonthRow> = (0..12).map(|m| {
        let ratio = (ga[m] > 0.0).then(|| gb[m] / ga[m]);
        MonthRow { month: m as u32 + 1, ghi_a_kwh_m2: ga[m], ghi_b_kwh_m2: gb[m], ghi_ratio: ratio, temp_a_c: finite(ta[m]), temp_b_c: finite(tb[m]),
            temp_diff_c: finite(tb[m] - ta[m]), flagged: ratio.is_some_and(|r| (r - 1.0).abs() * 100.0 > threshold_pct) }
    }).collect();
    let (sa, sb): (f64, f64) = (ga.iter().sum(), gb.iter().sum());
    let annual_ratio = (sa > 0.0).then(|| sb / sa);
    let annual_flagged = annual_ratio.is_some_and(|r| (r - 1.0).abs() * 100.0 > threshold_pct);
    let flagged_months = months.iter().filter(|r| r.flagged).count();
    let mut messages = vec![];
    if annual_flagged { messages.push(format!("Annual GHI differs by {:+.1} % between the datasets (limit {threshold_pct} %).", (annual_ratio.unwrap_or(1.0) - 1.0) * 100.0)); }
    if flagged_months > 0 { messages.push(format!("{flagged_months} months differ by more than {threshold_pct} %.")); }
    if (a.latitude - b.latitude).abs() > 0.5 || (a.longitude - b.longitude).abs() > 0.5 { messages.push("The datasets are for locations more than 0.5° apart.".into()); }
    Comparison { months, annual_ghi_a_kwh_m2: sa, annual_ghi_b_kwh_m2: sb, annual_ratio, threshold_pct, flagged_months, annual_flagged, messages }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::synthetic_clear_sky;

    #[test]
    fn monthly_scaling_hits_the_targets_and_leaves_other_months_alone() {
        let w = synthetic_clear_sky(47.0, 8.0, 2025);
        let (before, t0) = monthly(&w, 1.0);
        let mut targets = [None; 12];
        targets[5] = Some(150.0);
        targets[0] = Some(before[0] * 0.8);
        let spec = CorrectionSpec { ghi_monthly_kwh_m2: Some(targets), temperature_offset_c: 1.5, albedo: Some(0.3) };
        let (c, applied) = apply(&w, &spec, 1.0).unwrap();
        let (after, t1) = monthly(&c, 1.0);
        assert!((after[5] - 150.0).abs() < 1e-6 && (after[0] - before[0] * 0.8).abs() < 1e-6);
        for m in [1, 2, 3, 4, 6, 7, 8, 9, 10, 11] { assert_eq!(after[m].to_bits(), before[m].to_bits(), "month {m}"); assert!((t1[m] - t0[m] - 1.5).abs() < 1e-9); }
        assert!((applied.ghi_factors[5] - 150.0 / before[5]).abs() < 1e-12 && applied.ghi_factors[3] == 1.0);
        assert!(c.provenance.dataset.ends_with("(corrected)") && c.provenance.notes.last().unwrap().starts_with("Correction:"));
        // The source is untouched and an empty spec is the identity.
        assert!(monthly(&w, 1.0).0 == before);
        let (same, _) = apply(&w, &CorrectionSpec::default(), 1.0).unwrap();
        assert!(same.hours.iter().zip(&w.hours).all(|(a, b)| a.ghi.to_bits() == b.ghi.to_bits() && a.dni.to_bits() == b.dni.to_bits() && a.temp_air.to_bits() == b.temp_air.to_bits()));
        assert_eq!(same.provenance, w.provenance);
        assert!(CorrectionSpec::default().is_empty() && !spec.is_empty());
    }

    #[test]
    fn invalid_specs_are_refused() {
        let w = synthetic_clear_sky(47.0, 8.0, 2025);
        let mut t = [None; 12];
        t[0] = Some(-1.0);
        assert!(apply(&w, &CorrectionSpec { ghi_monthly_kwh_m2: Some(t), ..Default::default() }, 0.0).is_err());
        assert!(apply(&w, &CorrectionSpec { temperature_offset_c: 40.0, ..Default::default() }, 0.0).is_err());
        assert!(apply(&w, &CorrectionSpec { albedo: Some(1.5), ..Default::default() }, 0.0).is_err());
    }

    #[test]
    fn provider_mismatch_table_flags_months_beyond_the_threshold() {
        let a = synthetic_clear_sky(47.0, 8.0, 2025);
        let mut targets = [None; 12];
        let (ga, _) = monthly(&a, 0.0);
        targets[6] = Some(ga[6] * 1.12);
        let (b, _) = apply(&a, &CorrectionSpec { ghi_monthly_kwh_m2: Some(targets), temperature_offset_c: -0.7, albedo: None }, 0.0).unwrap();
        let c = compare(&a, &b, 0.0, 5.0);
        assert_eq!(c.months.len(), 12);
        assert_eq!(c.flagged_months, 1);
        assert!(c.months[6].flagged && (c.months[6].ghi_ratio.unwrap() - 1.12).abs() < 1e-9);
        assert!((c.months[2].temp_diff_c.unwrap() + 0.7).abs() < 1e-9);
        assert!(!c.annual_flagged && (c.annual_ratio.unwrap() - 1.0).abs() < 0.02);
        assert!(!c.messages.is_empty());
        assert_eq!(compare(&a, &a, 0.0, 5.0).flagged_months, 0);
    }
}
