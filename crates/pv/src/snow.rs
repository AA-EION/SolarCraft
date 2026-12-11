// SPDX-License-Identifier: GPL-3.0-or-later
//! Snow cover on a tilted plane, hourly (SIM-014).
//!
//! Approximation after Marion, Schaefer, Caine and Sanchez (2013), "Measured and modeled
//! photovoltaic system energy losses from snow for Colorado and Wisconsin locations",
//! Solar Energy 97, in the hourly coverage form of Ryberg and Freeman (2017), NREL/TP-6A20-68705:
//!
//! * an hour with snowfall at or above the threshold covers the plane completely;
//! * otherwise, if the air temperature is above `poa / can_slide_coefficient` (a limit that falls
//!   as the plane-of-array irradiance rises), the covered fraction shrinks by
//!   `slide_amount_coefficient * sin(tilt)` per hour;
//! * the DC loss follows the lower-edge blocking of cell strings: with `n` strings per module a
//!   covered fraction `c` shuts down `ceil(c n) / n` of the module.
//!
//! SolarCraft deviation: the tilt used for the slide rate is never below 5 degrees, because
//! the published form never clears a flat plane while real flat roofs lose snow by melting.
//! With a ground snow depth series, [`Coverage::step_with_depth`] adds the low-tilt check of
//! Ryberg and Freeman (2017) as pvlib-python's `coverage_nrel` does: snowfall only covers the plane
//! while the ground depth reaches `threshold_depth_cm`, and all snow is gone below it.
//!
//! [`townsend`] is the monthly model of Townsend and Powers (2011) with the string factor of
//! Townsend and Previtali (2023), after pvlib-python's `loss_townsend` (BSD-3-Clause).
//!
//! The model is a screening estimate: it ignores drifting, wind removal, rear-side cover and
//! ground-reflection gains from snow-covered ground beyond the site albedo setting.

/// Coefficients of the coverage model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Coverage {
    /// Hourly snowfall (cm) that fully covers the plane.
    pub threshold_cm_per_h: f64,
    /// Negative; the sliding temperature limit is `poa / can_slide_coefficient` (°C).
    pub can_slide_coefficient: f64,
    /// Fraction of the plane cleared per hour at 90° tilt when sliding is possible.
    pub slide_amount_coefficient: f64,
    /// Cell strings per module for the DC loss.
    pub strings_per_module: u32,
}

impl Default for Coverage {
    fn default() -> Self { Self { threshold_cm_per_h: 1.0, can_slide_coefficient: -80.0, slide_amount_coefficient: 0.197, strings_per_module: 3 } }
}

/// Lowest tilt used for the slide rate, degrees.
pub const MIN_SLIDE_TILT_DEG: f64 = 5.0;

impl Coverage {
    /// Covered fraction after one hour, from the fraction at its start.
    pub fn step(&self, covered: f64, snowfall_cm: f64, poa_w_m2: f64, temp_air_c: f64, tilt_deg: f64) -> f64 {
        if snowfall_cm >= self.threshold_cm_per_h { return 1.0; }
        if covered <= 0.0 { return 0.0; }
        let can_slide = temp_air_c > poa_w_m2.max(0.0) / self.can_slide_coefficient;
        if !can_slide { return covered; }
        let slide = self.slide_amount_coefficient * tilt_deg.clamp(MIN_SLIDE_TILT_DEG, 90.0).to_radians().sin();
        (covered - slide).max(0.0)
    }

    /// As [`Coverage::step`] with the snow depth on the ground at the start of the hour (cm):
    /// below `threshold_depth_cm` the plane is clear and snowfall does not cover it.
    #[allow(clippy::too_many_arguments)]
    pub fn step_with_depth(&self, covered: f64, snowfall_cm: f64, depth_cm: f64, threshold_depth_cm: f64,
        poa_w_m2: f64, temp_air_c: f64, tilt_deg: f64) -> f64 {
        if depth_cm < threshold_depth_cm { return 0.0; }
        self.step(covered, snowfall_cm, poa_w_m2, temp_air_c, tilt_deg)
    }

    /// Fraction of the module's DC output lost for a covered fraction.
    pub fn dc_loss(&self, covered: f64) -> f64 {
        if covered <= 0.0 { return 0.0; }
        let n = f64::from(self.strings_per_module.max(1));
        ((covered * n - 1e-12).ceil() / n).clamp(0.0, 1.0)
    }
}

/// Inputs of the Townsend monthly snow loss model.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Townsend {
    /// Plane tilt, degrees (for trackers, the largest rotation).
    pub tilt_deg: f64,
    /// Row length along the slope, m.
    pub slant_height_m: f64,
    /// Height of the lower module edge above ground, m.
    pub lower_edge_height_m: f64,
    /// 1.0 with one string along the slope, 0.75 with more.
    pub string_factor: f64,
    /// Angle of piled snow, degrees.
    pub angle_of_repose_deg: f64,
}

