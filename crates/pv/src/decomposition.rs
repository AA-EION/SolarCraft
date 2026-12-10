// SPDX-License-Identifier: GPL-3.0-or-later
//! GHI → (DNI, DHI) decomposition models for weather that carries only global
//! horizontal irradiance. Sources: Erbs et al. (1982, Solar Energy 28(4)),
//! implemented in [`crate::irradiance::erbs`]; Orgill & Hollands (1977, Solar
//! Energy 19(4)); Reindl, Beckman & Duffie (1990, Solar Energy 45(1):1–7);
//! Boland, Scott & Luther (2001, Environmetrics 12) and Boland, Ridley & Lauret
//! (2008, Renewable Energy 33(7)) logistic fit with the coefficients of pvlib's
//! `boland`; Ridley, Boland & Lauret (2010, Renewable Energy 35(2)) multi-predictor
//! BRL; Maxwell (1987, SERI/TR-215-3087) DISC. Edge-case conventions (clearness
//! index with cos z ≥ 0.065, no beam beyond 87° zenith) match pvlib-python.
//! Not implemented: DIRINT (Perez et al. 1992, needs the published coefficient
//! lookup table) and Skartveit & Olseth (1987).
use crate::cosd;
use crate::irradiance::erbs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method { Erbs, OrgillHollands, Reindl, ReindlFull, Boland, Brl, Disc }

impl Method {
    pub const ALL: [Method; 7] = [Method::Erbs, Method::OrgillHollands, Method::Reindl, Method::ReindlFull, Method::Boland, Method::Brl, Method::Disc];
    pub fn name(self) -> &'static str {
        match self { Self::Erbs => "erbs", Self::OrgillHollands => "orgill_hollands", Self::Reindl => "reindl", Self::ReindlFull => "reindl_full", Self::Boland => "boland", Self::Brl => "brl", Self::Disc => "disc" }
    }
}

/// Relative humidity (fraction) assumed by [`Method::ReindlFull`] because hourly weather rows carry none.
pub const ASSUMED_RH: f64 = 0.6;

/// Clearness index G/(E0 cos z) with cos z floored at 0.065 and the result clipped to 0..1.
pub fn clearness(ghi: f64, zenith: f64, dni_extra: f64) -> f64 {
    (ghi / (dni_extra * cosd(zenith).max(0.065))).clamp(0.0, 1.0)
}

/// Orgill & Hollands (1977) hourly diffuse fraction.
pub fn orgill_hollands(kt: f64) -> f64 {
    if kt < 0.35 { 1.0 - 0.249 * kt } else if kt <= 0.75 { 1.557 - 1.84 * kt } else { 0.177 }
}

/// Reindl et al. (1990) two-predictor diffuse fraction (clearness index, sin of solar elevation).
pub fn reindl(kt: f64, sin_h: f64) -> f64 {
    if kt <= 0.3 { (1.02 - 0.254 * kt + 0.0123 * sin_h).min(1.0) }
    else if kt < 0.78 { (1.4 - 1.749 * kt + 0.177 * sin_h).clamp(0.1, 0.97) }
    else { (0.486 * kt - 0.182 * sin_h).max(0.1) }
}

/// Reindl et al. (1990) four-predictor form: adds ambient temperature (°C) and relative humidity (fraction).
pub fn reindl_full(kt: f64, sin_h: f64, temp_c: f64, rh: f64) -> f64 {
    if kt <= 0.3 { (1.0 - 0.232 * kt + 0.0239 * sin_h - 0.000682 * temp_c + 0.0195 * rh).min(1.0) }
    else if kt < 0.78 { (1.329 - 1.716 * kt + 0.267 * sin_h - 0.00357 * temp_c + 0.106 * rh).clamp(0.1, 0.97) }
    else { (0.426 * kt - 0.256 * sin_h + 0.00349 * temp_c + 0.0734 * rh).max(0.1) }
}

/// Boland et al. logistic diffuse fraction with pvlib's coefficients (a = 8.645, b = 0.613).
pub fn boland(kt: f64) -> f64 { 1.0 / (1.0 + (8.645 * (kt - 0.613)).exp()) }

