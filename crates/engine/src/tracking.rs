// SPDX-License-Identifier: GPL-3.0-or-later
use solarcraft_model::tracking::Tracker;
use solarcraft_pv::spa::SolarPosition;
use std::f64::consts::PI;

pub(crate) fn plane(tracker: Tracker, sun: &SolarPosition, fixed_tilt: f64, fixed_azimuth: f64) -> (f64, f64) {
    if sun.apparent_zenith >= 90.0 { return (fixed_tilt, fixed_azimuth); }
    let azimuth = |center: f64, travel: f64| {
        let error = (sun.azimuth - center + 180.0_f64).rem_euclid(360.0) - 180.0;
        (center + error.clamp(-travel * 0.5, travel * 0.5)).rem_euclid(360.0)
    };
    match tracker {
        Tracker::SingleAxis { axis_azimuth_deg, axis_tilt_deg, max_rotation_deg, backtracking_gcr } => {
            let (sa, ca) = axis_azimuth_deg.to_radians().sin_cos();
            let (st, ct) = axis_tilt_deg.to_radians().sin_cos();
            let (sz, cz) = sun.apparent_zenith.to_radians().sin_cos();
            let relative = (sun.azimuth - axis_azimuth_deg).to_radians();
            // Project the sun onto the plane perpendicular to the shaft.
            let lateral = sz * relative.sin();
            let upright = sz * relative.cos() * st + cz * ct;
            let limit = max_rotation_deg.to_radians();
            let ideal = lateral.atan2(upright);
            // Backtracking after Anderson and Mikofski (2020), as in pvlib's `singleaxis` with a
            // level cross-axis: turn back by acos(cos(ideal) / gcr) while rows would shade each other.
            let rotation = backtracking_gcr.map_or(ideal, |gcr| {
                let temp = (ideal.cos().abs() / gcr).min(1.0);
                ideal - ideal.signum() * temp.acos()
            }).clamp(-limit, limit);
            let (r, n) = rotation.sin_cos();
            let east = sa * st * n + ca * r;
            let north = ca * st * n - sa * r;
            ((ct * n).clamp(0.0, 1.0).acos().to_degrees(),
                east.atan2(north).to_degrees().rem_euclid(360.0))
        }
        Tracker::VerticalAxis { center_azimuth_deg, azimuth_travel_deg } =>
            (fixed_tilt, azimuth(center_azimuth_deg, azimuth_travel_deg)),
        Tracker::DualAxis { center_azimuth_deg, max_tilt_deg, azimuth_travel_deg } =>
            (sun.apparent_zenith.clamp(0.0, max_tilt_deg), azimuth(center_azimuth_deg, azimuth_travel_deg)),
    }
}

/// Diffuse IAM interpolated at one-degree tilt points. Integrate the exact
/// sky/ground azimuth share at each zenith knot instead of sampling two axes.
pub(crate) struct DiffuseIam([[f64; 2]; 91]);

impl DiffuseIam {
    pub fn new(iam: impl Fn(f64) -> f64) -> Self {
        let samples: Vec<_> = (0..360).map(|i| {
            let theta = (f64::from(i) + 0.5) * PI / 720.0;
            let (s, c) = theta.sin_cos();
            (c / s, s * c, iam(theta.to_degrees()))
        }).collect();
        Self(std::array::from_fn(|tilt| {
            let (s, c) = (tilt as f64).to_radians().sin_cos();
            let (mut sum, mut weights) = ([0.0; 2], [0.0; 2]);
            for &(cot, weight, modifier) in &samples {
                let sky = if tilt == 0 { 1.0 } else { 1.0 - (cot * c / s).clamp(-1.0, 1.0).acos() / PI };
                for (i, fraction) in [sky, 1.0 - sky].into_iter().enumerate() {
                    sum[i] += weight * fraction * modifier;
                    weights[i] += weight * fraction;
                }
            }
            std::array::from_fn(|i| if weights[i] > 0.0 { sum[i] / weights[i] } else { 0.0 })
        }))
    }

