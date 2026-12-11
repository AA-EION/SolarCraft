// SPDX-License-Identifier: GPL-3.0-or-later
//! Row-to-row shading of the front (sun-facing) side of fixed, parallel racks.
//!
//! Geometry: infinitely long, identical rows on horizontal ground, seen in the
//! cross-section perpendicular to the row axis. x points the way the modules
//! face, z is up. Take the lower edge of a row at the origin; the slant runs
//! up and away to (-W cos b, W sin b) for slant width W and tilt b. The next
//! row in front (+x) is one pitch P away, so its upper edge sits at
//! T = (P - W cos b, W sin b).
//!
//! Beam: a sun ray projected onto the cross-section has elevation `a` with
//! tan a = tan(elevation) / cos(sun_az - surface_az) (the profile angle). The
//! ray through T meets the slant at distance s* from the lower edge:
//!   s sin b = W sin b - (P - W cos b + s cos b) tan a
//!   s* = [W sin b - (P - W cos b) tan a] / (sin b + cos b tan a)
//! Everything below s* is in shadow, so the shaded fraction of the slant is
//!   f = clamp(s* / W, 0, 1) = (W sin b cos a - (P - W cos b) sin a) / (W sin(b + a)).
//! f is 0 at and above the limit angle a = atan(W sin b / (P - W cos b)).
//!
//! Sky diffuse (isotropic): a slant point at distance s sees the sky above
//! the front row's top edge, elevation psi(s) with
//!   tan psi = (W sin b - s sin b) / (P - W cos b + s cos b).
//! In the 2-D cross-section the view factor of a surface tilted by b to the
//! sky region above elevation psi is VF = (1 + cos(b + psi)) / 2 (psi = 0 gives
//! the open-field (1 + cos b) / 2). The array factor is the mean of VF over
//! the slant divided by (1 + cos b) / 2, evaluated with a 20-point midpoint rule.
//! Ground-reflected irradiance is not reduced: the ground fraction hidden from
//! the lower slant is small and partly offset by reflection from neighbouring rows,
//! so it is left unchanged (a mild overestimate for very tight rows).

const SAMPLES: usize = 20;
const EPS: f64 = 1e-12;

/// Row geometry in metres and degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RowGeometry {
    pub tilt_deg: f64,
    pub slant_width: f64,
    pub pitch: f64,
}

impl RowGeometry {
    /// `None` unless all values are finite and positive, tilt is within 0..=90 and the pitch
    /// covers the projected row width.
    pub fn new(tilt_deg: f64, slant_width: f64, pitch: f64) -> Option<Self> {
        let ok = tilt_deg.is_finite() && (0.0..=90.0).contains(&tilt_deg)
            && slant_width.is_finite() && slant_width > 0.0 && pitch.is_finite() && pitch > 0.0
            && slant_width * tilt_deg.to_radians().cos() <= pitch;
        ok.then_some(Self { tilt_deg, slant_width, pitch })
    }

    fn gap(&self) -> f64 { self.pitch - self.slant_width * self.tilt_deg.to_radians().cos() }

    /// Elevation (degrees) of the front row's upper edge above the lower slant edge.
    pub fn masking_angle_deg(&self) -> f64 {
        let rise = self.slant_width * self.tilt_deg.to_radians().sin();
        rise.atan2(self.gap()).to_degrees()
    }

