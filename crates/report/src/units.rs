// SPDX-License-Identifier: GPL-3.0-or-later
//! Display units (PRJ-006). The engine stays in SI; these helpers only change how a
//! value is printed. Metric output is exactly what the reports printed before.
use crate::i18n::Lang;
pub use solarcraft_model::report::UnitSystem;
use solarcraft_model::Project;

pub const FT_PER_M: f64 = 3.280_839_895;
pub const FT2_PER_M2: f64 = 10.763_910_417;
pub const MPH_PER_M_S: f64 = 2.236_936_292;

/// The unit system a project's reports use (the app fills in the user's setting when the project has none).
pub fn of(p: &Project) -> UnitSystem { p.report.unit_system.unwrap_or_default() }

pub fn m_to_ft(m: f64) -> f64 { m * FT_PER_M }
pub fn c_to_f(c: f64) -> f64 { c * 9.0 / 5.0 + 32.0 }
pub fn m2_to_ft2(a: f64) -> f64 { a * FT2_PER_M2 }
pub fn m_s_to_mph(v: f64) -> f64 { v * MPH_PER_M_S }

pub fn length_unit(u: UnitSystem) -> &'static str { if u == UnitSystem::Imperial { "ft" } else { "m" } }
pub fn temperature_unit(u: UnitSystem) -> &'static str { if u == UnitSystem::Imperial { "°F" } else { "°C" } }
pub fn area_unit(u: UnitSystem) -> &'static str { if u == UnitSystem::Imperial { "ft²" } else { "m²" } }
pub fn wind_unit(u: UnitSystem) -> &'static str { if u == UnitSystem::Imperial { "mph" } else { "m/s" } }

/// Length in metres as a number in the display unit.
pub fn length(u: UnitSystem, m: f64) -> f64 { if u == UnitSystem::Imperial { m_to_ft(m) } else { m } }
pub fn temperature(u: UnitSystem, c: f64) -> f64 { if u == UnitSystem::Imperial { c_to_f(c) } else { c } }
pub fn area(u: UnitSystem, m2: f64) -> f64 { if u == UnitSystem::Imperial { m2_to_ft2(m2) } else { m2 } }
pub fn wind(u: UnitSystem, v: f64) -> f64 { if u == UnitSystem::Imperial { m_s_to_mph(v) } else { v } }

pub fn fmt_length(l: Lang, u: UnitSystem, m: f64, decimals: usize) -> String { format!("{} {}", l.num(length(u, m), decimals), length_unit(u)) }
pub fn fmt_temperature(l: Lang, u: UnitSystem, c: f64, decimals: usize) -> String { format!("{} {}", l.num(temperature(u, c), decimals), temperature_unit(u)) }

/// Cable sizes: (label, cross-section in mm²). AWG sizes, then kcmil.
pub const CABLE_SIZES: &[(&str, f64)] = &[
    ("18 AWG", 0.823), ("16 AWG", 1.31), ("14 AWG", 2.08), ("12 AWG", 3.31), ("10 AWG", 5.26), ("8 AWG", 8.37), ("6 AWG", 13.3), ("4 AWG", 21.2),
    ("3 AWG", 26.7), ("2 AWG", 33.6), ("1 AWG", 42.4), ("1/0 AWG", 53.5), ("2/0 AWG", 67.4), ("3/0 AWG", 85.0), ("4/0 AWG", 107.2),
    ("250 kcmil", 126.7), ("300 kcmil", 152.0), ("350 kcmil", 177.3), ("400 kcmil", 202.7), ("500 kcmil", 253.4), ("600 kcmil", 304.0),
    ("750 kcmil", 380.0), ("1000 kcmil", 506.7),
];

/// The AWG or kcmil size whose area is closest to `mm2` (on a log scale).
pub fn awg_label(mm2: f64) -> &'static str {
    let target = mm2.max(1e-6).ln();
    CABLE_SIZES.iter().min_by(|a, b| (a.1.ln() - target).abs().total_cmp(&(b.1.ln() - target).abs())).map_or("", |s| s.0)
}

/// Cross-section as printed in a table cell: the metric number, or the nearest AWG/kcmil size.
pub fn cable_section(l: Lang, u: UnitSystem, mm2: f64, decimals: usize) -> String {
    if u == UnitSystem::Imperial { awg_label(mm2).to_string() } else { l.num(mm2, decimals) }
}
pub fn cable_section_unit(u: UnitSystem) -> &'static str { if u == UnitSystem::Imperial { "AWG/kcmil" } else { "mm²" } }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn conversions_round_trip() {
        for v in [0.0, 1.0, 12.5, 1234.567] {
            assert!((m_to_ft(v) / FT_PER_M - v).abs() < 1e-9);
            assert!(((c_to_f(v) - 32.0) * 5.0 / 9.0 - v).abs() < 1e-9);
            assert!((m2_to_ft2(v) / FT2_PER_M2 - v).abs() < 1e-9);
            assert!((m_s_to_mph(v) / MPH_PER_M_S - v).abs() < 1e-9);
        }
        assert_eq!(c_to_f(100.0), 212.0);
    }
    #[test]
    fn cable_sizes_map_to_standard_conductors() {
        assert_eq!(awg_label(4.0), "12 AWG");
        assert_eq!(awg_label(6.0), "10 AWG");
        assert_eq!(awg_label(16.0), "6 AWG");
        assert_eq!(awg_label(120.0), "250 kcmil");
        assert_eq!(cable_section(Lang::En, UnitSystem::Metric, 6.0, 2), "6.00");
        assert_eq!(cable_section(Lang::En, UnitSystem::Imperial, 6.0, 2), "10 AWG");
    }
}
