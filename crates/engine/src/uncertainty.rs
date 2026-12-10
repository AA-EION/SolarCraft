// SPDX-License-Identifier: GPL-3.0-or-later
//! Annual-yield statistics and exceedance (Pxx) values.
//!
//! Method: the annual yield is taken as normally distributed around P50 with
//! a total relative standard deviation σ_total, the quadrature sum of the
//! inter-annual variability (divided by √N for an N-year average) and the
//! independent uncertainty components. Then
//! `Pxx = P50 · (1 − z_xx · σ_total)` with `z_xx` the standard-normal quantile
//! of xx % (z90 = 1.2816, z99 = 2.3263), rounded to four decimals.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct YearStats {
    pub years: usize,
    pub mean: f64,
    /// Sample standard deviation (n − 1); zero for a single year.
    pub std_dev: f64,
    pub min: f64,
    pub max: f64,
    /// `std_dev / mean` in percent.
    pub std_dev_pct: f64,
}

pub fn year_stats(values: &[f64]) -> Option<YearStats> {
    if values.is_empty() || values.iter().any(|v| !v.is_finite()) { return None; }
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let std_dev = if values.len() > 1 { (values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt() } else { 0.0 };
    Some(YearStats {
        years: values.len(), mean, std_dev,
        min: values.iter().copied().fold(f64::INFINITY, f64::min),
        max: values.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        std_dev_pct: if mean != 0.0 { std_dev / mean * 100.0 } else { 0.0 },
    })
}

/// Inverse of the standard-normal CDF (Acklam's rational approximation, relative error < 1.2e-9).
#[allow(clippy::excessive_precision)] // Published coefficients, kept verbatim.
fn normal_quantile(p: f64) -> f64 {
    const A: [f64; 6] = [-3.969683028665376e1, 2.209460984245205e2, -2.759285104469687e2, 1.383577518672690e2, -3.066479806614716e1, 2.506628277459239];
    const B: [f64; 5] = [-5.447609879822406e1, 1.615858368580409e2, -1.556989798598866e2, 6.680131188771972e1, -1.328068155288572e1];
    const C: [f64; 6] = [-7.784894002430293e-3, -3.223964580411365e-1, -2.400758277161838, -2.549732539343734, 4.374664141464968, 2.938163982698783];
    const D: [f64; 4] = [7.784695709041462e-3, 3.224671290700398e-1, 2.445134137142996, 3.754408661907416];
    let tail = |q: f64| (((((C[0] * q + C[1]) * q + C[2]) * q + C[3]) * q + C[4]) * q + C[5]) / ((((D[0] * q + D[1]) * q + D[2]) * q + D[3]) * q + 1.0);
    if p < 0.02425 { tail((-2.0 * p.ln()).sqrt()) }
    else if p > 1.0 - 0.02425 { -tail((-2.0 * (1.0 - p).ln()).sqrt()) }
    else {
        let (q, r) = (p - 0.5, (p - 0.5).powi(2));
        (((((A[0] * r + A[1]) * r + A[2]) * r + A[3]) * r + A[4]) * r + A[5]) * q / (((((B[0] * r + B[1]) * r + B[2]) * r + B[3]) * r + B[4]) * r + 1.0)
    }
}

/// `z` for an exceedance probability of `xx` percent (0 < xx < 100), rounded to four decimals.
pub fn z_for_exceedance(xx: f64) -> Option<f64> {
    (xx.is_finite() && xx > 0.0 && xx < 100.0).then(|| (normal_quantile(xx / 100.0) * 1e4).round() / 1e4)
}

/// Quadrature sum of independent relative standard deviations (any consistent unit).
pub fn combine_quadrature(parts: &[f64]) -> f64 { parts.iter().map(|v| v * v).sum::<f64>().sqrt() }

/// `P50 · (1 − z · σ)` with `σ` in percent, never below zero.
pub fn exceedance_value(p50: f64, sigma_total_pct: f64, xx: f64) -> Option<f64> {
    z_for_exceedance(xx).map(|z| (p50 * (1.0 - z * sigma_total_pct / 100.0)).max(0.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statistics_use_the_sample_standard_deviation() {
        let s = year_stats(&[1000.0, 1100.0, 900.0, 1000.0]).unwrap();
        assert_eq!((s.years, s.mean, s.min, s.max), (4, 1000.0, 900.0, 1100.0));
        assert!((s.std_dev - (20000.0_f64 / 3.0).sqrt()).abs() < 1e-9);
        assert!((s.std_dev_pct - s.std_dev / 10.0).abs() < 1e-12);
        let one = year_stats(&[5.0]).unwrap();
        assert_eq!((one.std_dev, one.min, one.max), (0.0, 5.0, 5.0));
        assert!(year_stats(&[]).is_none() && year_stats(&[f64::NAN]).is_none());
    }

    #[test]
    fn quantiles_match_the_published_constants() {
        assert_eq!(z_for_exceedance(90.0), Some(1.2816));
        assert_eq!(z_for_exceedance(99.0), Some(2.3263));
        assert_eq!(z_for_exceedance(95.0), Some(1.6449));
        assert_eq!(z_for_exceedance(50.0), Some(0.0));
        assert_eq!(z_for_exceedance(10.0), Some(-1.2816));
        assert_eq!(z_for_exceedance(75.0), Some(0.6745));
        assert!(z_for_exceedance(0.0).is_none() && z_for_exceedance(100.0).is_none() && z_for_exceedance(f64::NAN).is_none());
    }

    #[test]
    fn exceedance_formula() {
        assert!((combine_quadrature(&[3.0, 4.0]) - 5.0).abs() < 1e-12);
        let p90 = exceedance_value(1000.0, 5.0, 90.0).unwrap();
        assert!((p90 - 1000.0 * (1.0 - 1.2816 * 0.05)).abs() < 1e-9);
        assert_eq!(exceedance_value(1000.0, 5.0, 50.0), Some(1000.0));
        assert_eq!(exceedance_value(1000.0, 90.0, 99.0), Some(0.0));
        assert!(exceedance_value(1000.0, 5.0, 10.0).unwrap() > 1000.0);
    }
}