    /// Fraction (0..=1) of the slant in the front row's shadow for the given sun position.
    /// Zero when the sun is below the horizon, behind the row plane or behind the rows.
    pub fn shaded_fraction(&self, surface_azimuth_deg: f64, sun_zenith_deg: f64, sun_azimuth_deg: f64) -> f64 {
        let elevation = (90.0 - sun_zenith_deg).to_radians();
        let across = (sun_azimuth_deg - surface_azimuth_deg).to_radians().cos();
        if elevation.is_nan() || across.is_nan() || elevation <= 0.0 || across <= 1e-9 { return 0.0; }
        let (sb, cb) = self.tilt_deg.to_radians().sin_cos();
        // Incidence cosine on the front face; no beam on the face means nothing to shade.
        if sb * elevation.cos() * across + cb * elevation.sin() <= 0.0 { return 0.0; }
        // Profile angle in (0, 90 degrees].
        let alpha = elevation.sin().atan2(elevation.cos() * across);
        let (sa, ca) = alpha.sin_cos();
        let w = self.slant_width;
        let numerator = w * sb * ca - self.gap() * sa;
        let denominator = w * (sb * ca + cb * sa);
        if numerator <= 0.0 || denominator <= EPS { return 0.0; }
        (numerator / denominator).clamp(0.0, 1.0)
    }

    /// Isotropic sky-diffuse transmission relative to an unobstructed plane of the same tilt.
    pub fn sky_factor(&self) -> f64 {
        let tilt = self.tilt_deg.to_radians();
        let open = 0.5 * (1.0 + tilt.cos());
        if open <= EPS { return 1.0; }
        let (sb, cb) = tilt.sin_cos();
        let gap = self.gap();
        let mean = (0..SAMPLES).map(|i| {
            let s = self.slant_width * (i as f64 + 0.5) / SAMPLES as f64;
            let psi = (sb * (self.slant_width - s)).atan2(gap + s * cb);
            0.5 * (1.0 + (tilt + psi).cos())
        }).sum::<f64>() / SAMPLES as f64;
        (mean / open).clamp(0.0, 1.0)
    }
}