impl Default for Townsend {
    fn default() -> Self { Self { tilt_deg: 30.0, slant_height_m: 2.0, lower_edge_height_m: 0.5, string_factor: 1.0, angle_of_repose_deg: 40.0 } }
}

fn townsend_effective(total_in: f64, events: f64) -> f64 {
    if events > 0.0 { 0.5 * total_in * (1.0 + 1.0 / events.max(1.0)) } else { 0.0 }
}

/// Monthly DC loss fractions (0–1) from monthly snowfall (cm), snowfall events (days with more
/// than 2.54 cm), mean relative humidity (%), mean air temperature (°C) and plane-of-array
/// insolation (Wh/m²). December precedes January.
pub fn townsend(m: &Townsend, snowfall_cm: &[f64; 12], events: &[f64; 12], humidity_pct: &[f64; 12], temp_air_c: &[f64; 12], poa_wh_m2: &[f64; 12]) -> [f64; 12] {
    const C1: f64 = 5.7e4;
    const C2: f64 = 0.51;
    let inches = |cm: f64| cm / 2.54;
    let slant = m.slant_height_m * 39.37;
    let edge = m.lower_edge_height_m * 39.37;
    let cos_t = m.tilt_deg.to_radians().cos();
    let mut loss = [0.0; 12];
    for i in 0..12 {
        let prev = (i + 11) % 12;
        let weighted = townsend_effective(inches(snowfall_cm[prev]), events[prev]) / 3.0
            + 2.0 / 3.0 * townsend_effective(inches(snowfall_cm[i]), events[i]);
        let distance = (edge * edge - weighted * weighted).max(0.1);
        let gamma = slant * weighted * cos_t / distance * 2.0 * m.angle_of_repose_deg.to_radians().tan();
        let ground = 1.0 - C2 * (-gamma).exp();
        let kelvin = temp_air_c[i] + 273.15;
        let value = C1 * weighted * cos_t * cos_t * ground * humidity_pct[i] / 100.0 / (kelvin * kelvin)
            / (poa_wh_m2[i] / 1000.0).powf(0.67) * m.string_factor;
        loss[i] = if value.is_finite() { value.clamp(0.0, 1.0) } else { 0.0 };
    }
    loss
}

#[cfg(test)]
mod tests {
    #[test]
    fn townsend_matches_pvlib() {
        use super::{townsend, Townsend};
        let s = [30.0, 45.0, 20.0, 8.0, 0.0, 0.0, 0.0, 0.0, 0.0, 5.0, 15.0, 40.0];
        let n = [4.0, 5.0, 3.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.0, 5.0];
        let rh = [80.0, 78.0, 75.0, 70.0, 65.0, 60.0, 60.0, 62.0, 68.0, 74.0, 79.0, 82.0];
        let t = [-4.0, -2.0, 2.0, 7.0, 12.0, 16.0, 18.0, 17.0, 13.0, 8.0, 2.0, -3.0];
        let poa = [45e3, 70e3, 110e3, 140e3, 165e3, 170e3, 175e3, 160e3, 125e3, 90e3, 50e3, 38e3];
        // pvlib-python 0.16.1 `snow.loss_townsend`.
        let cases: [(f64, f64, f64, f64, f64, [f64; 12]); 3] = [
            (30.0, 1.5, 0.5, 1.0, 40.0, [2.796892389289e-01, 2.432748621477e-01, 1.169989824070e-01, 4.229539297104e-02, 6.989247308735e-03, 0.0, 0.0, 0.0, 0.0, 1.595074368781e-02, 9.097085991895e-02, 3.048164168049e-01]),
            (10.0, 2.2, 0.3, 0.75, 40.0, [2.884084471951e-01, 2.437680378857e-01, 1.240437343459e-01, 5.161571095517e-02, 9.413801144709e-03, 0.0, 0.0, 0.0, 0.0, 2.172679994191e-02, 1.125774373114e-01, 3.166074643583e-01]),
            (45.0, 4.0, 1.2, 1.0, 30.0, [1.356194209743e-01, 1.194010195839e-01, 5.655025670883e-02, 2.113562128876e-02, 4.064340826314e-03, 0.0, 0.0, 0.0, 0.0, 9.054154393789e-03, 4.575897415701e-02, 1.475946834732e-01]),
        ];
        for (tilt, slant, edge, sf, repose, want) in cases {
            let got = townsend(&Townsend { tilt_deg: tilt, slant_height_m: slant, lower_edge_height_m: edge, string_factor: sf, angle_of_repose_deg: repose }, &s, &n, &rh, &t, &poa);
            for (g, w) in got.iter().zip(want) { assert!((g - w).abs() <= 1e-9 * w.max(1e-3), "{tilt}: {g} {w}"); }
        }
    }

