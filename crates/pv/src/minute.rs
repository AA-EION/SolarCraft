// SPDX-License-Identifier: GPL-3.0-or-later
//! Seeded hourly-to-minute irradiance synthesis (SITE-009).
//!
//! SolarCraft's own construction, not a reproduction of a published generator:
//!
//! 1. The hourly clear-sky index `kh` is the hourly mean GHI divided by the mean of the
//!    Haurwitz (1945) clear-sky GHI over the same hour.
//! 2. A two-state Markov chain on the minute clear-sky index alternates between a sunny
//!    level (`K_SUN`) and a cloud-shadow level (`K_SHADE`). The share of minutes in the
//!    sunny state is `p = (kh - K_SHADE) / (K_SUN - K_SHADE)`, clipped to 0..1, and the
//!    mean dwell time is `dwell_min`, so the stationary distribution equals `p`. Clear
//!    hours (`p` near 1) and overcast hours (`p` near 0) therefore vary little while
//!    partly cloudy hours switch often: the variability depends on the hourly clearness.
//! 3. A small lognormal texture is added and the minute series is `Gcs(t) * c(t)`.
//! 4. The series is rescaled (with a cloud-enhancement cap of `ENHANCEMENT` times the
//!    clear-sky value, redistributing what the cap removes) so that the mean of the 60
//!    minute values equals the hourly value exactly.
//!
//! The generator is deterministic: the same hourly series and seed give the same minutes,
//! on any platform, because the random numbers use only integer and `+ - * /` arithmetic.
//! The Markov state of each hour is drawn independently from the stationary distribution
//! of that hour, so there is no persistence of cloud state across the hour boundary beyond
//! what the hourly clear-sky index itself carries. The distribution has not been compared
//! with measured one-minute data (no such data are bundled); treat it as a plausible
//! stand-in for storage and clipping studies, not as a measurement.
use crate::{day_of_year_utc, irradiance::clearsky_haurwitz};

/// Clear-sky index of the sunny state of the chain.
pub const K_SUN: f64 = 1.0;
/// Clear-sky index of the cloud-shadow state of the chain.
pub const K_SHADE: f64 = 0.2;
/// Largest minute irradiance as a multiple of the clear-sky value (cloud enhancement).
pub const ENHANCEMENT: f64 = 1.3;
/// Default mean dwell time of a chain state, minutes.
pub const DEFAULT_DWELL_MIN: f64 = 6.0;
const TEXTURE: f64 = 0.01;

/// splitmix64: small, fast and fully specified, so the sequence is portable.
struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in [0, 1).
    fn unit(&mut self) -> f64 { (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64 }
    /// Approximately standard normal (Irwin–Hall sum of twelve uniforms).
    fn normal(&mut self) -> f64 { (0..12).map(|_| self.unit()).sum::<f64>() - 6.0 }
}

/// Cosine of the solar zenith angle at a Unix time (UTC) from Spencer's (1971) Fourier series
/// for the declination and the equation of time. Accurate to a few hundredths of a degree, which
/// is ample for the minute shape of an hour.
pub fn cos_zenith(lat_deg: f64, lon_deg: f64, unix: f64) -> f64 {
    let day = (unix / 86400.0).floor();
    let hour_utc = (unix - day * 86400.0) / 3600.0;
    let n = f64::from(day_of_year_utc(unix)) + hour_utc / 24.0;
    let b = std::f64::consts::TAU * (n - 1.0) / 365.0;
    let decl = 0.006918 - 0.399912 * b.cos() + 0.070257 * b.sin() - 0.006758 * (2.0 * b).cos() + 0.000907 * (2.0 * b).sin()
        - 0.002697 * (3.0 * b).cos() + 0.00148 * (3.0 * b).sin();
    let eot_min = 229.18 * (0.000075 + 0.001868 * b.cos() - 0.032077 * b.sin() - 0.014615 * (2.0 * b).cos() - 0.040849 * (2.0 * b).sin());
    let solar_h = hour_utc + lon_deg / 15.0 + eot_min / 60.0;
    let omega = (solar_h - 12.0) * 15.0_f64.to_radians();
    let phi = lat_deg.to_radians();
    phi.sin() * decl.sin() + phi.cos() * decl.cos() * omega.cos()
}

/// Share of minutes in the sunny state for an hourly clear-sky index.
pub fn sunny_share(kh: f64) -> f64 { ((kh - K_SHADE) / (K_SUN - K_SHADE)).clamp(0.0, 1.0) }

