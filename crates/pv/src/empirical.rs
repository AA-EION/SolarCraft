// SPDX-License-Identifier: GPL-3.0-or-later
//! Empirical two-anchor module model.
//!
//! The module is described by its datasheet points at STC and at one
//! part-load irradiance `G_L` (open-circuit voltage, short-circuit current and
//! the maximum power point at both). Open-circuit voltage follows a
//! logarithmic fit through both points, short-circuit current a line above
//! `G_L` that bends to the origin below it, and the fill factor a rational
//! function `G / (aG² + bG + c)` whose stationary point sits at the reference
//! with the larger fill factor. Temperature shifts open-circuit voltage and
//! short-circuit current with their coefficients and scales the power so that
//! the relative power coefficient holds at STC.
//!
//! The engine evaluates curves through single-diode parameters. [`EmpiricalRef::at`]
//! therefore keeps the shape (ideality, series and shunt resistance) of a
//! fitted De Soto model and re-solves photocurrent and saturation current so
//! that the curve's open-circuit voltage and maximum power equal the empirical
//! values.
use crate::diode::{calcparams_desoto, DeSotoRef, DiodeParams};

/// Datasheet points of the empirical model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EmpiricalPoints {
    pub v_oc: f64, pub i_sc: f64, pub v_mp: f64, pub i_mp: f64,
    /// Part-load irradiance, W/m².
    pub g_part: f64,
    pub v_oc_part: f64, pub i_sc_part: f64, pub v_mp_part: f64, pub i_mp_part: f64,
    /// Open-circuit voltage coefficient, V/K.
    pub beta_voc: f64,
    /// Short-circuit current coefficient, A/K.
    pub alpha_sc: f64,
    /// Relative power coefficient, 1/K (e.g. −0.0041).
    pub gamma: f64,
}

/// Operating anchors at one irradiance and temperature.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Anchors { pub i_sc: f64, pub v_oc: f64, pub i_mp: f64, pub v_mp: f64 }

impl Anchors {
    pub fn p_mp(&self) -> f64 { self.i_mp * self.v_mp }
}

#[derive(Debug, Clone, Copy)]
pub struct EmpiricalRef {
    p: EmpiricalPoints,
    g0: f64,
    isc_slope: f64, isc_intercept: f64,
    ratio_slope: f64, ratio_intercept: f64,
    ff: (f64, f64, f64),
    shape: DeSotoRef,
}

const G_STC: f64 = 1000.0;

impl EmpiricalRef {
    /// Builds the fit; `None` when the points cannot define it.
    pub fn new(p: EmpiricalPoints, shape: DeSotoRef) -> Option<Self> {
        let values = [p.v_oc, p.i_sc, p.v_mp, p.i_mp, p.g_part, p.v_oc_part, p.i_sc_part, p.v_mp_part, p.i_mp_part];
        if values.iter().any(|v| !v.is_finite() || *v <= 0.0) || !p.beta_voc.is_finite() || !p.alpha_sc.is_finite() || !p.gamma.is_finite() {
            return None;
        }
        if p.g_part >= G_STC || p.v_oc_part >= p.v_oc || p.v_mp >= p.v_oc || p.i_mp >= p.i_sc
            || p.v_mp_part >= p.v_oc_part || p.i_mp_part >= p.i_sc_part {
            return None;
        }
        let g0 = ((p.v_oc * p.g_part.ln() - p.v_oc_part * G_STC.ln()) / (p.v_oc - p.v_oc_part)).exp();
        if !(g0.is_finite() && g0 > 0.0 && g0 < p.g_part) { return None; }
        let line = |y_part: f64, y_stc: f64| {
            let slope = (y_stc - y_part) / (G_STC - p.g_part);
            (slope, y_stc - slope * G_STC)
        };
        let (isc_slope, isc_intercept) = line(p.i_sc_part, p.i_sc);
        let (ratio_slope, ratio_intercept) = line(p.i_mp_part / p.i_sc_part, p.i_mp / p.i_sc);
        let ff_stc = p.v_mp * p.i_mp / (p.v_oc * p.i_sc);
        let ff_part = p.v_mp_part * p.i_mp_part / (p.v_oc_part * p.i_sc_part);
        let ff = if ff_stc == ff_part {
            (0.0, 1.0 / ff_stc, 0.0)
        } else {
            let ((gh, ffh), (gl, ffl)) = if ff_stc > ff_part { ((G_STC, ff_stc), (p.g_part, ff_part)) } else { ((p.g_part, ff_part), (G_STC, ff_stc)) };
            let a = (ffh - ffl) * gl / (ffh * ffl * (gh - gl).powi(2));
            (a, 1.0 / ffh - 2.0 * a * gh, a * gh * gh)
        };
        Some(Self { p, g0, isc_slope, isc_intercept, ratio_slope, ratio_intercept, ff, shape })
    }