    #[test]
    fn ground_depth_matches_pvlib_coverage_nrel() {
        let c = super::Coverage::default();
        let mut snow = [0.0; 48];
        snow[1] = 2.0; snow[2] = 1.5; snow[26] = 3.0;
        let mut poa = [0.0; 48];
        for (k, v) in [100.0, 300.0, 500.0, 600.0, 650.0, 600.0, 500.0, 300.0, 100.0].iter().enumerate() { poa[8 + k] = *v; }
        for (k, v) in [200.0, 400.0, 600.0, 700.0, 700.0, 600.0, 400.0, 200.0].iter().enumerate() { poa[32 + k] = *v; }
        let depth: Vec<f64> = (0..48).map(|k| match k { 0..=1 => 0.5, 2..=21 => 5.0, 22..=25 => 0.5, 26..=39 => 6.0, _ => 0.8 }).collect();
        // pvlib-python 0.16.1 `snow.coverage_nrel(..., surface_tilt=30, snow_depth=depth)`.
        let want = [0.0, 0.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 1.0, 0.9015, 0.803, 0.7045, 0.606, 0.5075, 0.409, 0.409, 0.409, 0.409, 0.409, 0.409, 0.409,
            0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0, 0.9015, 0.803, 0.7045, 0.606, 0.5075, 0.409, 0.3105, 0.212, 0.1135, 0.015, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0];
        let mut covered = 0.0;
        for k in 0..48 {
            let temp = -6.0 + 10.0 * k as f64 / 47.0;
            covered = c.step_with_depth(covered, snow[k], depth[k], 1.0, poa[k], temp, 30.0);
            assert!((covered - want[k]).abs() < 1e-9, "hour {k}: {covered} {}", want[k]);
        }
    }

    use super::*;

    #[test]
    fn snowfall_covers_and_sliding_needs_warmth_and_tilt() {
        let c = Coverage::default();
        assert_eq!(c.step(0.0, 1.5, 0.0, -5.0, 30.0), 1.0);
        // Cold and dark: nothing slides. Warm enough (T > -poa/80): slides at 0.197 sin(30 deg) per hour.
        assert_eq!(c.step(1.0, 0.0, 0.0, -5.0, 30.0), 1.0);
        assert!(c.step(1.0, 0.0, 400.0, -4.0, 30.0) < 1.0);
    }

    #[test]
    fn slide_rate_follows_the_published_coefficients() {
        let c = Coverage::default();
        // 400 W/m2 gives a limit of -5 C; at -4 C the plane can slide.
        let after = c.step(1.0, 0.0, 400.0, -4.0, 30.0);
        assert!((after - (1.0 - 0.197 * 0.5)).abs() < 1e-12, "{after}");
        // At -6 C it cannot.
        assert_eq!(c.step(1.0, 0.0, 400.0, -6.0, 30.0), 1.0);
        // Steeper planes clear faster; coverage never goes below zero; flat planes still clear slowly.
        assert!(c.step(1.0, 0.0, 400.0, 5.0, 60.0) < c.step(1.0, 0.0, 400.0, 5.0, 20.0));
        assert_eq!(c.step(0.05, 0.0, 400.0, 5.0, 60.0), 0.0);
        assert!(c.step(1.0, 0.0, 400.0, 5.0, 0.0) < 1.0);
    }

    #[test]
    fn string_blocking_rounds_the_loss_up() {
        let c = Coverage { strings_per_module: 3, ..Default::default() };
        assert_eq!(c.dc_loss(0.0), 0.0);
        assert!((c.dc_loss(0.1) - 1.0 / 3.0).abs() < 1e-12);
        assert!((c.dc_loss(1.0 / 3.0) - 1.0 / 3.0).abs() < 1e-9);
        assert!((c.dc_loss(0.5) - 2.0 / 3.0).abs() < 1e-12);
        assert_eq!(c.dc_loss(1.0), 1.0);
        assert_eq!(Coverage { strings_per_module: 1, ..c }.dc_loss(0.01), 1.0);
    }

    #[test]
    fn a_storm_then_clearing_gives_a_decaying_loss() {
        let c = Coverage::default();
        let mut covered = c.step(0.0, 3.0, 0.0, -2.0, 35.0);
        let mut losses = vec![c.dc_loss(covered)];
        for _ in 0..10 { covered = c.step(covered, 0.0, 300.0, 1.0, 35.0); losses.push(c.dc_loss(covered)); }
        assert_eq!(losses[0], 1.0);
        assert!(losses.windows(2).all(|w| w[1] <= w[0]));
        assert_eq!(*losses.last().unwrap(), 0.0);
    }
}
