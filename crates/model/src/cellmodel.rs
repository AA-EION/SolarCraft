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

/// Temperature, calendar-ageing and dynamic-voltage options of a battery (STO-003), set on the
/// storage strategy. All off by default. Coefficients are inputs; the ranges stated on each field
/// are typical published ones for Li-ion cells, not hidden defaults of a particular product.
/// Each battery group carries its own effects (`storage.strategy.effects`, `additional_storage[i].strategy.effects`).
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct BatteryEffects {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thermal: Option<ThermalNode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub calendar: Option<CalendarAgeing>,
    /// First-order RC polarisation element of the equivalent-circuit cell model (needs `cell_model` = `ecm`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rc: Option<RcElement>,
}

impl BatteryEffects {
    pub fn valid(&self) -> bool {
        self.thermal.as_ref().is_none_or(ThermalNode::valid) && self.calendar.as_ref().is_none_or(CalendarAgeing::valid) && self.rc.as_ref().is_none_or(RcElement::valid)
    }
}

fn d_ref_c() -> f64 { 25.0 }

/// One thermal node for the cell temperature: `C dT/dt = (T_amb + offset - T) / R_th + Q_loss`, solved
/// exactly per step. The heat input is the battery's conversion and cell loss of the step.
/// Capacity falls below the reference temperature by a linear rate and the resistance rises with a
/// Q10-style factor per 10 K of cooling (and falls when warmer).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThermalNode {
    /// Thermal resistance to ambient, K per kW of loss (a wall-mounted pack 1-5; an air-conditioned container 0.05-0.5).
    pub r_th_k_per_kw: f64,
    /// Thermal time constant, h (cabinet batteries 1-6, containers 6-24).
    pub tau_h: f64,
    /// Constant offset of the surroundings above the weather file's ambient air, K (garage or technical room: 3-10).
    #[serde(default)]
    pub ambient_offset_k: f64,
    /// Reference temperature of the cell data, C.
    #[serde(default = "d_ref_c")]
    pub reference_c: f64,
    /// Usable capacity lost per kelvin below the reference temperature, % of nominal per K (Li-ion 0.2-1.0, lead-acid 0.5-1.0).
    #[serde(default = "d_cap_slope")]
    pub capacity_pct_per_k_below_ref: f64,
    /// Resistance multiplier per 10 K of cooling (Li-ion 1.3-2.2). Applies to the detailed and the equivalent-circuit models.
    #[serde(default = "d_q10")]
    pub resistance_factor_per_10k: f64,
    /// Cold charge acceptance: full charge power at or above this cell temperature, C (Li-ion 5-15).
    /// Set together with `charge_stop_below_c`; both absent means no derating.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charge_full_above_c: Option<f64>,
    /// No charging at or below this cell temperature, C (Li-ion 0; lead-acid -20). Linear between the two.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charge_stop_below_c: Option<f64>,
    /// Cycle ageing multiplier per 10 K below the reference temperature (1 = none; Li-ion 1.2-2 from lithium plating).
    #[serde(default = "d_one", skip_serializing_if = "is_one")]
    pub cycle_ageing_factor_per_10k_cold: f64,
    /// Cycle ageing multiplier per 10 K above the reference temperature (1 = none; Li-ion 1.3-2).
    #[serde(default = "d_one", skip_serializing_if = "is_one")]
    pub cycle_ageing_factor_per_10k_hot: f64,
}

fn d_one() -> f64 { 1.0 }
#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_one(v: &f64) -> bool { *v == 1.0 }

fn d_cap_slope() -> f64 { 0.5 }
fn d_q10() -> f64 { 1.6 }

impl ThermalNode {
    pub fn valid(&self) -> bool {
        (0.0..=50.0).contains(&self.r_th_k_per_kw) && (0.1..=200.0).contains(&self.tau_h) && (-20.0..=40.0).contains(&self.ambient_offset_k)
            && (0.0..=40.0).contains(&self.reference_c) && (0.0..=2.0).contains(&self.capacity_pct_per_k_below_ref)
            && (1.0..=4.0).contains(&self.resistance_factor_per_10k)
            && match (self.charge_full_above_c, self.charge_stop_below_c) {
                (None, None) => true,
                (Some(full), Some(stop)) => (-40.0..=40.0).contains(&stop) && stop < full && full <= 45.0,
                _ => false,
            }
            && (1.0..=4.0).contains(&self.cycle_ageing_factor_per_10k_cold) && (1.0..=4.0).contains(&self.cycle_ageing_factor_per_10k_hot)
    }

