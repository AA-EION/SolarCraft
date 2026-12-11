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
//! DIRINT (Perez, Ineichen, Maxwell, Seals & Zelenka 1992, ASHRAE Transactions
//! 98(1)) corrects DISC with the published lookup table, transcribed from
//! pvlib-python (BSD-3-Clause); hourly weather carries no dew point, so only the
//! "precipitable water unknown" column is used. Louche, Notton, Poggi & Simonnot
//! (1991, Solar Energy 46(4)) beam transmittance polynomial and Driesse, Jensen &
//! Perez (2024, Solar Energy 268) smoothed Erbs follow pvlib's `louche` and
//! `erbs_driesse`. Not implemented: Skartveit & Olseth (1987).
use crate::cosd;
use crate::irradiance::erbs;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method { Erbs, OrgillHollands, Reindl, ReindlFull, Boland, Brl, Disc, Dirint, Louche, ErbsDriesse }

impl Method {
    pub const ALL: [Method; 10] = [Method::Erbs, Method::OrgillHollands, Method::Reindl, Method::ReindlFull, Method::Boland, Method::Brl, Method::Disc, Method::Dirint, Method::Louche, Method::ErbsDriesse];
    pub fn name(self) -> &'static str {
        match self { Self::Erbs => "erbs", Self::OrgillHollands => "orgill_hollands", Self::Reindl => "reindl", Self::ReindlFull => "reindl_full", Self::Boland => "boland", Self::Brl => "brl", Self::Disc => "disc", Self::Dirint => "dirint", Self::Louche => "louche", Self::ErbsDriesse => "erbs_driesse" }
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

/// Pressure-corrected Kasten air mass capped at 12 as DISC uses it; `None` below the horizon.
fn disc_airmass(zenith: f64, pressure_pa: f64) -> Option<f64> {
    if zenith.is_nan() || zenith >= 90.0 { return None; }
    let p = if pressure_pa.is_finite() && pressure_pa > 0.0 { pressure_pa } else { 101325.0 };
    Some((airmass_kasten66(zenith) * p / 101325.0).min(12.0))
}

/// Perez (1990) zenith-independent clearness index kt' (clipped to 0..1 as DIRINT uses it).
pub fn kt_prime(kt: f64, airmass: f64) -> f64 {
    (kt / (1.031 * (-1.4 / (0.9 + 9.4 / airmass)).exp() + 0.1)).clamp(0.0, 1.0)
}

fn bin(x: f64, edges: &[f64]) -> usize { edges.iter().take_while(|&&e| x >= e).count().min(edges.len()) }

/// DIRINT correction factor for kt', zenith and the neighbour change Δkt' (`None`: no lit neighbour).
pub fn dirint_factor(ktp: f64, zenith: f64, delta: Option<f64>) -> f64 {
    let k = bin(ktp, &[0.24, 0.4, 0.56, 0.7, 0.8]);
    let z = bin(zenith, &[25.0, 40.0, 55.0, 70.0, 80.0]);
    let d = match delta { Some(d) => bin(d, &[0.015, 0.035, 0.07, 0.15, 0.3]), None => 6 };
    DIRINT_W_UNKNOWN[k][z][d]
}

/// Louche et al. (1991) (DNI, DHI); the clearness index may reach 2 as in pvlib, and a beam
/// that would exceed GHI is capped so the diffuse part stays non-negative.
pub fn louche(ghi: f64, zenith: f64, dni_extra: f64) -> (f64, f64) {
    if ghi <= 0.0 || zenith > 90.0 { return (0.0, ghi.max(0.0)); }
    let kt = (ghi / (dni_extra * cosd(zenith).max(0.065))).clamp(0.0, 2.0);
    let kb = ((((-10.627 * kt + 15.307) * kt - 5.205) * kt + 0.994) * kt - 0.059) * kt + 0.002;
    let dni = kb * dni_extra;
    if dni < 0.0 { return (0.0, ghi); }
    let cz = cosd(zenith);
    if dni * cz > ghi { return (ghi / cz, 0.0); }
    (dni, ghi - dni * cz)
}

/// Driesse et al. (2024) continuous Erbs diffuse fraction.
pub fn erbs_driesse_fraction(kt: f64) -> f64 {
    if kt > 0.792 { 0.165 }
    else if kt > 0.216 { (((12.26911439571261 * kt - 16.470508424697307) * kt + 4.246926715218317) * kt - 0.11390583806313881) * kt + 0.946296633571001 }
    else { 1.0 - 0.09 * kt }
}

/// Erbs–Driesse (DNI, DHI): all of GHI is diffuse beyond 87° zenith, as in pvlib.
pub fn erbs_driesse(ghi: f64, zenith: f64, dni_extra: f64) -> (f64, f64) {
    if ghi <= 0.0 || zenith > 87.0 { return (0.0, ghi.max(0.0)); }
    let dhi = erbs_driesse_fraction(clearness(ghi, zenith, dni_extra)) * ghi;
    let dni = (ghi - dhi) / cosd(zenith);
    if dni < 0.0 { (0.0, ghi) } else { (dni, dhi) }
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
            Method::Louche => louche(x.ghi, x.zenith, x.dni_extra),
            Method::ErbsDriesse => erbs_driesse(x.ghi, x.zenith, x.dni_extra),
            Method::Dirint => {
                // Perez eqns 2–3: mean |Δkt'| to the lit neighbours (night samples have no kt').
                let ktp = |j: usize| -> Option<f64> {
                    let y = &s[j];
                    if !y.ghi.is_finite() { return None; }
                    disc_airmass(y.zenith, y.pressure_pa).map(|am| kt_prime(kt[j], am))
                };
                let Some(here) = ktp(i) else { return (0.0, x.ghi) };
                let near: Vec<f64> = [i.checked_sub(1), (i + 1 < s.len()).then_some(i + 1)].into_iter().flatten().filter_map(ktp).map(|k| (here - k).abs()).collect();
                let delta = (!near.is_empty()).then(|| near.iter().sum::<f64>() / near.len() as f64);
                let (dni, _) = disc(x.ghi, x.zenith, x.dni_extra, x.pressure_pa);
                let dni = dni * dirint_factor(here, x.zenith, delta);
                let cz = cosd(x.zenith);
                if dni * cz > x.ghi { (x.ghi / cz, 0.0) } else { (dni, x.ghi - dni * cz) }
            }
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

/// DIRINT correction factors for unknown precipitable water (Perez et al. 1992, w bin 5),
/// indexed `[kt' bin][zenith bin][delta kt' bin]` (delta bin 6 = no neighbours).
pub(crate) const DIRINT_W_UNKNOWN: [[[f64; 7]; 6]; 6] = [
    [
        [0.317440, 0.503650, 0.269440, 0.457370, 1.036370, 1.976540, 0.569950],
        [0.127940, 0.193940, 0.244610, 0.579440, 1.052270, 2.316920, 0.664970],
        [0.832490, 0.681640, 0.350470, 0.983790, 1.992630, 3.310820, 0.898730],
        [0.126970, 0.810820, 2.291440, 1.965570, 8.792390, 21.744240, 2.331620],
        [0.126970, 0.810820, 2.291440, 1.965570, 8.792390, 21.744240, 2.331620],
        [0.126970, 0.810820, 2.291440, 1.965570, 8.792390, 21.744240, 2.331620],
    ],
    [
        [1.116080, 0.623900, 0.908480, 1.289300, 1.852830, 2.117230, 1.476400],
        [0.796940, 0.649300, 0.685460, 0.785370, 1.335590, 2.518670, 0.986580],
        [0.665290, 0.582590, 0.612280, 0.802600, 1.292950, 2.177100, 0.958730],
        [0.607600, 0.502800, 0.490510, 0.681110, 0.978430, 2.394180, 0.735410],
        [0.413510, 0.442460, 0.461610, 0.671490, 1.023830, 2.133990, 0.804500],
        [0.800920, 0.237040, 0.581990, 0.898570, 3.400390, 2.508780, 1.409380],
    ],
    [
        [1.242210, 0.925160, 1.205300, 1.233340, 1.411840, 1.671600, 1.294670],
        [0.945830, 1.066620, 1.097310, 1.096110, 1.198060, 1.911590, 1.119330],
        [0.813600, 0.928840, 0.911000, 0.988090, 1.042380, 1.082950, 1.004580],
        [0.665740, 0.669140, 0.709040, 0.844350, 0.936910, 0.975130, 0.829220],
        [0.597180, 0.718550, 0.694300, 0.847670, 0.947020, 0.888580, 0.823880],
        [0.629790, 0.658140, 0.582780, 0.898260, 0.885610, 1.120390, 0.796130],
    ],
    [
        [1.178090, 1.131690, 1.114600, 1.126320, 1.017930, 1.132260, 1.127110],
        [1.096590, 1.042420, 1.050060, 1.015780, 0.969960, 0.899100, 1.032310],
        [1.009700, 1.036470, 1.000140, 0.952100, 0.893690, 0.917920, 0.972990],
        [0.980240, 1.038250, 0.999840, 0.915230, 0.851560, 0.646710, 0.947950],
        [0.932840, 1.030150, 1.044900, 0.944470, 0.818190, 0.669300, 0.979970],
        [0.853990, 0.955010, 1.041640, 0.966330, 0.726830, 0.498050, 0.960210],
    ],
    [
        [1.069220, 1.046200, 1.012740, 0.984440, 0.962180, 0.961550, 1.037800],
        [1.045620, 1.022060, 0.981770, 0.946560, 0.883420, 0.845130, 1.017240],
        [1.024240, 0.999610, 0.949710, 0.913100, 0.853460, 0.689050, 0.987900],
        [1.017450, 1.007250, 0.952730, 0.871530, 0.795890, 0.715660, 0.981640],
        [1.011160, 1.034840, 0.989870, 0.821050, 0.738550, 0.696510, 0.991490],
        [0.998470, 0.988560, 0.947260, 0.725230, 0.548630, 0.539940, 0.937680],
    ],
    [
        [1.049510, 0.996530, 0.971940, 0.951840, 0.928730, 0.773950, 1.034560],
        [1.035780, 0.977460, 0.951680, 0.883850, 0.839870, 0.788410, 1.011680],
        [1.032940, 0.978150, 0.930320, 0.865310, 0.827140, 0.651200, 1.001650],
        [1.035250, 0.982550, 0.917810, 0.863040, 0.783120, 0.715660, 0.995180],
        [1.005880, 0.983720, 0.924280, 0.844520, 0.733500, 0.628850, 0.949030],
        [0.956320, 0.950110, 0.856110, 0.695780, 0.560150, 0.520230, 0.794390],
    ],
];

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

    // pvlib-python 0.16.1 `dirint` (sea level, no dew point), `louche` and `erbs_driesse`
    // on one series. E0 is pvlib's DISC irradiance (Spencer, 1370 W/m²); `louche` computes its
    // own with 1366.1 W/m², the same Spencer curve scaled.
    const ORACLE: [(f64, f64, f64, f64, f64, f64); 16] = [
        // (ghi, zenith, E0, dirint dni, louche dni, erbs_driesse dni)
    (0.0, 95.0, 1325.396619, 0.000000, 0.000000, 0.000000),
    (5.0, 88.0, 1325.396619, 0.000000, 1.421534, 0.000000),
    (60.0, 80.0, 1325.396619, 38.675242, 26.480632, 10.336073),
    (210.0, 68.0, 1325.396619, 139.907025, 142.961417, 109.717833),
    (420.0, 55.0, 1325.396619, 289.559682, 365.780766, 332.985042),
    (300.0, 42.0, 1325.396619, 57.520159, 44.106600, 21.883505),
    (820.0, 31.0, 1325.396619, 599.019458, 788.303274, 752.672542),
    (900.0, 24.0, 1325.396619, 711.963513, 838.841645, 798.726925),
    (640.0, 24.0, 1325.396619, 290.767987, 315.264119, 281.614471),
    (880.0, 31.0, 1325.396619, 723.506574, 903.870195, 853.849067),
    (350.0, 42.0, 1325.396619, 106.960729, 75.907694, 47.718934),
    (500.0, 55.0, 1325.396619, 455.052794, 624.362636, 594.225152),
    (180.0, 68.0, 1325.396619, 80.239247, 81.599074, 52.699323),
    (90.0, 80.0, 1325.396619, 158.694343, 107.420336, 76.093745),
    (8.0, 88.0, 1325.396619, 0.000000, 2.642027, 0.000000),
    (0.0, 95.0, 1325.396619, 0.000000, 0.000000, 0.000000),
    ];

    #[test]
    fn dirint_louche_and_erbs_driesse_match_pvlib() {
        let s: Vec<Sample> = ORACLE.iter().map(|r| Sample { ghi: r.0, zenith: r.1, dni_extra: r.2, temp_air: 20.0, pressure_pa: 101325.0, ast_h: 12.0 }).collect();
        let day = vec![1u32; s.len()];
        let s_louche: Vec<Sample> = s.iter().map(|x| Sample { dni_extra: x.dni_extra * 1366.1 / 1370.0, ..*x }).collect();
        let (dirint, louche_, driesse) = (split_series(Method::Dirint, &s, &day), split_series(Method::Louche, &s_louche, &day), split_series(Method::ErbsDriesse, &s, &day));
        for (k, r) in ORACLE.iter().enumerate() {
            for (name, got, want) in [("dirint", dirint[k].0, r.3), ("louche", louche_[k].0, r.4), ("erbs_driesse", driesse[k].0, r.5)] {
                assert!((got - want).abs() < 1e-6 * want.max(1.0), "{name} row {k}: {got} vs {want}");
            }
        }
    }

    #[test]
    fn dirint_without_lit_neighbours_uses_the_no_delta_column() {
        // A lone daylight sample: Δkt' is unknown and the last table column applies.
        let ktp = kt_prime(0.7, disc_airmass(30.0, 101325.0).unwrap());
        assert_eq!(dirint_factor(ktp, 30.0, None), DIRINT_W_UNKNOWN[bin(ktp, &[0.24, 0.4, 0.56, 0.7, 0.8])][1][6]);
    }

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
