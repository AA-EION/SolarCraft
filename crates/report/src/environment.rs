// SPDX-License-Identifier: GPL-3.0-or-later
//! Environmental outputs: CO2 emissions avoided by the PV energy.
//!
//! Convention (also stated in the reports and in `docs/results-and-reports.md`):
//! the counted energy is the PV generation that reaches the site, that is the
//! AC energy delivered to the bus plus any PV charged into a DC-coupled battery,
//! less curtailed energy. It is the PV energy used on site (directly or through
//! storage) plus the PV energy exported. Emissions avoided = counted energy ×
//! grid emission factor (`report.grid_co2_g_per_kwh`). Lifetime figures repeat
//! the simulated year over `economics.horizon_years` with the economics
//! degradation per year (year n yields (1 − d)^(n−1) of year 1). Life-cycle
//! emissions of the plant itself are not deducted.
use serde::Serialize;
use solarcraft_engine::SimResult;
use solarcraft_model::Project;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Equivalents {
    /// Kilometres a passenger car emitting `car_g_co2_per_km` would drive for the avoided CO2.
    pub car_km_per_year: f64,
    pub car_km_lifetime: f64,
    /// Mature trees that absorb `tree_kg_co2_per_year` each, to offset the avoided CO2 of one year.
    pub trees_equivalent: f64,
    pub car_g_co2_per_km: f64,
    pub tree_kg_co2_per_year: f64,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Environmental {
    pub grid_co2_g_per_kwh: f64,
    /// PV energy counted in the first year, kWh.
    pub pv_energy_kwh: f64,
    /// Part of it used on site, kWh.
    pub used_on_site_kwh: f64,
    /// Part of it exported to the grid, kWh.
    pub exported_kwh: f64,
    pub avoided_kg_per_year: f64,
    pub lifetime_years: u32,
    pub degradation_pct_per_year: f64,
    pub lifetime_energy_kwh: f64,
    pub avoided_kg_lifetime: f64,
    pub equivalents: Option<Equivalents>,
    /// How the figures are counted (English; reports translate it).
    pub convention: &'static str,
}

pub const CONVENTION: &str = "PV energy used on site plus exported (PV generation less curtailment) times the grid emission factor; \
lifetime = simulated year over the economics horizon with its yearly degradation; plant life-cycle emissions are not deducted.";

/// Environmental outputs of a run for the project's report settings.
pub fn compute(p: &Project, r: &SimResult) -> Environmental {
    let settings = &p.report;
    let factor = if settings.grid_co2_g_per_kwh.is_finite() { settings.grid_co2_g_per_kwh.max(0.0) } else { 0.0 };
    let b = &r.balance;
    let generated = if b.pv_generation_kwh > 0.0 { b.pv_generation_kwh } else { r.annual.ac_kwh };
    let counted = (generated - b.curtailed_kwh).max(0.0);
    let exported = b.export_kwh.clamp(0.0, counted);
    let years = p.economics.horizon_years.max(1);
    let degradation = p.economics.degradation_pct_per_year.clamp(0.0, 100.0);
    let keep = 1.0 - degradation / 100.0;
    let lifetime_energy: f64 = (0..years).map(|year| counted * keep.powi(year as i32)).sum();
    let per_year = counted * factor / 1000.0;
    let lifetime = lifetime_energy * factor / 1000.0;
    let equivalents = settings.show_co2_equivalents.then(|| {
        let per_km = |kg: f64| if settings.car_g_co2_per_km > 0.0 { kg * 1000.0 / settings.car_g_co2_per_km } else { 0.0 };
        Equivalents {
            car_km_per_year: per_km(per_year), car_km_lifetime: per_km(lifetime),
            trees_equivalent: if settings.tree_kg_co2_per_year > 0.0 { per_year / settings.tree_kg_co2_per_year } else { 0.0 },
            car_g_co2_per_km: settings.car_g_co2_per_km, tree_kg_co2_per_year: settings.tree_kg_co2_per_year,
        }
    });
    Environmental {
        grid_co2_g_per_kwh: factor, pv_energy_kwh: counted, used_on_site_kwh: counted - exported, exported_kwh: exported,
        avoided_kg_per_year: per_year, lifetime_years: years, degradation_pct_per_year: degradation, lifetime_energy_kwh: lifetime_energy,
        avoided_kg_lifetime: lifetime, equivalents, convention: CONVENTION,
    }
}
