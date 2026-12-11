// SPDX-License-Identifier: GPL-3.0-or-later
//! Rear irradiance for periodic, infinitely long parallel rows over a
//! horizontal Lambertian surface. Cosine-weighted view factors integrate the
//! visible sky and ground in the two-dimensional row cross-section. By default the
//! rear sees each ground strip with its own beam shading and sky view; with
//! [`Rows::uniform_ground`] the ground irradiance is averaged over the whole pitch,
//! the simplification of pvlib-python's `bifacial.infinite_sheds`.
use crate::irradiance::{Components, Geometry};

const GROUND_SAMPLES: usize = 96;
const ROW_SAMPLES: usize = 16;
const RAYS: usize = 96;
const EPSILON: f64 = 1e-9;

#[derive(Debug, Clone, Copy, Default)]
pub struct RearPoa {
    pub direct: f64,
    pub sky: f64,
    pub reflected: f64,
}

#[derive(Debug)]
pub struct Rows {
    pitch: f64,
    lower_edge: f64,
    run: f64,
    rise: f64,
    sin_tilt: f64,
    cos_tilt: f64,
    sky_view: f64,
    ground_view: [f64; GROUND_SAMPLES],
    ground_sky: f64,
    /// Sky view of the ground averaged over the whole pitch, and the rear's total ground view.
    ground_sky_all: f64,
    ground_total: f64,
    uniform: bool,
}

impl Rows {
    /// The low edge is at x = 0 and the high edge lies in the +x direction.
    pub fn new(tilt_deg: f64, slant_width: f64, pitch: f64, lower_edge: f64) -> Option<Self> {
        if !(0.0..=90.0).contains(&tilt_deg) || !slant_width.is_finite() || !pitch.is_finite()
            || !lower_edge.is_finite() || pitch <= 0.0 || slant_width <= 0.0
            || lower_edge < 0.0 || slant_width * crate::cosd(tilt_deg) > pitch {
            return None;
        }
        let (sin_tilt, cos_tilt) = tilt_deg.to_radians().sin_cos();
        let mut rows = Self {
            pitch, lower_edge, run: slant_width * cos_tilt, rise: slant_width * sin_tilt,
            sin_tilt, cos_tilt, sky_view: 0.0, ground_view: [0.0; GROUND_SAMPLES], ground_sky: 0.0,
            ground_sky_all: 0.0, ground_total: 0.0, uniform: false,
        };
        let weight = 1.0 / (ROW_SAMPLES * RAYS) as f64;
        for sensor in 0..ROW_SAMPLES {
            let origin = rows.row_point(sensor);
            for ray in 0..RAYS {
                let (tangent, normal) = hemisphere(ray);
                let dx = sin_tilt * normal + cos_tilt * tangent;
                let dz = -cos_tilt * normal + sin_tilt * tangent;
                if rows.intercepts_row(origin, dx, dz) { continue; }
                if dz > 0.0 {
                    rows.sky_view += weight;
                } else if dz < -EPSILON {
                    let ground_x = origin.0 - origin.1 * dx / dz;
                    let index = ((ground_x.rem_euclid(pitch) / pitch) * GROUND_SAMPLES as f64) as usize;
                    rows.ground_view[index.min(GROUND_SAMPLES - 1)] += weight;
                }
            }
        }
        for i in 0..GROUND_SAMPLES {
            let x = rows.ground_x(i);
            let sky = (0..RAYS).filter(|&ray| {
                let (dx, dz) = hemisphere(ray);
                !rows.intercepts_row((x, 0.0), dx, dz)
            }).count() as f64 / RAYS as f64;
            rows.ground_sky += rows.ground_view[i] * sky;
            rows.ground_sky_all += sky / GROUND_SAMPLES as f64;
        }
        rows.ground_total = rows.ground_view.iter().sum();
        Some(rows)
    }

    /// Average the ground irradiance over the whole pitch instead of resolving the strips the rear sees.
    pub fn uniform_ground(mut self) -> Self { self.uniform = true; self }