    pub fn at(&self, tilt: f64) -> (f64, f64) {
        let first = tilt.floor() as usize;
        let x = tilt - first as f64;
        let a = self.0[first];
        let b = self.0[(first + 1).min(90)];
        (a[0] + x * (b[0] - a[0]), a[1] + x * (b[1] - a[1]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sun(zenith: f64, azimuth: f64) -> SolarPosition {
        SolarPosition { zenith, azimuth, apparent_zenith: zenith, apparent_elevation: 90.0 - zenith, equation_of_time: 0.0 }
    }

    #[test]
    fn single_axis_matches_pvlib_singleaxis() {
        // pvlib-python 0.16.1 `tracking.singleaxis` (axis tilt, axis azimuth, max angle, backtracking GCR,
        // apparent zenith, sun azimuth) -> (surface tilt, surface azimuth).
        let cases: [(f64, f64, f64, Option<f64>, f64, f64, f64, f64); 40] = [
            (0.0, 180.0, 60.0, None, 80.0, 95.0, 60.000000000, 90.000000000),
            (0.0, 180.0, 60.0, None, 70.0, 110.0, 60.000000000, 90.000000000),
            (0.0, 180.0, 60.0, None, 50.0, 130.0, 42.394086045, 90.000000000),
            (0.0, 180.0, 60.0, None, 30.0, 160.0, 11.170229433, 90.000000000),
            (0.0, 180.0, 60.0, None, 15.0, 185.0, 1.337802984, 270.000000000),
            (0.0, 180.0, 60.0, None, 40.0, 220.0, 28.340774423, 270.000000000),
            (0.0, 180.0, 60.0, None, 65.0, 250.0, 60.000000000, 270.000000000),
            (0.0, 180.0, 60.0, None, 85.0, 268.0, 60.000000000, 270.000000000),
            (0.0, 180.0, 60.0, None, 88.0, 100.0, 60.000000000, 90.000000000),
            (0.0, 180.0, 60.0, None, 60.0, 90.0, 60.000000000, 90.000000000),
            (0.0, 180.0, 55.0, Some(0.4), 80.0, 95.0, 15.794231191, 90.000000000),
            (0.0, 180.0, 55.0, Some(0.4), 70.0, 110.0, 43.376567338, 90.000000000),
            (0.0, 180.0, 55.0, Some(0.4), 50.0, 130.0, 42.394086045, 90.000000000),
            (0.0, 180.0, 55.0, Some(0.4), 30.0, 160.0, 11.170229433, 90.000000000),
            (0.0, 180.0, 55.0, Some(0.4), 15.0, 185.0, 1.337802984, 270.000000000),
            (0.0, 180.0, 55.0, Some(0.4), 40.0, 220.0, 28.340774423, 270.000000000),
            (0.0, 180.0, 55.0, Some(0.4), 65.0, 250.0, 55.000000000, 270.000000000),
            (0.0, 180.0, 55.0, Some(0.4), 85.0, 268.0, 7.589800498, 270.000000000),
            (0.0, 180.0, 55.0, Some(0.4), 88.0, 100.0, 3.051841962, 90.000000000),
            (0.0, 180.0, 55.0, Some(0.4), 60.0, 90.0, 55.000000000, 90.000000000),
            (10.0, 180.0, 45.0, Some(0.35), 80.0, 95.0, 23.528829454, 113.889055365),
            (10.0, 180.0, 45.0, Some(0.35), 70.0, 110.0, 45.863970536, 99.851076117),
            (10.0, 180.0, 45.0, Some(0.35), 50.0, 130.0, 40.292650312, 102.003515984),
            (10.0, 180.0, 45.0, Some(0.35), 30.0, 160.0, 14.368496246, 133.497208794),
            (10.0, 180.0, 45.0, Some(0.35), 15.0, 185.0, 10.082960747, 187.430713071),
            (10.0, 180.0, 45.0, Some(0.35), 40.0, 220.0, 27.911267502, 250.557213335),
            (10.0, 180.0, 45.0, Some(0.35), 65.0, 250.0, 45.863970536, 260.148923883),
            (10.0, 180.0, 45.0, Some(0.35), 85.0, 268.0, 14.069716378, 225.286610237),
            (10.0, 180.0, 45.0, Some(0.35), 88.0, 100.0, 12.197212669, 144.660271305),
            (10.0, 180.0, 45.0, Some(0.35), 60.0, 90.0, 45.863970536, 99.851076117),
            (0.0, 165.0, 60.0, Some(0.5), 80.0, 95.0, 11.017071392, 75.000000000),
            (0.0, 165.0, 60.0, Some(0.5), 70.0, 110.0, 30.344378697, 75.000000000),
            (0.0, 165.0, 60.0, Some(0.5), 50.0, 130.0, 34.355019046, 75.000000000),
            (0.0, 165.0, 60.0, Some(0.5), 30.0, 160.0, 2.880659086, 75.000000000),
            (0.0, 165.0, 60.0, Some(0.5), 15.0, 185.0, 5.236189386, 255.000000000),
            (0.0, 165.0, 60.0, Some(0.5), 40.0, 220.0, 34.502693552, 255.000000000),
            (0.0, 165.0, 60.0, Some(0.5), 65.0, 250.0, 32.898686991, 255.000000000),
            (0.0, 165.0, 60.0, Some(0.5), 85.0, 268.0, 5.172560282, 255.000000000),
            (0.0, 165.0, 60.0, Some(0.5), 88.0, 100.0, 2.209842220, 75.000000000),
            (0.0, 165.0, 60.0, Some(0.5), 60.0, 90.0, 59.132522209, 75.000000000),
        ];
        for (axis_tilt, axis_az, max, gcr, zenith, azimuth, tilt, surface_az) in cases {
            let tracker = Tracker::SingleAxis { axis_azimuth_deg: axis_az, axis_tilt_deg: axis_tilt, max_rotation_deg: max, backtracking_gcr: gcr };
            let (t, a) = plane(tracker, &sun(zenith, azimuth), 0.0, 180.0);
            assert!((t - tilt).abs() < 0.01, "{axis_tilt} {axis_az} {gcr:?} sun {zenith}/{azimuth}: tilt {t} vs {tilt}");
            let da = ((a - surface_az + 540.0) % 360.0 - 180.0).abs();
            assert!(da < 0.01, "{axis_tilt} {axis_az} {gcr:?} sun {zenith}/{azimuth}: azimuth {a} vs {surface_az}");
        }
    }

    #[test]
    fn tracking_moves_with_the_sun_and_obeys_mechanical_limits() {
        let one = |backtracking_gcr| Tracker::SingleAxis {
            axis_azimuth_deg: 180.0, axis_tilt_deg: 0.0, max_rotation_deg: 70.0, backtracking_gcr,
        };
        let low_east = sun(85.0, 90.0);
        let (tilt, az) = plane(one(None), &low_east, 25.0, 180.0);
        assert!((tilt - 70.0).abs() < 1e-9 && (az - 90.0).abs() < 1e-9);
        let (backtracked, az) = plane(one(Some(0.4)), &low_east, 25.0, 180.0);
        assert!((backtracked - 7.5851).abs() < 0.001 && (az - 90.0).abs() < 1e-9, "{backtracked}, {az}");
        let (tilt, az) = plane(one(None), &sun(42.0, 270.0), 25.0, 180.0);
        assert!((tilt - 42.0).abs() < 1e-9 && (az - 270.0).abs() < 1e-9);
        let two = Tracker::DualAxis { center_azimuth_deg: 180.0, max_tilt_deg: 65.0, azimuth_travel_deg: 200.0 };
        assert_eq!(plane(two, &sun(80.0, 60.0), 25.0, 180.0), (65.0, 80.0));
        assert_eq!(plane(two, &sun(105.0, 60.0), 25.0, 180.0), (25.0, 180.0));
        let vertical = Tracker::VerticalAxis { center_azimuth_deg: 0.0, azimuth_travel_deg: 180.0 };
        assert_eq!(plane(vertical, &sun(40.0, 250.0), 47.0, 0.0), (47.0, 270.0));
    }

    #[test]
    fn the_rear_diffuse_iam_is_the_front_table_with_sky_and_ground_swapped() {
        let beam = |aoi: f64| solarcraft_pv::iam::ashrae(aoi, 0.05);
        let table = DiffuseIam::new(beam);
        for tilt in [0.0, 10.0, 25.0, 40.0, 60.0, 90.0] {
            let (sky, ground) = table.at(tilt);
            let rear_sky = solarcraft_pv::iam::diffuse_average(beam, 180.0 - tilt, true);
            let rear_ground = solarcraft_pv::iam::diffuse_average(beam, 180.0 - tilt, false);
            assert!((rear_sky - ground).abs() < 2e-3 && (rear_ground - sky).abs() < 2e-3, "{tilt}: {rear_sky} {ground} {rear_ground} {sky}");
        }
    }
}
