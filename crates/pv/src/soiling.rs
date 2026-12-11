// SPDX-License-Identifier: GPL-3.0-or-later
//! Rainfall-driven soiling models on an hourly series (SIM-014). Sources: Kimber,
//! Mitchell, Nogradi & Wenger (2006), "The Effect of Soiling on Large Grid-Connected
//! Photovoltaic Systems in California and the Southwest Region of the United States",
//! IEEE 4th WCPEC; Coello & Boyle (2019, IEEE Journal of Photovoltaics 9(5)) Hsu
//! dust-deposition form with the soiling ratio of Coello & Boyle. Window and cleaning
//! conventions follow pvlib-python's `soiling.kimber` and `soiling.hsu` on equal steps.
use crate::cosd;

/// Kimber parameters (pvlib defaults in brackets).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Kimber {
    /// Rain over `rain_accum_hours` that cleans the modules, mm [6].
    pub cleaning_threshold_mm: f64,
    /// Soiling added per day, fraction [0.0015].
    pub loss_rate_per_day: f64,
    /// Days after a cleaning rain without soiling (damp ground) [14].
    pub grace_days: f64,
    /// Upper limit of the soiling fraction [0.3].
    pub max_loss: f64,
    /// Soiling fraction at the first step [0].
    pub initial_loss: f64,
    /// Rain accumulation window, hours [24].
    pub rain_accum_hours: f64,
}

impl Default for Kimber {
    fn default() -> Self {
        Self { cleaning_threshold_mm: 6.0, loss_rate_per_day: 0.0015, grace_days: 14.0, max_loss: 0.3, initial_loss: 0.0, rain_accum_hours: 24.0 }
    }
}

/// Steps in a window of `hours` ending at (and including) the current step.
fn window(hours: f64, step_h: f64) -> usize { ((hours / step_h) - 1e-9).ceil().max(1.0) as usize }

/// Kimber soiling loss fraction per step for rainfall (mm per step) on equal steps of
/// `step_h` hours. `washes` are step indices of manual cleanings.
pub fn kimber(rain_mm: &[f64], step_h: f64, k: &Kimber, washes: &[usize]) -> Vec<f64> {
    let n = rain_mm.len();
    let per_step = k.loss_rate_per_day * step_h / 24.0;
    let (rain_w, grace_w) = (window(k.rain_accum_hours, step_h), window(k.grace_days * 24.0, step_h));
    let mut acc = 0.0;
    let mut last_event: Option<usize> = None;
    let mut cleaned_at = 0.0; // cumulative soiling removed by the last cleaning
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        acc += rain_mm[i].max(0.0);
        if i >= rain_w { acc -= rain_mm[i - rain_w].max(0.0); }
        if acc > k.cleaning_threshold_mm { last_event = Some(i); }
        let cumulative = k.initial_loss + per_step * i as f64;
        let in_grace = last_event.is_some_and(|e| i - e < grace_w);
        if in_grace || washes.contains(&i) { cleaned_at = cumulative; }
        let loss = cumulative - cleaned_at;
        out.push(if loss < k.max_loss { loss } else { k.max_loss });
    }
    out
}

/// Hsu dust-deposition parameters.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Hsu {
    /// Rain over `rain_accum_hours` that cleans the modules, mm.
    pub cleaning_threshold_mm: f64,
    /// Particulate concentrations, µg/m³.
    pub pm2_5_ug_m3: f64,
    pub pm10_ug_m3: f64,
    /// Deposition velocities, m/s [0.0009, 0.004].
    pub velocity_2_5: f64,
    pub velocity_10: f64,
    /// Rain accumulation window, hours [1].
    pub rain_accum_hours: f64,
}

/// Running Hsu state for one surface: deposited mass (g/m²) and the rain window.
#[derive(Debug, Clone, Default)]
pub struct HsuState { mass: f64, rain: std::collections::VecDeque<f64> }

impl Hsu {
    /// Advance one step of `step_h` hours with `rain_mm` at surface tilt `tilt_deg`;
    /// returns the soiling ratio (1 = clean).
    pub fn step(&self, s: &mut HsuState, rain_mm: f64, tilt_deg: f64, step_h: f64) -> f64 {
        s.rain.push_back(rain_mm.max(0.0));
        while s.rain.len() > window(self.rain_accum_hours, step_h) { s.rain.pop_front(); }
        let horizontal = (self.pm2_5_ug_m3 * self.velocity_2_5 + (self.pm10_ug_m3 - self.pm2_5_ug_m3).max(0.0) * self.velocity_10) * 1e-6 * step_h * 3600.0;
        s.mass += horizontal * cosd(tilt_deg);
        if s.rain.iter().sum::<f64>() >= self.cleaning_threshold_mm { s.mass = 0.0; }
        (1.0 - 0.3437 * erf(0.17 * s.mass.powf(0.8473))).min(1.0)
    }
}