/// Minute GHI (W/m²) of one hour. `start_unix` is the start of the hour, `hourly_ghi` its mean.
/// The mean of the returned 60 values equals `hourly_ghi`.
pub fn synthesize_hour(lat_deg: f64, lon_deg: f64, start_unix: i64, hourly_ghi: f64, dwell_min: f64, rng_seed: u64) -> [f64; 60] {
    let mut out = [0.0; 60];
    if hourly_ghi.is_nan() || hourly_ghi <= 1e-9 || !hourly_ghi.is_finite() { return out; }
    let mut gcs = [0.0; 60];
    for (j, g) in gcs.iter_mut().enumerate() {
        let cz = cos_zenith(lat_deg, lon_deg, start_unix as f64 + 60.0 * j as f64 + 30.0);
        *g = if cz > 0.0 { clearsky_haurwitz(cz.min(1.0).acos().to_degrees()) } else { 0.0 };
    }
    let gcs_sum: f64 = gcs.iter().sum();
    if gcs_sum <= 1e-9 { return [hourly_ghi; 60]; }
    let kh = hourly_ghi / (gcs_sum / 60.0);
    let p = sunny_share(kh);
    let mut rng = Rng(rng_seed);
    let tau = dwell_min.max(1.0);
    let (to_sun, to_shade) = (p / tau, (1.0 - p) / tau);
    let mut sun = rng.unit() < p;
    let mut raw = [0.0; 60];
    for j in 0..60 {
        let u = rng.unit();
        if sun { if u < to_shade { sun = false; } } else if u < to_sun { sun = true; }
        let level = if sun { K_SUN } else { K_SHADE };
        let z = rng.normal();
        raw[j] = gcs[j] * level * (TEXTURE * z - 0.5 * TEXTURE * TEXTURE).exp();
    }
    let target = 60.0 * hourly_ghi;
    let cap_k = ENHANCEMENT.max(1.15 * kh);
    let cap: Vec<f64> = gcs.iter().map(|g| cap_k * g).collect();
    let mut clipped = [false; 60];
    let mut ok = false;
    for _ in 0..8 {
        let fixed: f64 = (0..60).filter(|&j| clipped[j]).map(|j| cap[j]).sum();
        let free: f64 = (0..60).filter(|&j| !clipped[j]).map(|j| raw[j]).sum();
        if fixed >= target || free <= 0.0 { break; }
        let s = (target - fixed) / free;
        let mut more = false;
        for j in 0..60 {
            if clipped[j] { out[j] = cap[j]; continue; }
            out[j] = raw[j] * s;
            if out[j] > cap[j] { clipped[j] = true; more = true; }
        }
        if !more { ok = true; break; }
    }
    if !ok {
        // Cannot honour the cap with this shape (very high hourly value): keep the clear-sky shape.
        for j in 0..60 { out[j] = gcs[j] * target / gcs_sum; }
    }
    // Remove the floating-point residual so the hourly mean is exact to rounding.
    let residual = target - out.iter().sum::<f64>();
    let free: f64 = (0..60).filter(|&j| !clipped[j] || !ok).map(|j| out[j]).sum();
    if free > 0.0 {
        for j in 0..60 { if !clipped[j] || !ok { out[j] += residual * out[j] / free; } }
    }
    out
}

/// Minute GHI for a whole series of hours: 60 values per input hour, in order.
/// `start_unix[i]` is the start of hour `i`. Each hour gets its own stream derived from
/// `seed` and the hour index, so the result does not depend on how the series is split.
pub fn synthesize(lat_deg: f64, lon_deg: f64, start_unix: &[i64], hourly_ghi: &[f64], dwell_min: f64, seed: u64) -> Vec<f64> {
    let mut out = Vec::with_capacity(start_unix.len() * 60);
    for (i, (&t, &g)) in start_unix.iter().zip(hourly_ghi).enumerate() {
        let hour_seed = seed ^ (i as u64).wrapping_mul(0xD6E8_FEB8_6659_FD93).wrapping_add(0x1234_5678_9ABC_DEF1);
        out.extend(synthesize_hour(lat_deg, lon_deg, t, g, dwell_min, hour_seed));
    }
    out
}

/// Mean absolute minute-to-minute change of the clear-sky index of an hour (ramp activity),
/// a simple variability measure for tests and reports.
pub fn ramp_activity(minutes: &[f64; 60], lat_deg: f64, lon_deg: f64, start_unix: i64) -> f64 {
    let mut prev: Option<f64> = None;
    let (mut sum, mut count) = (0.0, 0);
    for (j, &g) in minutes.iter().enumerate() {
        let cz = cos_zenith(lat_deg, lon_deg, start_unix as f64 + 60.0 * j as f64 + 30.0);
        if cz <= 0.05 { prev = None; continue; }
        let k = g / clearsky_haurwitz(cz.min(1.0).acos().to_degrees()).max(1.0);
        if let Some(p) = prev { sum += (k - p).abs(); count += 1; }
        prev = Some(k);
    }
    if count == 0 { 0.0 } else { sum / f64::from(count) }
}

