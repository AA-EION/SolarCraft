// SPDX-License-Identifier: GPL-3.0-or-later
//! Multi-year yield (SIM-013). Off by default.
//!
//! The simulated year is year 1. For every later year of the economic horizon the PV output is
//! scaled by the degradation factor (compound `(1 - d)^(y - 1)` or linear, with an optional
//! first-year loss) and the grid-connected energy balance is run again, so self-consumption,
//! feed-in and grid import respond to the smaller PV output and, when the project has a battery,
//! to its capacity fade: 20 % over `cycle_life` equivalent full cycles (the engine's own
//! definition of end of life) accumulated year by year, plus a calendar fade per year, never
//! below the configured floor. The cash flow then takes savings from the avoided grid
//! energy and export revenue from the exported energy of each year.
//!
//! Simplifications: the DC power of every inverter is scaled in proportion (the operating
//! voltage is kept, clipping reacts through the inverter model), weather and load repeat
//! every year, and the cash flow scales the first-year bill by the energy ratios, as it does for
//! the single degradation factor.
use crate::energy::Balance;
use serde::{Deserialize, Serialize};
use solarcraft_model::simmodels::Lifetime;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LifetimeYear {
    pub year: u32,
    /// PV output relative to the simulated year.
    pub pv_factor: f64,
    pub pv_kwh: f64,
    /// Load supplied from own PV and battery (load served minus grid supply), kWh.
    pub self_consumption_kwh: f64,
    pub feed_in_kwh: f64,
    pub grid_import_kwh: f64,
    pub self_consumption_rate: f64,
    pub autarky: f64,
    /// Equivalent full cycles in the year (batteries only).
    #[serde(default)]
    pub battery_full_cycles: f64,
    /// Usable capacity at the start of the year, % of nominal (batteries only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_capacity_pct: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LifetimeResult {
    pub years: Vec<LifetimeYear>,
    pub notes: Vec<String>,
}

/// Per-year multipliers of the first-year bill used by the cash flow (index 0 is year 1).
#[derive(Debug, Clone, Default)]
pub struct YieldFactors { pub pv: Vec<f64>, pub savings: Vec<f64>, pub export: Vec<f64> }

fn supplied_by_system(b: &Balance) -> f64 { (b.load_served_kwh - b.grid_to_load_kwh).max(0.0) }