/// Ridley, Boland & Lauret (2010) BRL: hourly clearness `kt`, apparent solar time
/// `ast_h` (hours), solar altitude `alt_deg`, daily clearness `kt_daily` and the
/// persistence `psi` (mean clearness of the neighbouring hours).
pub fn brl(kt: f64, ast_h: f64, alt_deg: f64, kt_daily: f64, psi: f64) -> f64 {
    1.0 / (1.0 + (-5.38 + 6.63 * kt + 0.006 * ast_h - 0.007 * alt_deg + 1.75 * kt_daily + 1.31 * psi).exp())
}

/// Kasten (1966) relative air mass, as used by pvlib's DISC.
fn airmass_kasten66(zenith: f64) -> f64 { 1.0 / (cosd(zenith) + 0.15 * (93.885 - zenith).powf(-1.253)) }

/// Maxwell (1987) DISC beam transmittance Kn for clearness `kt` and (pressure-corrected) air mass.
pub fn disc_kn(kt: f64, airmass: f64) -> f64 {
    let am = airmass.min(12.0);
    let (k2, k3) = (kt * kt, kt * kt * kt);
    let (a, b, c) = if kt <= 0.6 {
        (0.512 - 1.56 * kt + 2.286 * k2 - 2.222 * k3, 0.37 + 0.962 * kt, -0.28 + 0.932 * kt - 2.048 * k2)
    } else {
        (-5.743 + 21.77 * kt - 27.49 * k2 + 11.56 * k3, 41.4 - 118.5 * kt + 66.05 * k2 + 31.9 * k3, -47.01 + 184.2 * kt - 222.0 * k2 + 73.81 * k3)
    };
    let knc = 0.866 - 0.122 * am + 0.0121 * am.powi(2) - 0.000653 * am.powi(3) + 1.4e-5 * am.powi(4);
    knc - (a + b * (c * am).exp())
}

/// DISC (DNI, DHI). `pressure_pa` ≤ 0 or NaN means sea level.
pub fn disc(ghi: f64, zenith: f64, dni_extra: f64, pressure_pa: f64) -> (f64, f64) {
    if ghi <= 0.0 || zenith >= 87.0 { return (0.0, ghi.max(0.0)); }
    let p = if pressure_pa.is_finite() && pressure_pa > 0.0 { pressure_pa } else { 101325.0 };
    let am = airmass_kasten66(zenith) * p / 101325.0;
    let dni = (disc_kn(clearness(ghi, zenith, dni_extra), am) * dni_extra).max(0.0);
    (dni, (ghi - dni * cosd(zenith)).clamp(0.0, ghi))
}

/// Split GHI with a given diffuse fraction; beam is dropped beyond 87° zenith.
pub fn split(ghi: f64, zenith: f64, kd: f64) -> (f64, f64) {
    let dhi = kd.clamp(0.0, 1.0) * ghi;
    (if zenith < 87.0 { ((ghi - dhi) / cosd(zenith)).max(0.0) } else { 0.0 }, dhi)
}

/// One hourly sample of the series to decompose.
#[derive(Debug, Clone, Copy)]
pub struct Sample { pub ghi: f64, pub zenith: f64, pub dni_extra: f64, pub temp_air: f64, pub pressure_pa: f64, pub ast_h: f64 }

