// SPDX-License-Identifier: GPL-3.0-or-later
//! Optional cell-level battery models (STO-003). A battery without one keeps the energy-bucket
//! model (simple or detailed). Parameters are inputs with typical ranges, not hidden constants.
//!
//! * **Lead-acid** (`LeadAcid`): capacity rate dependence by the empirical Peukert law
//!   (W. Peukert, 1897) or the kinetic battery model KiBaM (Manwell and McGowan, 1993, two wells
//!   with rate constant `k` and available fraction `c`); charge efficiency that falls towards full
//!   charge; absorption and float limiting of the charge power; ageing from cycles at depth of
//!   discharge with a Wöhler (S-N, Basquin power law) curve and a turning-point half-cycle count.
//! * **Equivalent circuit** (`Ecm`): the Rint model, an open-circuit voltage table over the state of
//!   charge in series with an internal resistance, with current limits from C-rates. Efficiency
//!   follows from the I²R loss at the current the power requires.
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CellModel {
    LeadAcid(LeadAcid),
    Ecm(Ecm),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RateModel {
    /// Peukert: delivered capacity scales with `(I / I_rated)^(1 - k)`. The nominal capacity holds at
    /// the rated discharge time. Exponent `k` 1.1-1.4 for flooded and AGM lead-acid.
    Peukert { exponent: f64, rated_hours: f64 },
    /// KiBaM: `c` is the fraction of charge in the available well (0.1-0.7), `k_per_h` the rate
    /// constant between the wells (0.2-2.0 per hour for lead-acid).
    Kibam { c: f64, k_per_h: f64 },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LeadAcid {
    pub rate: RateModel,
    /// Charge (coulombic and voltage) efficiency at low state of charge, 0-1 (typical 0.90-0.95).
    pub charge_efficiency_low_soc: f64,
    /// Charge efficiency at 100 % state of charge (typical 0.5-0.8): gassing takes most of the current.
    pub charge_efficiency_full: f64,
    /// State of charge from which the charge efficiency starts to fall, % (typical 75-85).
    #[serde(default = "default_taper_start")]
    pub efficiency_taper_start_pct: f64,
    /// Discharge efficiency of the cells at the rated rate, 0-1 (typical 0.93-0.97).
    pub discharge_efficiency: f64,
    /// Absorption phase: above this state of charge the charge power falls linearly (typical 80).
    #[serde(default = "default_taper_start")]
    pub absorption_start_pct: f64,
    /// Charge power at 100 % state of charge (float charge) as a share of the maximum (typical 0.02-0.1).
    #[serde(default = "default_float")]
    pub float_charge_fraction: f64,
    /// Cycles to end of life (80 % capacity) at 100 % depth of discharge (deep-cycle: 300-1200).
    pub cycles_at_full_dod: f64,
    /// Wöhler exponent `b` in `N(d) = N_100 · d^(-b)` (typical 0.8-1.6; larger: shallow cycles are cheaper).
    pub wohler_exponent: f64,
}

fn default_taper_start() -> f64 { 80.0 }
fn default_float() -> f64 { 0.05 }

impl LeadAcid {
    pub fn valid(&self) -> bool {
        let rate_ok = match &self.rate {
            RateModel::Peukert { exponent, rated_hours } => (1.0..=2.0).contains(exponent) && (1.0..=200.0).contains(rated_hours),
            RateModel::Kibam { c, k_per_h } => *c > 0.01 && *c < 1.0 && (0.01..=20.0).contains(k_per_h),
        };
        rate_ok
            && [self.charge_efficiency_low_soc, self.charge_efficiency_full, self.discharge_efficiency].iter().all(|e| (0.3..=1.0).contains(e))
            && (0.0..=100.0).contains(&self.efficiency_taper_start_pct) && (0.0..=100.0).contains(&self.absorption_start_pct)
            && (0.0..=1.0).contains(&self.float_charge_fraction)
            && self.cycles_at_full_dod >= 10.0 && (0.2..=4.0).contains(&self.wohler_exponent)
    }

    /// Cycles to end of life at a depth of discharge (fraction 0-1, at least 5 %).
    pub fn cycles_to_failure(&self, depth: f64) -> f64 {
        self.cycles_at_full_dod * depth.clamp(0.05, 1.0).powf(-self.wohler_exponent)
    }

    /// Charge efficiency at a state of charge (fraction).
    pub fn charge_efficiency(&self, soc: f64) -> f64 {
        let start = self.efficiency_taper_start_pct / 100.0;
        if soc <= start || start >= 1.0 { return self.charge_efficiency_low_soc; }
        let t = ((soc - start) / (1.0 - start)).clamp(0.0, 1.0);
        self.charge_efficiency_low_soc + t * (self.charge_efficiency_full - self.charge_efficiency_low_soc)
    }

    /// Share of the maximum charge power the absorption and float phases allow at a state of charge.
    pub fn charge_power_fraction(&self, soc: f64) -> f64 {
        let start = self.absorption_start_pct / 100.0;
        if soc <= start || start >= 1.0 { return 1.0; }
        let t = ((soc - start) / (1.0 - start)).clamp(0.0, 1.0);
        1.0 - t * (1.0 - self.float_charge_fraction)
    }
}

/// Rint equivalent circuit of a Li-ion cell, scaled to the pack.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ecm {
    /// Open-circuit voltage per cell: (state of charge 0-1, volts), ascending.
    pub ocv_soc: Vec<[f64; 2]>,
    /// Capacity of one cell, Ah.
    pub cell_capacity_ah: f64,
    /// DC internal resistance of one cell, mOhm (typical 0.5-3 for large prismatic cells, 15-40 for 18650).
    pub r_cell_mohm: f64,
    /// Maximum continuous charge and discharge current as multiples of the capacity (C-rate).
    pub max_charge_c: f64,
    pub max_discharge_c: f64,
    /// Coulombic efficiency of charge and discharge, 0-1 (typical 0.99-0.999).
    #[serde(default = "default_coulombic")]
    pub coulombic_efficiency: f64,
    /// Cells in series per string. Absent: nominal pack voltage over the mean open-circuit voltage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_cells: Option<u32>,
}

fn default_coulombic() -> f64 { 0.995 }

impl Ecm {
    pub fn valid(&self) -> bool {
        self.ocv_soc.len() >= 2 && self.ocv_soc.windows(2).all(|w| w[1][0] > w[0][0]) && self.ocv_soc.iter().all(|k| (0.0..=1.0).contains(&k[0]) && (0.5..=5.0).contains(&k[1]))
            && (0.1..=10_000.0).contains(&self.cell_capacity_ah) && (0.01..=500.0).contains(&self.r_cell_mohm)
            && (0.05..=20.0).contains(&self.max_charge_c) && (0.05..=20.0).contains(&self.max_discharge_c)
            && (0.9..=1.0).contains(&self.coulombic_efficiency) && self.series_cells.is_none_or(|n| n >= 1)
    }

    /// Open-circuit voltage per cell at a state of charge (flat beyond the table ends).
    pub fn ocv(&self, soc: f64) -> f64 {
        let k = &self.ocv_soc;
        if soc <= k[0][0] { return k[0][1]; }
        for w in k.windows(2) {
            if soc <= w[1][0] { let t = (soc - w[0][0]) / (w[1][0] - w[0][0]); return w[0][1] + t * (w[1][1] - w[0][1]); }
        }
        k[k.len() - 1][1]
    }
}
