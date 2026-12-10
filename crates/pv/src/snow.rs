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
//! The model is a screening estimate: it ignores snow depth, drifting, wind removal, rear-side
//! cover and ground-reflection gains from snow-covered ground beyond the site albedo setting.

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

    /// Fraction of the module's DC output lost for a covered fraction.
    pub fn dc_loss(&self, covered: f64) -> f64 {
        if covered <= 0.0 { return 0.0; }
        let n = f64::from(self.strings_per_module.max(1));
        ((covered * n - 1e-12).ceil() / n).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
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