/// Decompose a whole series. `day[i]` groups samples into days (daily clearness for BRL).
pub fn split_series(method: Method, s: &[Sample], day: &[u32]) -> Vec<(f64, f64)> {
    let kt: Vec<f64> = s.iter().map(|x| clearness(x.ghi.max(0.0), x.zenith, x.dni_extra)).collect();
    let daily = |i: usize| -> f64 {
        let key = day[i];
        let (mut g, mut e) = (0.0, 0.0);
        let (mut a, mut b) = (i, i);
        while a > 0 && day[a - 1] == key { a -= 1; }
        while b + 1 < s.len() && day[b + 1] == key { b += 1; }
        for x in &s[a..=b] { let cz = cosd(x.zenith); if cz > 0.0 { g += x.ghi.max(0.0); e += x.dni_extra * cz; } }
        if e > 0.0 { (g / e).clamp(0.0, 1.0) } else { 0.0 }
    };
    s.iter().enumerate().map(|(i, x)| {
        if x.ghi.is_nan() || x.ghi <= 0.0 { return (0.0, 0.0); }
        let sin_h = cosd(x.zenith).max(0.0);
        match method {
            Method::Erbs => erbs(x.ghi, x.zenith, x.dni_extra),
            Method::Disc => disc(x.ghi, x.zenith, x.dni_extra, x.pressure_pa),
            Method::OrgillHollands => split(x.ghi, x.zenith, orgill_hollands(kt[i])),
            Method::Reindl => split(x.ghi, x.zenith, reindl(kt[i], sin_h)),
            Method::ReindlFull => split(x.ghi, x.zenith, if x.temp_air.is_finite() { reindl_full(kt[i], sin_h, x.temp_air, ASSUMED_RH) } else { reindl(kt[i], sin_h) }),
            Method::Boland => split(x.ghi, x.zenith, boland(kt[i])),
            Method::Brl => {
                let lit = |j: usize| day[j] == day[i] && cosd(s[j].zenith) > 0.0;
                let (prev, next) = ((i > 0 && lit(i - 1)).then(|| kt[i - 1]), (i + 1 < s.len() && lit(i + 1)).then(|| kt[i + 1]));
                let psi = match (prev, next) { (Some(a), Some(b)) => 0.5 * (a + b), (Some(a), None) => a, (None, Some(b)) => b, (None, None) => kt[i] };
                split(x.ghi, x.zenith, brl(kt[i], x.ast_h, 90.0 - x.zenith, daily(i), psi))
            }
        }
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Reference points computed independently (Python/NumPy transcription of the
    // published equations and pvlib's documented formulas) at ghi, zenith, E0.
    const E0: f64 = 1361.0;

    fn close(got: (f64, f64), want: (f64, f64)) {
        assert!((got.0 - want.0).abs() < 0.5 && (got.1 - want.1).abs() < 0.5, "{got:?} vs {want:?}");
    }

    #[test]
    fn matches_reference_values_within_half_a_watt() {
        // REF rows: (ghi, zenith, [erbs, orgill-hollands, boland, disc] as (dni, dhi)).
        for (ghi, z, want) in REF {
            close(erbs(ghi, z, E0), want[0]);
            let kt = clearness(ghi, z, E0);
            close(split(ghi, z, orgill_hollands(kt)), want[1]);
            close(split(ghi, z, boland(kt)), want[2]);
            close(disc(ghi, z, E0, 101325.0), want[3]);
        }
    }

    const REF: [(f64, f64, [(f64, f64); 4]); 3] = [
    (800.0, 30.0, [(665.7040, 223.4834), (639.1270, 246.4998), (589.7001, 289.3048), (550.9076, 322.9000)]),
    (400.0, 50.0, [(159.3860, 297.5486), (176.9185, 286.2790), (128.4537, 317.4316), (158.4962, 298.1206)]),
    (120.0, 75.0, [(39.8474, 109.6867), (39.3289, 109.8209), (40.2079, 109.5934), (81.9307, 98.7948)]),
    ];

    #[test]
    fn reindl_variants_are_continuous_and_bounded() {
        for i in 0..=100 {
            let kt = i as f64 / 100.0;
            for kd in [reindl(kt, 0.5), reindl_full(kt, 0.5, 15.0, 0.6), orgill_hollands(kt), boland(kt)] { assert!((0.0..=1.0).contains(&kd), "{kt} {kd}"); }
        }
        assert!((reindl(0.2, 0.5) - (1.02 - 0.0508 + 0.00615)).abs() < 1e-12);
    }

    #[test]
    fn series_methods_conserve_ghi_and_respect_night() {
        let s: Vec<Sample> = (0..24).map(|h| {
            let z = (90.0 - 60.0 * (std::f64::consts::PI * (h as f64 - 6.0) / 12.0).sin()).clamp(10.0, 100.0);
            let ghi = if z < 90.0 { 900.0 * cosd(z) } else { 0.0 };
            Sample { ghi, zenith: z, dni_extra: E0, temp_air: 15.0, pressure_pa: 101325.0, ast_h: h as f64 + 0.5 }
        }).collect();
        let day = vec![1u32; 24];
        for m in Method::ALL {
            for (x, (dni, dhi)) in s.iter().zip(split_series(m, &s, &day)) {
                assert!(dni >= 0.0 && dhi >= 0.0 && dhi <= x.ghi + 1e-9, "{m:?}");
                if x.ghi == 0.0 { assert_eq!((dni, dhi), (0.0, 0.0)); } else { assert!((dni * cosd(x.zenith) + dhi - x.ghi).abs() < 1e-6 || dni == 0.0, "{m:?}"); }
            }
        }
    }
}