    pub fn irradiance(&self, sun: &Geometry, light: &Components, albedo: f64) -> RearPoa {
        let z = crate::cosd(sun.zenith).max(0.0);
        let x = -crate::sind(sun.zenith) * crate::cosd(sun.sun_azimuth - sun.surface_azimuth);
        let rear_cosine = (self.sin_tilt * x - self.cos_tilt * z).max(0.0);
        let horizontal_beam = if z > EPSILON { light.dni.max(0.0) * z } else { 0.0 };
        let diffuse = light.dhi.max(0.0);
        let direct = if rear_cosine > 0.0 && horizontal_beam > 0.0 {
            let visible = (0..ROW_SAMPLES).filter(|&i| !self.intercepts_row(self.row_point(i), x, z)).count();
            light.dni * rear_cosine * visible as f64 / ROW_SAMPLES as f64
        } else { 0.0 };
        let sky = diffuse * self.sky_view;
        if self.uniform {
            let lit = if horizontal_beam > 0.0 {
                (0..GROUND_SAMPLES).filter(|&i| !self.intercepts_row((self.ground_x(i), 0.0), x, z)).count() as f64 / GROUND_SAMPLES as f64
            } else { 0.0 };
            return RearPoa { direct, sky, reflected: albedo * (diffuse * self.ground_sky_all + horizontal_beam * lit) * self.ground_total };
        }
        let sunlit_ground_view: f64 = if horizontal_beam > 0.0 {
            self.ground_view.iter().enumerate().filter(|(i, w)| {
                **w > 0.0 && !self.intercepts_row((self.ground_x(*i), 0.0), x, z)
            }).map(|(_, weight)| weight).sum()
        } else { 0.0 };
        RearPoa { direct, sky, reflected: albedo * (diffuse * self.ground_sky + horizontal_beam * sunlit_ground_view) }
    }

    fn row_point(&self, index: usize) -> (f64, f64) {
        let t = (index as f64 + 0.5) / ROW_SAMPLES as f64;
        (self.run * t, self.lower_edge + self.rise * t)
    }

    fn ground_x(&self, index: usize) -> f64 {
        self.pitch * (index as f64 + 0.5) / GROUND_SAMPLES as f64
    }

    // At a given height the ray has a unique x. A hit occurs if the
    // interval of that x minus the panel's x spans a translate k*pitch.
    fn intercepts_row(&self, (x, z): (f64, f64), dx: f64, dz: f64) -> bool {
        if dz.abs() <= EPSILON { return false; }
        let mut lo = self.lower_edge;
        let mut hi = self.lower_edge + self.rise;
        if dz > 0.0 { lo = lo.max(z + EPSILON); } else { hi = hi.min(z - EPSILON); }
        if lo > hi { return false; }
        let slope = dx / dz;
        if self.rise <= EPSILON {
            let hit = (x + (lo - z) * slope).rem_euclid(self.pitch);
            return hit <= self.run;
        }
        let row_translate = |height: f64| {
            (x + (height - z) * slope - (height - self.lower_edge) * self.run / self.rise) / self.pitch
        };
        let (a, b) = (row_translate(lo), row_translate(hi));
        a.min(b).ceil() <= a.max(b).floor()
    }
}

// Equal increments in sine of angle are equal cosine-weighted solid angles
// after integrating out the dimension along the rows.
fn hemisphere(index: usize) -> (f64, f64) {
    let tangent = 2.0 * (index as f64 + 0.5) / RAYS as f64 - 1.0;
    (tangent, (1.0 - tangent * tangent).sqrt())
}

/// Rows of horizontal single-axis trackers: the rows turn about an axis at a fixed height, so the
/// lower edge rises and falls with the rotation. Row models are built lazily on a 0.5° tilt grid and
/// the rear irradiance is interpolated linearly between the two neighbouring tilts.
#[derive(Debug)]
pub struct TrackerRows {
    slant_width: f64,
    pitch: f64,
    axis_height: f64,
    uniform: bool,
    grid: Vec<Option<Option<Rows>>>,
}

const TRACKER_STEP: f64 = 0.5;