/// Fraction of the beam lost electrically for a geometric shaded fraction.
/// `rows_per_module = None` is proportional; `Some(n)` rounds up to whole cell rows.
pub fn beam_loss(shaded: f64, rows_per_module: Option<u32>) -> f64 {
    let shaded = shaded.clamp(0.0, 1.0);
    match rows_per_module {
        Some(n) if n > 0 && shaded > 0.0 => {
            let n = f64::from(n);
            ((shaded * n - 1e-9).ceil() / n).clamp(0.0, 1.0)
        }
        _ => shaded,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows() -> RowGeometry { RowGeometry::new(30.0, 2.0, 5.0).unwrap() }

    #[test]
    fn high_sun_is_unshaded() {
        assert_eq!(rows().shaded_fraction(180.0, 20.0, 180.0), 0.0);
    }

    #[test]
    fn limit_angle_gives_zero() {
        let g = rows();
        // Facing south, sun due south: profile angle equals the elevation.
        let limit = g.masking_angle_deg();
        assert!((limit - (1.0f64).atan2(5.0 - 2.0 * 30f64.to_radians().cos()).to_degrees()).abs() < 1e-12);
        assert!(g.shaded_fraction(180.0, 90.0 - limit, 180.0).abs() < 1e-9);
        assert!(g.shaded_fraction(180.0, 90.0 - limit + 2.0, 180.0) > 0.0
            && g.shaded_fraction(180.0, 90.0 - limit - 2.0, 180.0) == 0.0);
    }

    #[test]
    fn low_sun_matches_hand_calculation() {
        // b = 30 deg, W = 2, P = 5, sun due south at 10 deg elevation.
        // s* = [W sin b - (P - W cos b) tan a] / (sin b + cos b tan a)
        let (w, p, b, a) = (2.0f64, 5.0f64, 30f64.to_radians(), 10f64.to_radians());
        let s = (w * b.sin() - (p - w * b.cos()) * a.tan()) / (b.sin() + b.cos() * a.tan());
        let f = rows().shaded_fraction(180.0, 80.0, 180.0);
        assert!((f - s / w).abs() < 1e-12);
        assert!((f - 0.3246).abs() < 1e-4, "{f}");
    }

    #[test]
    fn profile_angle_steepens_off_axis() {
        // Same sun elevation, 60 deg off the surface normal: profile angle is larger, so less shade.
        let g = rows();
        assert!(g.shaded_fraction(180.0, 85.0, 240.0) < g.shaded_fraction(180.0, 85.0, 180.0));
        // elevation 5 deg: tan a = tan 5 / cos 60 = 2 tan 5
        let a = (2.0 * 5f64.to_radians().tan()).atan();
        let b = 30f64.to_radians();
        let s = (2.0 * b.sin() - (5.0 - 2.0 * b.cos()) * a.tan()) / (b.sin() + b.cos() * a.tan());
        assert!((g.shaded_fraction(180.0, 85.0, 240.0) - s / 2.0).abs() < 1e-12);
    }

    #[test]
    fn sun_behind_rows_or_below_horizon_is_unshaded() {
        let g = rows();
        assert_eq!(g.shaded_fraction(180.0, 80.0, 0.0), 0.0);
        assert_eq!(g.shaded_fraction(180.0, 80.0, 270.0), 0.0);
        assert_eq!(g.shaded_fraction(180.0, 95.0, 180.0), 0.0);
    }

    #[test]
    fn huge_pitch_is_unshaded_and_sky_open() {
        let g = RowGeometry::new(30.0, 2.0, 1000.0).unwrap();
        assert_eq!(g.shaded_fraction(180.0, 89.0, 180.0), 0.0);
        assert!(g.sky_factor() > 0.999);
    }

    #[test]
    fn tight_pitch_shades_fully_at_low_sun() {
        let g = RowGeometry::new(30.0, 2.0, 2.0 * 30f64.to_radians().cos()).unwrap();
        assert!((g.shaded_fraction(180.0, 89.9, 180.0) - 1.0).abs() < 1e-2);
    }

    #[test]
    fn sky_factor_is_bounded_and_monotone_in_pitch() {
        let tight = RowGeometry::new(30.0, 2.0, 2.0).unwrap().sky_factor();
        let medium = RowGeometry::new(30.0, 2.0, 5.0).unwrap().sky_factor();
        let wide = RowGeometry::new(30.0, 2.0, 15.0).unwrap().sky_factor();
        assert!(0.0 < tight && tight < medium && medium < wide && wide <= 1.0, "{tight} {medium} {wide}");
        // Never below the worst case where the whole slant sees only sky above the lower-edge mask.
        let g = RowGeometry::new(30.0, 2.0, 5.0).unwrap();
        let tilt = 30f64.to_radians();
        let floor = (1.0 + (tilt + g.masking_angle_deg().to_radians()).cos()) / (1.0 + tilt.cos());
        assert!(medium >= floor);
    }

    #[test]
    fn flat_plane_has_no_row_shading() {
        let g = RowGeometry::new(0.0, 2.0, 2.0).unwrap();
        assert_eq!(g.shaded_fraction(180.0, 85.0, 180.0), 0.0);
        assert!((g.sky_factor() - 1.0).abs() < 1e-12);
    }

    #[test]
    fn rejects_overlapping_rows() {
        assert!(RowGeometry::new(30.0, 2.0, 1.0).is_none());
        assert!(RowGeometry::new(100.0, 2.0, 5.0).is_none());
        assert!(RowGeometry::new(30.0, f64::NAN, 5.0).is_none());
    }

    #[test]
    fn substring_rounding() {
        assert_eq!(beam_loss(0.0, Some(3)), 0.0);
        assert!((beam_loss(0.1, Some(3)) - 1.0 / 3.0).abs() < 1e-12);
        assert!((beam_loss(1.0 / 3.0, Some(3)) - 1.0 / 3.0).abs() < 1e-12);
        assert!((beam_loss(0.34, Some(3)) - 2.0 / 3.0).abs() < 1e-12);
        assert_eq!(beam_loss(1.0, Some(3)), 1.0);
        assert_eq!(beam_loss(0.37, None), 0.37);
    }
}
