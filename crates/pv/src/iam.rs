// SPDX-License-Identifier: GPL-3.0-or-later
//! Incidence angle modifiers. Physical (Fresnel/Snell + absorption):
//! De Soto et al. (2006) after Duffie & Beckman; ASHRAE (Souka & Safwat 1966);
//! diffuse averages by integrating the beam IAM over the isotropic sky and
//! ground seen by a tilted plane (method of Marion 2017, NREL/TP-5K00-68433).
//! Martin & Ruiz (2001), Prog. Photovolt. 9:299–310 (beam form and the closed-form
//! diffuse sky/ground factors of its section on isotropic diffuse and albedo, with
//! IAM = 1 − exp(−(c1 x + c2 x²)/ar), c1 = 4/(3π) and c2 = ar/2 − 0.154 as in pvlib's `martin_ruiz_diffuse`);
//! tabulated IAMs are interpolated linearly.
use std::f64::consts::PI;

/// Physical IAM for angle of incidence `aoi` (deg). Defaults: n=1.526, K=4 /m, L=0.002 m.
pub fn physical(aoi: f64, n: f64, k: f64, l: f64) -> f64 {
    if aoi.abs() >= 90.0 { return 0.0; }
    let tau = |th: f64| -> f64 {
        let thr = (th.sin() / n).asin();
        let absorb = (-k * l / thr.cos()).exp();
        if th.abs() < 1e-9 {
            let r = ((1.0 - n) / (1.0 + n)).powi(2);
            return absorb * (1.0 - r);
        }
        let rs = (thr - th).sin().powi(2) / (thr + th).sin().powi(2);
        let rp = (thr - th).tan().powi(2) / (thr + th).tan().powi(2);
        absorb * (1.0 - 0.5 * (rs + rp))
    };
    (tau(aoi.abs().to_radians()) / tau(0.0)).clamp(0.0, 1.0)
}

/// ASHRAE IAM: 1 − b0 (1/cos θ − 1), floored at 0. Typical b0 = 0.05.
pub fn ashrae(aoi: f64, b0: f64) -> f64 {
    if aoi.abs() >= 90.0 { return 0.0; }
    (1.0 - b0 * (1.0 / aoi.to_radians().cos() - 1.0)).clamp(0.0, 1.0)
}

/// Martin & Ruiz IAM: (1 − exp(−cos θ/ar)) / (1 − exp(−1/ar)). Typical ar = 0.16.
pub fn martin_ruiz(aoi: f64, ar: f64) -> f64 {
    if aoi.abs() >= 90.0 { return 0.0; }
    ((1.0 - (-aoi.to_radians().cos() / ar).exp()) / (1.0 - (-1.0 / ar).exp())).clamp(0.0, 1.0)
}

/// Martin & Ruiz closed-form isotropic (sky, ground) diffuse IAM for a plane tilted `tilt` degrees.
pub fn martin_ruiz_diffuse(tilt: f64, ar: f64) -> (f64, f64) {
    let (c1, c2) = (4.0 / (3.0 * PI), 0.5 * ar - 0.154);
    let b = tilt.to_radians();
    let f = |x: f64| 1.0 - (-(c1 * x + c2 * x * x) / ar).exp();
    // (π − β − sin β)/(1 + cos β) → 0 as β → π and (β − sin β)/(1 − cos β) → 0 as β → 0.
    let sky_tail = if (1.0 + b.cos()) < 1e-9 { 0.0 } else { (PI - b - b.sin()) / (1.0 + b.cos()) };
    let gnd_tail = if (1.0 - b.cos()) < 1e-9 { 0.0 } else { (b - b.sin()) / (1.0 - b.cos()) };
    (f(b.sin() + sky_tail), f(b.sin() + gnd_tail))
}

/// Tabulated IAM, linear in the angle of incidence. Angles ascend from 0°; beyond the
/// last tabulated angle the modifier falls linearly to 0 at 90°.
pub fn table(aoi: f64, angles: &[f64], values: &[f64]) -> f64 {
    let a = aoi.abs();
    if a >= 90.0 || angles.is_empty() || angles.len() != values.len() { return 0.0; }
    if a <= angles[0] { return values[0].max(0.0); }
    for i in 1..angles.len() {
        if a <= angles[i] {
            let t = (a - angles[i - 1]) / (angles[i] - angles[i - 1]);
            return (values[i - 1] + t * (values[i] - values[i - 1])).max(0.0);
        }
    }
    let (la, lv) = (angles[angles.len() - 1], values[values.len() - 1]);
    (lv * (90.0 - a) / (90.0 - la)).max(0.0)
}

/// Irradiance-weighted average of `iam(aoi)` over the part of the isotropic
/// sky (`sky=true`) or ground visible from a plane tilted by `tilt` degrees.
pub fn diffuse_average(iam: impl Fn(f64) -> f64, tilt: f64, sky: bool) -> f64 {
    // Integrate over the plane's hemisphere in plane-local spherical coordinates:
    // weight cosθ·sinθ dθ dφ; a direction is sky if its world elevation > 0.
    let (nt, np) = (360usize, 720usize);
    let b = tilt.to_radians();
    let (mut num, mut den) = (0.0, 0.0);
    for i in 0..nt {
        let th = (i as f64 + 0.5) / nt as f64 * PI / 2.0;
        let w_th = th.cos() * th.sin();
        let f = iam(th.to_degrees());
        for j in 0..np {
            let ph = (j as f64 + 0.5) / np as f64 * 2.0 * PI;
            // world z of direction (θ from plane normal, φ around it); normal tilted by b about x.
            let z = th.cos() * b.cos() - th.sin() * ph.cos() * b.sin();
            if (z > 0.0) == sky { num += w_th * f; den += w_th; }
        }
    }
    if den > 0.0 { num / den } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn martin_ruiz_matches_the_published_form() {
        let ar = 0.16;
        assert!((martin_ruiz(0.0, ar) - 1.0).abs() < 1e-12);
        let want = (1.0 - (-(60.0f64.to_radians().cos()) / ar).exp()) / (1.0 - (-1.0 / ar).exp());
        assert!((martin_ruiz(60.0, ar) - want).abs() < 1e-12 && (want - 0.9579).abs() < 5e-4);
        assert_eq!(martin_ruiz(90.0, ar), 0.0);
    }

    #[test]
    fn martin_ruiz_closed_form_diffuse_tracks_the_integral() {
        for tilt in [10.0, 30.0, 60.0, 90.0] {
            let (sky, gnd) = martin_ruiz_diffuse(tilt, 0.16);
            let (ns, ng) = (diffuse_average(|a| martin_ruiz(a, 0.16), tilt, true), diffuse_average(|a| martin_ruiz(a, 0.16), tilt, false));
            assert!((sky - ns).abs() < 0.01 && (gnd - ng).abs() < 0.02, "{tilt}: {sky} {ns} {gnd} {ng}");
        }
        assert!(martin_ruiz_diffuse(0.0, 0.16).0 > 0.9);
    }

    #[test]
    fn table_interpolates_linearly_and_closes_at_ninety() {
        let (a, v) = ([0.0, 40.0, 60.0, 80.0], [1.0, 0.98, 0.9, 0.5]);
        assert_eq!(table(0.0, &a, &v), 1.0);
        assert!((table(50.0, &a, &v) - 0.94).abs() < 1e-12);
        assert!((table(-50.0, &a, &v) - 0.94).abs() < 1e-12);
        assert!((table(85.0, &a, &v) - 0.25).abs() < 1e-12);
        assert_eq!(table(90.0, &a, &v), 0.0);
    }
}