#[cfg(test)]
mod tests {
    use super::*;
    const LAT: f64 = 47.0;
    const LON: f64 = 8.0;
    fn noon() -> i64 { crate::days_from_civil(2025, 6, 21) * 86400 + 11 * 3600 }
    fn clear_hour(start: i64) -> f64 {
        (0..60).map(|j| { let cz = cos_zenith(LAT, LON, start as f64 + 60.0 * j as f64 + 30.0); clearsky_haurwitz(cz.acos().to_degrees()) }).sum::<f64>() / 60.0
    }

    #[test]
    fn spencer_zenith_is_close_to_the_known_noon_geometry() {
        // Solar noon at the equinox on the equator, prime meridian: the sun is near the zenith.
        let t = crate::days_from_civil(2025, 3, 20) * 86400 + 12 * 3600;
        assert!(cos_zenith(0.0, 0.0, t as f64) > 0.995);
        // Midnight sun geometry: the sun is below the horizon at local midnight in Zurich.
        assert!(cos_zenith(LAT, LON, (crate::days_from_civil(2025, 6, 21) * 86400) as f64 - 3600.0) < 0.0);
    }

    #[test]
    fn hourly_mean_is_preserved_exactly_for_every_sky() {
        let start = noon();
        let cs = clear_hour(start);
        for share in [0.05, 0.2, 0.35, 0.5, 0.65, 0.8, 0.95, 1.0, 1.05] {
            for seed in 0..20u64 {
                let g = cs * share;
                let m = synthesize_hour(LAT, LON, start, g, DEFAULT_DWELL_MIN, seed);
                let mean = m.iter().sum::<f64>() / 60.0;
                assert!((mean - g).abs() <= 1e-9 * g.max(1.0), "share {share} seed {seed}: {mean} vs {g}");
                assert!(m.iter().all(|v| v.is_finite() && *v >= 0.0));
            }
        }
        // Early morning and late evening hours with a steep clear-sky ramp, and an hour spanning sunrise.
        for hour in [3, 4, 5, 17, 19, 20] {
            let s = crate::days_from_civil(2025, 6, 21) * 86400 + hour * 3600;
            let g = (clear_hour(s) * 0.5).max(5.0);
            let m = synthesize_hour(LAT, LON, s, g, DEFAULT_DWELL_MIN, 3);
            assert!((m.iter().sum::<f64>() / 60.0 - g).abs() < 1e-9 * g.max(1.0), "hour {hour}");
        }
        assert_eq!(synthesize_hour(LAT, LON, noon(), 0.0, 6.0, 1), [0.0; 60]);
    }

    #[test]
    fn same_seed_same_output_and_other_seeds_differ() {
        let start = noon();
        let g = clear_hour(start) * 0.55;
        let a = synthesize_hour(LAT, LON, start, g, 6.0, 42);
        let b = synthesize_hour(LAT, LON, start, g, 6.0, 42);
        let c = synthesize_hour(LAT, LON, start, g, 6.0, 43);
        assert_eq!(a, b);
        assert_ne!(a, c);
        let series = synthesize(LAT, LON, &[start, start + 3600], &[g, g], 6.0, 9);
        assert_eq!(series, synthesize(LAT, LON, &[start, start + 3600], &[g, g], 6.0, 9));
        assert_eq!(series.len(), 120);
        assert_ne!(series[..60], series[60..]);
    }

    #[test]
    fn variability_peaks_for_partly_cloudy_hours() {
        let start = noon();
        let cs = clear_hour(start);
        let activity = |share: f64| (0..40u64).map(|s| ramp_activity(&synthesize_hour(LAT, LON, start, cs * share, 6.0, s), LAT, LON, start)).sum::<f64>() / 40.0;
        let (clear, partly, overcast) = (activity(1.0), activity(0.6), activity(0.12));
        assert!(partly > 3.0 * clear, "partly {partly} clear {clear}");
        assert!(partly > 3.0 * overcast, "partly {partly} overcast {overcast}");
        // Cloud enhancement stays below the cap.
        let m = synthesize_hour(LAT, LON, start, cs * 0.6, 6.0, 5);
        let cap = ENHANCEMENT.max(1.15 * 0.6);
        for (j, v) in m.iter().enumerate() {
            let cz = cos_zenith(LAT, LON, start as f64 + 60.0 * j as f64 + 30.0);
            assert!(*v <= cap * clearsky_haurwitz(cz.acos().to_degrees()) * (1.0 + 1e-9));
        }
    }

    #[test]
    fn sunny_share_follows_the_clear_sky_index() {
        assert_eq!(sunny_share(1.1), 1.0);
        assert_eq!(sunny_share(0.1), 0.0);
        assert!((sunny_share(0.6) - 0.5).abs() < 1e-12);
    }
}