impl TrackerRows {
    pub fn new(slant_width: f64, pitch: f64, axis_height: f64) -> Option<Self> {
        let valid = slant_width.is_finite() && pitch.is_finite() && axis_height.is_finite()
            && slant_width > 0.0 && slant_width <= pitch && axis_height >= 0.0;
        valid.then(|| Self { slant_width, pitch, axis_height, uniform: false, grid: (0..=180).map(|_| None).collect() })
    }

    /// Average the ground irradiance over the row pitch (pvlib `infinite_sheds`).
    pub fn uniform_ground(mut self) -> Self { self.uniform = true; self }

    fn at_step(&mut self, step: usize) -> Option<&Rows> {
        let (width, pitch, axis, uniform) = (self.slant_width, self.pitch, self.axis_height, self.uniform);
        self.grid[step].get_or_insert_with(|| {
            let tilt = step as f64 * TRACKER_STEP;
            // A row whose lower edge would reach the ground at this rotation gets no rear light.
            Rows::new(tilt, width, pitch, axis - width / 2.0 * crate::sind(tilt))
                .map(|rows| if uniform { rows.uniform_ground() } else { rows })
        }).as_ref()
    }

    /// Rear irradiance at the hour's surface tilt (`sun.tilt`, 0-90°) and facing (`sun.surface_azimuth`).
    pub fn irradiance(&mut self, sun: &Geometry, light: &Components, albedo: f64) -> RearPoa {
        let position = sun.tilt.clamp(0.0, 90.0) / TRACKER_STEP;
        let low = (position.floor() as usize).min(179);
        let x = position - low as f64;
        let mut at = |step: usize| {
            let geometry = Geometry { tilt: step as f64 * TRACKER_STEP, ..*sun };
            self.at_step(step).map(|rows| rows.irradiance(&geometry, light, albedo)).unwrap_or_default()
        };
        let (a, b) = (at(low), at(low + 1));
        RearPoa { direct: a.direct + x * (b.direct - a.direct), sky: a.sky + x * (b.sky - a.sky),
            reflected: a.reflected + x * (b.reflected - a.reflected) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unobstructed_rear_and_ground_respond_to_weather_and_albedo() {
        let rows = Rows::new(60.0, 1.0, 500.0, 1.0).unwrap();
        let sun = Geometry { tilt: 60.0, surface_azimuth: 180.0, zenith: 55.0, sun_azimuth: 0.0 };
        let light = Components { ghi: 640.0, dni: 800.0, dhi: 150.0, dni_extra: 1366.1 };
        let rear = rows.irradiance(&sun, &light, 0.0);
        assert!((rear.direct - light.dni * -crate::cosd(115.0)).abs() < 1e-9);
        assert!((rear.sky - 150.0 * 0.25).abs() < 3.0);
        assert_eq!(rear.reflected, 0.0);
        let reflected = rows.irradiance(&sun, &light, 0.2).reflected;
        assert!(reflected > 0.0);
        assert!((rows.irradiance(&sun, &light, 0.4).reflected - 2.0 * reflected).abs() < 1e-9);
        let tight = Rows::new(60.0, 1.0, 1.15, 0.2).unwrap();
        assert!(tight.irradiance(&sun, &light, 0.2).reflected < reflected);
        let grazing = Geometry { zenith: 80.0, ..sun };
        assert!(tight.irradiance(&grazing, &light, 0.0).direct < rows.irradiance(&grazing, &light, 0.0).direct);
        let dark = rows.irradiance(&sun, &Components { ghi: 0.0, dni: 0.0, dhi: 0.0, ..light }, 0.2);
        assert_eq!(dark.direct + dark.sky + dark.reflected, 0.0);
    }

    // pvlib-python 0.16.1 `infinite_sheds.get_irradiance` rear components (isotropic sky, albedo
    // 0.25, 2 m slant width, centre 1.5 m high, DNI 800, DHI 150): (tilt, gcr, zenith, sun azimuth,
    // direct, sky, ground-reflected); modules face south.
    const SHEDS: [(f64, f64, f64, f64, f64, f64, f64); 24] = [
        (20.000000, 0.300000, 30.000000, 180.000000, 0.000000, 3.498098, 134.613191),
        (20.000000, 0.300000, 60.000000, 120.000000, 0.000000, 3.498098, 85.592798),
        (20.000000, 0.300000, 75.000000, 260.000000, 0.000000, 3.498098, 57.637831),
        (20.000000, 0.300000, 50.000000, 20.000000, 0.000000, 3.498098, 127.883171),
        (20.000000, 0.500000, 30.000000, 180.000000, 0.000000, 3.035850, 88.770794),
        (20.000000, 0.500000, 60.000000, 120.000000, 0.000000, 3.035850, 54.343757),
        (20.000000, 0.500000, 75.000000, 260.000000, 0.000000, 3.035850, 38.789413),
        (20.000000, 0.500000, 50.000000, 20.000000, 0.000000, 3.035850, 105.787955),
        (35.000000, 0.300000, 30.000000, 180.000000, 0.000000, 10.606613, 123.039530),
        (35.000000, 0.300000, 60.000000, 120.000000, 0.000000, 10.606613, 76.628473),
        (35.000000, 0.300000, 75.000000, 260.000000, 0.000000, 10.606613, 52.723092),
        (35.000000, 0.300000, 50.000000, 20.000000, 0.000000, 10.606613, 130.324341),
        (35.000000, 0.500000, 30.000000, 180.000000, 0.000000, 9.231789, 79.378528),
        (35.000000, 0.500000, 60.000000, 120.000000, 0.000000, 9.231789, 46.164423),
        (35.000000, 0.500000, 75.000000, 260.000000, 0.000000, 9.231789, 34.977264),
        (35.000000, 0.500000, 50.000000, 20.000000, 0.000000, 9.231789, 116.157574),
        (60.000000, 0.300000, 30.000000, 180.000000, 0.000000, 30.254347, 101.937333),
        (60.000000, 0.300000, 60.000000, 120.000000, 0.000000, 30.254347, 61.684802),
        (60.000000, 0.300000, 75.000000, 260.000000, 0.000000, 30.254347, 43.035500),
        (60.000000, 0.300000, 50.000000, 20.000000, 241.609109, 30.254347, 94.532304),
        (60.000000, 0.500000, 30.000000, 180.000000, 0.000000, 26.568652, 69.022286),
        (60.000000, 0.500000, 60.000000, 120.000000, 0.000000, 26.568652, 37.898844),
        (60.000000, 0.500000, 75.000000, 260.000000, 0.000000, 26.568652, 29.530117),
        (60.000000, 0.500000, 50.000000, 20.000000, 241.609109, 26.568652, 76.472411),
    ];

    #[test]
    fn uniform_ground_matches_pvlib_infinite_sheds_and_resolved_ground_follows_the_row_shadow() {
        for (tilt, gcr, z, az, direct, sky, ground) in SHEDS {
            let resolved = Rows::new(tilt, 2.0, 2.0 / gcr, 1.5 - crate::sind(tilt)).unwrap();
            let uniform = Rows::new(tilt, 2.0, 2.0 / gcr, 1.5 - crate::sind(tilt)).unwrap().uniform_ground();
            let sun = Geometry { tilt, surface_azimuth: 180.0, zenith: z, sun_azimuth: az };
            let light = Components { ghi: 800.0 * crate::cosd(z) + 150.0, dni: 800.0, dhi: 150.0, dni_extra: 1366.1 };
            let (r, u) = (resolved.irradiance(&sun, &light, 0.25), uniform.irradiance(&sun, &light, 0.25));
            assert!((u.direct - direct).abs() < 1e-6 * direct.max(1.0), "{tilt} {gcr} {z} {az}");
            assert!((u.sky - sky).abs() < 0.03 * sky, "sky {tilt} {gcr} {z} {az}: {} vs {sky}", u.sky);
            assert!((u.reflected - ground).abs() < 0.015 * ground, "ground {tilt} {gcr} {z} {az}: {} vs {ground}", u.reflected);
            let total = direct + sky + ground;
            assert!((u.direct + u.sky + u.reflected - total).abs() < 0.012 * total);
            // With the sun straight in front the rear looks at the shadow under its own row.
            if az == 180.0 { assert!(r.reflected < u.reflected, "{tilt} {gcr} {z} {az}"); }
        }
    }

    #[test]
    fn tightly_packed_horizontal_rows_have_no_rear_light() {
        let rows = Rows::new(0.0, 2.0, 2.0, 0.3).unwrap();
        let sun = Geometry { tilt: 0.0, surface_azimuth: 180.0, zenith: 30.0, sun_azimuth: 180.0 };
        let light = Components { ghi: 798.0, dni: 800.0, dhi: 105.0, dni_extra: 1366.1 };
        let rear = rows.irradiance(&sun, &light, 0.2);
        assert_eq!(rear.direct + rear.sky + rear.reflected, 0.0);
        assert!(Rows::new(0.0, 2.1, 2.0, 0.3).is_none());
    }

    #[test]
    fn tracker_rows_match_pvlib_singleaxis_and_infinite_sheds() {
        // pvlib-python 0.16.1: `tracking.singleaxis` (N-S axis, max 60°, no backtracking, gcr 0.35) and
        // `infinite_sheds.get_irradiance` (isotropic, albedo 0.25, 2 m slant width, axis 1.5 m high,
        // DNI 800, DHI 150): (zenith, sun azimuth, surface tilt, surface azimuth, direct, sky, ground).
        const TRACKED: [(f64, f64, f64, f64, f64, f64, f64); 6] = [
            (70.000000, 95.000000, 60.000000, 90.000000, 0.000000, 29.257262, 17.567098),
            (45.000000, 120.000000, 40.893395, 90.000000, 0.000000, 13.893115, 83.927848),
            (20.000000, 170.000000, 3.616442, 90.000000, 0.000000, 0.110651, 146.132745),
            (30.000000, 215.000000, 18.322522, 270.000000, 0.000000, 2.830403, 128.833232),
            (55.000000, 250.000000, 53.308536, 270.000000, 0.000000, 23.299047, 53.556367),
            (80.000000, 275.000000, 60.000000, 270.000000, 0.000000, 29.257262, 17.567098),
        ];
        let mut rows = TrackerRows::new(2.0, 2.0 / 0.35, 1.5).unwrap().uniform_ground();
        for (z, az, tilt, surface_azimuth, direct, sky, ground) in TRACKED {
            let sun = Geometry { tilt, surface_azimuth, zenith: z, sun_azimuth: az };
            let light = Components { ghi: 800.0 * crate::cosd(z) + 150.0, dni: 800.0, dhi: 150.0, dni_extra: 1366.1 };
            let rear = rows.irradiance(&sun, &light, 0.25);
            let total = direct + sky + ground;
            assert!(rear.direct.abs() < 1e-9, "{z} {az}");
            assert!((rear.sky - sky).abs() < (0.03 * sky).max(0.5), "sky {z} {az}: {} vs {sky}", rear.sky);
            assert!((rear.direct + rear.sky + rear.reflected - total).abs() < 0.015 * total, "{z} {az}: {:?} vs {total}", rear);
        }
        // On a grid tilt the tracker model is the fixed-row model with the lower edge below the axis.
        let sun = Geometry { tilt: 30.0, surface_azimuth: 90.0, zenith: 40.0, sun_azimuth: 110.0 };
        let light = Components { ghi: 763.0, dni: 800.0, dhi: 150.0, dni_extra: 1366.1 };
        let fixed = Rows::new(30.0, 2.0, 2.0 / 0.35, 1.5 - 1.0 * crate::sind(30.0)).unwrap().irradiance(&sun, &light, 0.25);
        let tracked = TrackerRows::new(2.0, 2.0 / 0.35, 1.5).unwrap().irradiance(&sun, &light, 0.25);
        assert!((fixed.sky - tracked.sky).abs() < 1e-12 && (fixed.reflected - tracked.reflected).abs() < 1e-12);
    }
}