    fn fitted_isc(&self, g: f64) -> f64 {
        if g > self.p.g_part { return self.isc_slope * g + self.isc_intercept; }
        let gl = self.p.g_part;
        -self.isc_intercept / (gl * gl) * g * g + (self.isc_slope + 2.0 * self.isc_intercept / gl) * g
    }

    fn fitted_ratio(&self, g: f64) -> f64 {
        let part = self.p.i_mp_part / self.p.i_sc_part;
        if g < self.p.g_part && self.ratio_intercept <= 0.0 { return part * g / self.p.g_part; }
        if g < self.p.g_part && self.ratio_intercept >= 1.0 { return 1.0 - (1.0 - part) * g / self.p.g_part; }
        self.ratio_slope * g + self.ratio_intercept
    }

    /// Short-circuit, open-circuit and maximum-power anchors at irradiance `g`
    /// (W/m²) and cell temperature `t` (°C); `None` when the module produces nothing.
    pub fn anchors(&self, g: f64, t: f64) -> Option<Anchors> {
        let p = &self.p;
        let (a, b, c) = self.ff;
        let dv = (t - 25.0) * p.beta_voc;
        let di = (t - 25.0) * p.alpha_sc;
        let temperature_ratio = (1.0 + (t - 25.0) * p.gamma) / ((p.v_oc + dv) * (p.i_sc + di) / (p.v_oc * p.i_sc));
        let ff = g / ((a * g + b) * g + c);
        let log_span = (G_STC / self.g0).ln();
        if [g, ff, temperature_ratio].iter().any(|v| v.is_nan() || *v <= 0.0) || p.v_oc * (g / self.g0).ln() <= dv * log_span { return None; }
        let v_oc = p.v_oc * (g / self.g0).ln() / log_span + dv;
        let i_sc = self.fitted_isc(g) + di * g / G_STC;
        // Maximum power is FF·Voc·Isc times the temperature ratio; the fitted
        // current ratio splits it into current and voltage, each kept below
        // its open-circuit or short-circuit bound.
        let product = ff * temperature_ratio;
        let mut i_ratio = self.fitted_ratio(g);
        let mut v_ratio = product / i_ratio;
        if v_ratio >= 1.0 { i_ratio = 0.99 * i_ratio * v_ratio; v_ratio = 0.99; }
        if i_ratio >= 1.0 { v_ratio = 0.99 * v_ratio * i_ratio; i_ratio = 0.99; }
        let i_mp = i_sc * i_ratio;
        let v_mp = v_oc * v_ratio;
        let ok = v_oc > 0.0 && i_sc > 0.0 && i_mp > i_sc / 2.0 && v_mp > v_oc / 2.0 && i_mp.is_finite() && v_mp.is_finite();
        ok.then_some(Anchors { i_sc, v_oc, i_mp, v_mp })
    }