/// Build the table. `rerun(pv_factor, battery_capacity_factor)` repeats the energy balance;
/// `cycle_life` is the battery's life in full equivalent cycles (None without a battery).
pub(crate) fn build(settings: &Lifetime, economics_degradation_pct: f64, years: u32, base: &Balance, cycle_life: Option<f64>,
    mut rerun: impl FnMut(f64, f64) -> Result<Balance, String>) -> Result<(LifetimeResult, YieldFactors), String> {
    let mut result = LifetimeResult::default();
    let mut factors = YieldFactors::default();
    let (base_supply, base_export, base_pv) = (supplied_by_system(base), base.export_kwh, base.pv_generation_kwh);
    let ratio = |value: f64, reference: f64, fallback: f64| if reference > 1e-9 { value / reference } else { fallback };
    let mut cycles = 0.0;
    for year in 1..=years {
        let pv_factor = settings.pv_factor(year, economics_degradation_pct);
        let capacity_pct = cycle_life.map(|life| {
            let fade = 20.0 * cycles / life.max(1.0) + settings.battery_calendar_fade_pct_per_year * f64::from(year - 1);
            (100.0 - fade).max(settings.battery_floor_pct).min(100.0)
        });
        let capacity_factor = capacity_pct.map_or(1.0, |c| c / 100.0);
        let balance = if pv_factor == 1.0 && capacity_factor == 1.0 { base.clone() } else { rerun(pv_factor, capacity_factor)? };
        cycles += balance.battery_full_cycles;
        let supply = supplied_by_system(&balance);
        result.years.push(LifetimeYear {
            year, pv_factor, pv_kwh: balance.pv_generation_kwh, self_consumption_kwh: supply, feed_in_kwh: balance.export_kwh,
            grid_import_kwh: balance.import_kwh, self_consumption_rate: balance.self_consumption_rate, autarky: balance.autarky,
            battery_full_cycles: balance.battery_full_cycles, battery_capacity_pct: capacity_pct,
        });
        factors.pv.push(ratio(balance.pv_generation_kwh, base_pv, pv_factor));
        factors.savings.push(ratio(supply, base_supply, pv_factor));
        factors.export.push(ratio(balance.export_kwh, base_export, pv_factor));
    }
    result.notes.push("Each year repeats the grid-connected energy balance with the PV output degraded and, for a battery, the capacity faded; weather and loads repeat.".into());
    if cycle_life.is_some() {
        result.notes.push("Battery fade: 20 % over the cell's cycle life in equivalent full cycles, plus the configured calendar fade, never below the floor.".into());
    }
    Ok((result, factors))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Balance {
        Balance { pv_generation_kwh: 1000.0, load_served_kwh: 800.0, grid_to_load_kwh: 500.0, export_kwh: 700.0, import_kwh: 500.0, self_consumption_rate: 0.3, autarky: 0.375, ..Default::default() }
    }

    #[test]
    fn compound_degradation_is_the_analytic_geometric_decay() {
        let s = Lifetime { degradation_pct_per_year: Some(0.5), ..Default::default() };
        for y in 1..=25 { assert!((s.pv_factor(y, 9.0) - 0.995f64.powi(y as i32 - 1)).abs() < 1e-12); }
        let lid = Lifetime { first_year_loss_pct: 2.0, ..s.clone() };
        assert!((lid.pv_factor(1, 0.0) - 0.98).abs() < 1e-15 && (lid.pv_factor(11, 0.0) - 0.98 * 0.995f64.powi(10)).abs() < 1e-12);
        let linear = Lifetime { linear: true, ..s };
        assert!((linear.pv_factor(21, 0.0) - 0.9).abs() < 1e-12);
        // Without its own value the economics degradation applies.
        assert!((Lifetime::default().pv_factor(3, 1.0) - 0.99f64.powi(2)).abs() < 1e-12);
    }

    #[test]
    fn year_one_reuses_the_base_balance_and_ratios_start_at_one() {
        let s = Lifetime { degradation_pct_per_year: Some(1.0), battery_calendar_fade_pct_per_year: 0.0, ..Default::default() };
        let mut calls = vec![];
        let (table, factors) = build(&s, 0.0, 3, &base(), None, |pv, cap| {
            calls.push((pv, cap));
            Ok(Balance { pv_generation_kwh: 1000.0 * pv, load_served_kwh: 800.0, grid_to_load_kwh: 500.0 + 300.0 * (1.0 - pv), export_kwh: 700.0 * pv, ..Default::default() })
        }).unwrap();
        assert_eq!(calls.len(), 2);
        assert_eq!(table.years.len(), 3);
        assert_eq!((factors.pv[0], factors.savings[0], factors.export[0]), (1.0, 1.0, 1.0));
        assert!((factors.pv[2] - 0.99f64.powi(2)).abs() < 1e-12);
        // Savings fall faster than the PV output: less PV means less avoided grid energy.
        assert!(factors.savings[2] < 1.0 && table.years[2].self_consumption_kwh < table.years[0].self_consumption_kwh);
        assert!(table.years[0].battery_capacity_pct.is_none());
    }

    #[test]
    fn battery_fade_accumulates_from_cycles_and_calendar_and_respects_the_floor() {
        let s = Lifetime { degradation_pct_per_year: Some(0.0), battery_calendar_fade_pct_per_year: 1.0, battery_floor_pct: 90.0, ..Default::default() };
        let mut caps = vec![];
        let (table, _) = build(&s, 0.0, 6, &Balance { battery_full_cycles: 300.0, ..base() }, Some(6000.0), |_, cap| { caps.push(cap); Ok(Balance { battery_full_cycles: 300.0, ..base() }) }).unwrap();
        // Year 2: 20 % * 300 / 6000 = 1 % cycle fade + 1 % calendar fade = 98 %.
        assert!((table.years[1].battery_capacity_pct.unwrap() - 98.0).abs() < 1e-9);
        assert!((table.years[2].battery_capacity_pct.unwrap() - 96.0).abs() < 1e-9);
        assert_eq!(table.years[5].battery_capacity_pct, Some(90.0));
        assert!(caps.iter().all(|c| (0.9..1.0).contains(c)));
    }
}