/// Error function (Numerical Recipes `erfcc`, fractional error below 1.2e-7).
pub fn erf(x: f64) -> f64 {
    let z = x.abs();
    let t = 1.0 / (1.0 + 0.5 * z);
    let erfc = t * (-z * z - 1.26551223 + t * (1.00002368 + t * (0.37409196 + t * (0.09678418 + t * (-0.18628806
        + t * (0.27886807 + t * (-1.13520398 + t * (1.48851587 + t * (-0.82215223 + t * 0.17087277))))))))).exp();
    if x >= 0.0 { 1.0 - erfc } else { erfc - 1.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    // pvlib-python 0.16.1 `soiling.kimber` (defaults, and threshold 4 mm, 0.004/day, 3-day grace,
    // 10 % cap, 2 % initial, manual wash 2025-02-27 = step 1368) and `soiling.hsu` (threshold
    // 0.5 mm, tilt 30°, PM2.5 20 µg/m³, PM10 45 µg/m³) on 60 days of hourly rain.
    // rain events (step, mm) and samples (step, kimber default, kimber custom, hsu ratio)
    const RAIN: [(usize, f64); 16] = [(123, 1.0), (124, 1.0), (125, 1.0), (126, 1.0), (127, 1.0), (490, 2.0), (491, 2.0), (492, 2.0), (493, 2.0), (1004, 1.2), (1005, 1.2), (1006, 1.2), (1007, 1.2), (1008, 1.2), (1009, 1.2), (1202, 0.6)];
    const PVLIB: [(usize, f64, f64, f64); 40] = [
        (0, 0.0000000000, 0.0200000000, 0.9999188639),
        (37, 0.0023125000, 0.0261666667, 0.9982308625),
        (74, 0.0046250000, 0.0323333333, 0.9968526588),
        (111, 0.0069375000, 0.0385000000, 0.9955792336),
        (148, 0.0092500000, 0.0000000000, 0.9989296415),
        (185, 0.0115625000, 0.0000000000, 0.9974686026),
        (222, 0.0138750000, 0.0008333333, 0.9961547469),
        (259, 0.0161875000, 0.0070000000, 0.9949189743),
        (296, 0.0185000000, 0.0131666667, 0.9937358149),
        (333, 0.0208125000, 0.0193333333, 0.9925920027),
        (370, 0.0231250000, 0.0255000000, 0.9914794378),
        (407, 0.0254375000, 0.0316666667, 0.9903926838),
        (444, 0.0277500000, 0.0378333333, 0.9893278530),
        (481, 0.0300625000, 0.0440000000, 0.9882820352),
        (518, 0.0000000000, 0.0000000000, 0.9987592421),
        (555, 0.0000000000, 0.0000000000, 0.9973214453),
        (592, 0.0000000000, 0.0011666667, 0.9960180079),
        (629, 0.0000000000, 0.0073333333, 0.9947888290),
        (666, 0.0000000000, 0.0135000000, 0.9936104376),
        (703, 0.0000000000, 0.0196666667, 0.9924703328),
        (740, 0.0000000000, 0.0258333333, 0.9913607862),
        (777, 0.0000000000, 0.0320000000, 0.9902765687),
        (814, 0.0000000000, 0.0381666667, 0.9892139198),
        (851, 0.0001875000, 0.0443333333, 0.9881700128),
        (888, 0.0025000000, 0.0505000000, 0.9871426500),
        (925, 0.0048125000, 0.0566666667, 0.9861300772),
        (962, 0.0071250000, 0.0628333333, 0.9851308639),
        (999, 0.0094375000, 0.0690000000, 0.9841438231),
        (1036, 0.0000000000, 0.0000000000, 0.9986756378),
        (1073, 0.0000000000, 0.0000000000, 0.9972484149),
        (1110, 0.0000000000, 0.0016666667, 0.9959499567),
        (1147, 0.0000000000, 0.0078333333, 0.9947239767),
        (1184, 0.0000000000, 0.0140000000, 0.9935479160),
        (1221, 0.0000000000, 0.0201666667, 0.9990166662),
        (1258, 0.0000000000, 0.0263333333, 0.9975427584),
        (1295, 0.0000000000, 0.0325000000, 0.9962234449),
        (1332, 0.0000000000, 0.0386666667, 0.9949842725),
        (1369, 0.0004375000, 0.0001666667, 0.9937986735),
        (1406, 0.0027500000, 0.0063333333, 0.9926529731),
        (1439, 0.0048125000, 0.0118333333, 0.9916579800),
    ];

    #[test]
    fn kimber_and_hsu_match_pvlib() {
        let mut rain = vec![0.0; 24 * 60];
        for (i, mm) in RAIN { rain[i] = mm; }
        let default = kimber(&rain, 1.0, &Kimber::default(), &[]);
        let custom = kimber(&rain, 1.0, &Kimber { cleaning_threshold_mm: 4.0, loss_rate_per_day: 0.004, grace_days: 3.0, max_loss: 0.1, initial_loss: 0.02, rain_accum_hours: 24.0 }, &[1368]);
        let hsu = Hsu { cleaning_threshold_mm: 0.5, pm2_5_ug_m3: 20.0, pm10_ug_m3: 45.0, velocity_2_5: 0.0009, velocity_10: 0.004, rain_accum_hours: 1.0 };
        let mut state = HsuState::default();
        let ratio: Vec<f64> = rain.iter().map(|&r| hsu.step(&mut state, r, 30.0, 1.0)).collect();
        for (i, a, b, c) in PVLIB {
            assert!((default[i] - a).abs() < 1e-9, "kimber default step {i}: {} vs {a}", default[i]);
            assert!((custom[i] - b).abs() < 1e-9, "kimber custom step {i}: {} vs {b}", custom[i]);
            assert!((ratio[i] - c).abs() < 1e-6 * c, "hsu step {i}: {} vs {c}", ratio[i]);
        }
    }

    #[test]
    fn erf_is_accurate() {
        for (x, want) in [(0.1, 0.1124629160182849), (0.5, 0.5204998778130465), (1.0, 0.8427007929497149), (2.0, 0.9953222650189527), (-0.7, -0.6778011938374184)] {
            assert!((erf(x) - want).abs() < 2e-7, "{x}");
        }
    }
}