    /// Single-diode parameters whose open-circuit voltage and maximum power
    /// match the empirical anchors at `g` and `t`.
    pub fn at(&self, g: f64, t: f64) -> DiodeParams {
        let base = calcparams_desoto(g, t, &self.shape);
        let Some(target) = self.anchors(g, t) else {
            return DiodeParams { i_l: 0.0, ..base };
        };
        let with_photocurrent = |i_l: f64| {
            let leak = target.v_oc / base.r_sh;
            let i_0 = (i_l - leak) / (target.v_oc / base.n_ns_vth).exp_m1();
            DiodeParams { i_l, i_0, ..base }
        };
        let goal = target.p_mp();
        let mut i_l = target.i_sc.max(1e-9);
        let mut best = with_photocurrent(i_l);
        for _ in 0..8 {
            let candidate = with_photocurrent(i_l);
            if !(candidate.i_0 > 0.0 && candidate.i_0.is_finite()) { break; }
            best = candidate;
            let power = candidate.mpp().2;
            if power.is_nan() || power <= 0.0 { break; }
            let ratio = goal / power;
            if (ratio - 1.0).abs() < 1e-7 { break; }
            i_l *= ratio;
        }
        if best.i_0 > 0.0 && best.i_0.is_finite() { best } else { base }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::diode::{fit_desoto, Datasheet};

    fn points() -> EmpiricalPoints {
        EmpiricalPoints {
            v_oc: 38.4, i_sc: 8.97, v_mp: 31.4, i_mp: 8.37, g_part: 200.0,
            v_oc_part: 35.8, i_sc_part: 1.79, v_mp_part: 30.7, i_mp_part: 1.65,
            beta_voc: -0.11904, alpha_sc: 0.0045747, gamma: -0.0041,
        }
    }

    fn reference() -> EmpiricalRef {
        let p = points();
        let shape = fit_desoto(&Datasheet { v_oc: p.v_oc, i_sc: p.i_sc, v_mp: p.v_mp, i_mp: p.i_mp,
            alpha_sc: p.alpha_sc, beta_voc: p.beta_voc, cells_in_series: 60, gamma_pmp: p.gamma * 100.0 }).unwrap();
        EmpiricalRef::new(p, shape).unwrap()
    }

    #[test]
    fn anchors_reproduce_both_datasheet_points() {
        let r = reference();
        let stc = r.anchors(1000.0, 25.0).unwrap();
        assert!((stc.v_oc - 38.4).abs() < 1e-9 && (stc.i_sc - 8.97).abs() < 1e-9);
        assert!((stc.p_mp() - 31.4 * 8.37).abs() < 1e-6, "{stc:?}");
        let part = r.anchors(200.0, 25.0).unwrap();
        assert!((part.v_oc - 35.8).abs() < 1e-9 && (part.i_sc - 1.79).abs() < 1e-9);
        assert!((part.p_mp() - 30.7 * 1.65).abs() < 1e-6, "{part:?}");
    }

    #[test]
    fn power_follows_the_relative_coefficient() {
        let r = reference();
        let expected = 1.0 - 30.0 * 0.0041;
        let ratio = |g: f64| r.anchors(g, 55.0).unwrap().p_mp() / r.anchors(g, 25.0).unwrap().p_mp();
        assert!((ratio(1000.0) - expected).abs() < 1e-9);
        // Away from STC the voltage shift weighs relatively more.
        for g in [150.0, 400.0] { assert!((ratio(g) - expected).abs() < 0.02, "{g}: {}", ratio(g)); }
    }

    #[test]
    fn short_circuit_current_bends_smoothly_to_the_origin() {
        let r = reference();
        let h = 1e-4;
        let left = (r.fitted_isc(200.0) - r.fitted_isc(200.0 - h)) / h;
        let right = (r.fitted_isc(200.0 + h) - r.fitted_isc(200.0)) / h;
        assert!((left - right).abs() < 1e-6);
        assert!(r.fitted_isc(1e-6).abs() < 1e-6);
    }

    #[test]
    fn diode_parameters_match_open_circuit_voltage_and_power() {
        let r = reference();
        for (g, t) in [(1000.0, 25.0), (600.0, 45.0), (200.0, 15.0), (80.0, 10.0)] {
            let a = r.anchors(g, t).unwrap();
            let d = r.at(g, t);
            assert!((d.voc() - a.v_oc).abs() < 1e-6 * a.v_oc, "{g} {t}");
            assert!((d.mpp().2 / a.p_mp() - 1.0).abs() < 1e-5, "{g} {t}: {} vs {}", d.mpp().2, a.p_mp());
        }
        assert_eq!(r.at(0.0, 20.0).i_l, 0.0);
    }

    #[test]
    fn inconsistent_part_load_points_are_rejected() {
        let p = points();
        let shape = reference().shape;
        assert!(EmpiricalRef::new(EmpiricalPoints { v_oc_part: 39.0, ..p }, shape).is_none());
        assert!(EmpiricalRef::new(EmpiricalPoints { g_part: 0.0, ..p }, shape).is_none());
    }
}