    /// Fraction of the charge power the cells accept at a cell temperature (1 without cold derating).
    pub fn charge_factor(&self, t_c: f64) -> f64 {
        match (self.charge_full_above_c, self.charge_stop_below_c) {
            (Some(full), Some(stop)) if full > stop => ((t_c - stop) / (full - stop)).clamp(0.0, 1.0),
            _ => 1.0,
        }
    }

    /// Cycle ageing multiplier at a cell temperature (1 at the reference temperature).
    pub fn cycle_ageing_factor(&self, t_c: f64) -> f64 {
        let dt = t_c - self.reference_c;
        if dt < 0.0 { self.cycle_ageing_factor_per_10k_cold.powf(-dt / 10.0) } else { self.cycle_ageing_factor_per_10k_hot.powf(dt / 10.0) }.min(20.0)
    }

    /// Usable-capacity factor (0..1) at a cell temperature.
    pub fn capacity_factor(&self, t_c: f64) -> f64 {
        (1.0 - (self.reference_c - t_c).max(0.0) * self.capacity_pct_per_k_below_ref / 100.0).clamp(0.2, 1.0)
    }

    /// Resistance multiplier at a cell temperature.
    pub fn resistance_factor(&self, t_c: f64) -> f64 {
        self.resistance_factor_per_10k.powf((self.reference_c - t_c) / 10.0).clamp(0.3, 10.0)
    }
}

/// Calendar capacity fade: `rate = fade_ref * exp(Ea / R * (1/T_ref - 1/T)) * s(SOC)` per year
/// (Arrhenius), integrated over time at the actual cell temperature and state of charge. `s` is
/// piecewise linear: `soc_stress_empty` at 0 % SOC, 1 at 50 % and `soc_stress_full` at 100 %.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CalendarAgeing {
    /// Capacity loss per year at the reference temperature and 50 % SOC, % of nominal (Li-ion 0.5-4).
    pub fade_pct_per_year_ref: f64,
    /// Activation energy, kJ/mol (typically 20-70 for Li-ion calendar ageing).
    #[serde(default = "d_ea")]
    pub activation_kj_per_mol: f64,
    #[serde(default = "d_ref_c")]
    pub reference_c: f64,
    /// Relative ageing rate at 100 % SOC (1.0-4.0; NMC high, LFP lower).
    #[serde(default = "d_stress_full")]
    pub soc_stress_full: f64,
    /// Relative ageing rate at 0 % SOC (0.2-1.0).
    #[serde(default = "d_stress_empty")]
    pub soc_stress_empty: f64,
}

fn d_ea() -> f64 { 40.0 }
fn d_stress_full() -> f64 { 2.0 }
fn d_stress_empty() -> f64 { 0.5 }

impl CalendarAgeing {
    pub fn valid(&self) -> bool {
        (0.0..=20.0).contains(&self.fade_pct_per_year_ref) && (5.0..=120.0).contains(&self.activation_kj_per_mol)
            && (0.0..=40.0).contains(&self.reference_c) && (1.0..=6.0).contains(&self.soc_stress_full) && (0.0..=1.0).contains(&self.soc_stress_empty)
    }

    pub fn soc_stress(&self, soc: f64) -> f64 {
        let soc = soc.clamp(0.0, 1.0);
        if soc >= 0.5 { 1.0 + (self.soc_stress_full - 1.0) * (soc - 0.5) / 0.5 } else { self.soc_stress_empty + (1.0 - self.soc_stress_empty) * soc / 0.5 }
    }

    /// Capacity loss rate, % of nominal per hour, at a cell temperature (C) and state of charge (0..1).
    pub fn fade_pct_per_hour(&self, t_c: f64, soc: f64) -> f64 {
        const R: f64 = 8.314_462;
        let arrhenius = (self.activation_kj_per_mol * 1000.0 / R * (1.0 / (self.reference_c + 273.15) - 1.0 / (t_c + 273.15))).exp();
        self.fade_pct_per_year_ref * arrhenius * self.soc_stress(soc) / 8760.0
    }
}

/// First-order RC (Thevenin) polarisation element in series with the cell resistance: the voltage
/// across it follows `dv/dt = (i R1 - v) / (R1 C1)` and adds to the terminal drop. At an hourly step
/// it has settled to `i R1`; at minute steps its time constant matters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RcElement {
    /// Polarisation resistance of one cell, mOhm (large prismatic cells 0.2-1.5).
    pub r1_mohm: f64,
    /// Polarisation capacitance of one cell, kF (5-60 kF; the time constant R1 C1 is typically 10-60 s).
    pub c1_kf: f64,
}

impl RcElement {
    pub fn valid(&self) -> bool { (0.01..=100.0).contains(&self.r1_mohm) && (0.1..=500.0).contains(&self.c1_kf) }
    /// Time constant, s.
    pub fn tau_s(&self) -> f64 { self.r1_mohm * self.c1_kf }
}
