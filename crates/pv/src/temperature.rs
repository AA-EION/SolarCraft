// SPDX-License-Identifier: GPL-3.0-or-later
//! Cell/module temperature. Faiman (2008), Prog. Photovolt. 16:307;
//! King et al. (2004) SAND2004-3535 (SAPM); linear NOCT model of Duffie & Beckman,
//! Solar Engineering of Thermal Processes (4th ed., 2013, ch. 23) with the wind
//! dependence of the convective coefficient h = 5.7 + 3.8 v (McAdams 1954); PVsyst-style
//! thermal balance (Uc, Uv) after Mattei et al. (2006), Solar Energy Mater. Sol. Cells
//! 90:1–10; first-order thermal-mass lag with exact discretisation.

/// Faiman: T = Ta + E/(u0 + u1·ws). Defaults u0 = 25 W/m²K, u1 = 6.84 W·s/m³K.
pub fn faiman(poa: f64, temp_air: f64, wind: f64, u0: f64, u1: f64) -> f64 {
    temp_air + poa / (u0 + u1 * wind)
}

/// SAPM cell temperature. Open-rack glass/glass: a=-3.47, b=-0.0594, ΔT=3.
pub fn sapm_cell(poa: f64, temp_air: f64, wind: f64, a: f64, b: f64, delta_t: f64) -> f64 {
    let module = poa * (a + b * wind).exp() + temp_air;
    module + poa / 1000.0 * delta_t
}

/// Linear NOCT model: Tc = Ta + (NOCT − 20)/800 · G · (1 − η/τα). NOCT conditions are
/// 800 W/m², 20 °C and 1 m/s wind; with `wind_correction` the rise is scaled by
/// h(1 m/s)/h(v) with h = 5.7 + 3.8 v. `eta` is the module efficiency, `tau_alpha` the
/// transmittance-absorptance product (0.9 typical).
pub fn noct(poa: f64, temp_air: f64, wind: Option<f64>, noct_c: f64, eta: f64, tau_alpha: f64) -> f64 {
    let wind_factor = wind.map_or(1.0, |v| (5.7 + 3.8) / (5.7 + 3.8 * v.max(0.0)));
    temp_air + (noct_c - 20.0) / 800.0 * poa * (1.0 - eta / tau_alpha) * wind_factor
}

/// PVsyst-style thermal balance: Tc = Ta + α G (1 − η)/(Uc + Uv v), α the absorptance.
pub fn pvsyst(poa: f64, temp_air: f64, wind: f64, uc: f64, uv: f64, absorptance: f64, eta: f64) -> f64 {
    temp_air + absorptance * poa * (1.0 - eta) / (uc + uv * wind)
}

/// First-order thermal lag. With the steady-state temperature held constant over `dt_s`,
/// T₁ = Tss + (T₀ − Tss)·exp(−dt/τ) is exact. `tau_s` ≤ 0 means no lag.
pub fn lag(previous: f64, steady: f64, dt_s: f64, tau_s: f64) -> f64 {
    if tau_s <= 0.0 || !previous.is_finite() { return steady; }
    steady + (previous - steady) * (-dt_s / tau_s).exp()
}

/// Classic module temperature used by the archived PV simulation. Each hourly
/// interval starts from the preceding interval's mean module temperature.
pub struct ClassicModuleTemperature {
    heat_transfer: f64,
    previous_mean: f64,
    residual: f64,
}

impl ClassicModuleTemperature {
    pub fn new(mounting: u8, area_m2: f64, weight_kg: Option<f64>, half_cell: bool, ambient_c: f64) -> Option<Self> {
        let rise = *[29.0, 32.0, 43.0, 28.0, 22.0, 20.0].get(usize::from(mounting))?
            - if half_cell { 2.0 } else { 0.0 };
        let area = if area_m2.is_finite() && area_m2 > 0.0 { area_m2 } else { 1.8 };
        let weight = weight_kg.filter(|w| w.is_finite() && *w >= 1e-5).unwrap_or(17.0 * area);
        let heat_transfer = 1000.0 / rise;
        let capacity = 830.0 * weight / area;
        let response = heat_transfer * 3600.0 / capacity;
        let residual = if response > 0.0 { -(-response).exp_m1() / response } else { 1.0 };
        Some(Self { heat_transfer, previous_mean: ambient_c, residual })
    }

    pub fn step(&mut self, irradiance: f64, ambient_c: f64) -> f64 {
        let mean = if irradiance <= 30.0 && (self.previous_mean - ambient_c).abs() < 0.1 {
            ambient_c
        } else {
            let equilibrium = ambient_c + irradiance / self.heat_transfer;
            equilibrium + (self.previous_mean - equilibrium) * self.residual
        };
        self.previous_mean = mean;
        mean
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn steady_models_hit_their_defining_points() {
        // NOCT point: 800 W/m², 20 °C: Tc − Ta = NOCT − 20 when η = 0.
        assert!((noct(800.0, 20.0, None, 45.0, 0.0, 0.9) - 45.0).abs() < 1e-12);
        assert!((noct(800.0, 20.0, Some(1.0), 45.0, 0.0, 0.9) - 45.0).abs() < 1e-12);
        assert!(noct(800.0, 20.0, Some(5.0), 45.0, 0.0, 0.9) < 40.0);
        assert!((noct(1000.0, 25.0, None, 45.0, 0.2, 0.9) - (25.0 + 25.0 / 800.0 * 1000.0 * (1.0 - 0.2 / 0.9))).abs() < 1e-12);
        assert!((pvsyst(1000.0, 25.0, 3.0, 29.0, 0.0, 0.9, 0.2) - (25.0 + 0.9 * 1000.0 * 0.8 / 29.0)).abs() < 1e-12);
        assert!((pvsyst(1000.0, 25.0, 3.0, 25.0, 1.2, 0.9, 0.2) - (25.0 + 720.0 / 28.6)).abs() < 1e-12);
        assert!((sapm_cell(1000.0, 20.0, 0.0, -3.47, -0.0594, 3.0) - (20.0 + 1000.0 * (-3.47f64).exp() + 3.0)).abs() < 1e-9);
    }

    #[test]
    fn lag_is_exact_for_a_constant_input() {
        let (tau, mut t) = (1800.0, 20.0);
        for _ in 0..3 { t = lag(t, 50.0, 3600.0, tau); }
        assert!((t - (50.0 - 30.0 * (-3.0 * 3600.0 / tau).exp())).abs() < 1e-9);
        assert_eq!(lag(10.0, 50.0, 3600.0, 0.0), 50.0);
        assert_eq!(lag(f64::NAN, 50.0, 3600.0, 600.0), 50.0);
    }

    #[test]
    fn classic_temperature_carries_the_previous_hour_mean() {
        let mut model = ClassicModuleTemperature::new(0, 1.67, Some(18.0), false, 20.0).unwrap();
        let x: f64 = 3600.0 * (1000.0 / 29.0) / (830.0 * 18.0 / 1.67);
        let residual = (1.0 - (-x).exp()) / x;
        let first = 20.0 + 29.0 * (1.0 - residual);
        assert!((model.step(1000.0, 20.0) - first).abs() < 1e-10);
        assert!((model.step(0.0, 20.0) - (20.0 + (first - 20.0) * residual)).abs() < 1e-10);
        assert!(ClassicModuleTemperature::new(6, 1.67, None, true, 20.0).is_none());
    }
}
