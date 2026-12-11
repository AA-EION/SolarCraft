// SPDX-License-Identifier: GPL-3.0-or-later
//! Optional system-level models that sit around the inverter and battery chain. Every block is off
//! by default and is only serialised when set, so older project files load unchanged and the
//! inputs hash of a project that does not use them does not move.
//!
//! * [`Transformer`] (ELEC-008): MV/LV transformer after the inverters, with a no-load loss, a
//!   load (copper) loss that grows with the square of the loading, and optional night disconnection.
//! * [`SystemConsumption`] (ELEC-012): monitoring or controller constant load and tracker motor
//!   consumption. Together with the inverter night/standby power and the transformer no-load loss
//!   it forms the complete self-consumption of the plant, counted in the energy balance.
//! * [`BackupBehaviour`] (STO-008): transfer time at the start of a grid outage and the check that
//!   PV only operates in an outage when a grid-forming device is present.
//! * [`ChargeController`] (STO-001): PV-generator coupling of a battery through a DC-DC charge
//!   controller.
//! * [`Cooling`] (STO-010): cooling mode of a reversible heat pump (EER against ambient temperature).
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct SystemExtras {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transformer: Option<Transformer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consumption: Option<SystemConsumption>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup: Option<BackupBehaviour>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooling: Option<Cooling>,
    /// Book DC power below the inverter start threshold (`InverterSpec::start_power_w`) as its own
    /// loss step (standby/threshold loss) instead of clipping (ELEC-007). Energy is unchanged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub inverter_threshold_loss: bool,
    /// Network model of the transformer(s): impedance, short circuit, regulation (ELEC-008).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<TransformerNetwork>,
}

impl SystemExtras {
    pub fn is_default(&self) -> bool { *self == Self::default() }
}

/// MV/LV transformer between the inverters' AC bus and the grid connection.
///
/// Losses follow the usual two-part model: a constant no-load (iron) loss while the transformer is
/// energised and a load (copper) loss `P_cu = P_k · (S / S_r)²`, where `S` is the apparent power
/// (unity power factor assumed, so `S` equals the PV AC power in W/VA) and `P_k` is the load loss at
/// rated power. Typical distribution transformers: no-load 0.1-0.3 % and load loss 0.8-1.5 % of rated power.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Transformer {
    /// Rated apparent power, kVA.
    pub rated_kva: f64,
    /// No-load (iron) loss, W.
    pub no_load_loss_w: f64,
    /// Load (copper) loss at rated power, W.
    pub load_loss_w: f64,
    /// Disconnect the transformer when the inverters do not feed in, so there is no no-load loss at
    /// night. Without it the transformer stays energised and its no-load loss is drawn from the grid.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub night_disconnect: bool,
}

impl Transformer {
    pub fn valid(&self) -> bool {
        self.rated_kva.is_finite() && self.rated_kva > 0.0 && self.rated_kva <= 200_000.0
            && (0.0..=self.rated_kva * 1000.0 * 0.1).contains(&self.no_load_loss_w)
            && (0.0..=self.rated_kva * 1000.0 * 0.1).contains(&self.load_loss_w)
    }

    /// Load loss, W, at an AC power in W (loading above the rating keeps growing quadratically).
    pub fn load_loss_at(&self, ac_w: f64) -> f64 {
        let loading = ac_w.max(0.0) / (self.rated_kva * 1000.0);
        self.load_loss_w * loading * loading
    }
}

/// Network data of the plant transformer(s) for voltage-regulation and short-circuit studies
/// (ELEC-008). Impedances follow the usual per-unit form: `z = u_k / 100`, split into `r` and `x`
/// by the X/R ratio. The study (`solarcraft_engine::network`) refers everything to a common base.
/// The first transformer is `plant_extras.transformer`; `second` is a second one in series
/// (for example MV/LV at the inverters and HV/MV towards the grid). Losses of both are booked.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TransformerNetwork {
    /// Impedance voltage of the first transformer, % (distribution transformers 4-6 %, larger 6-12 %).
    pub uk_pct: f64,
    /// X/R ratio of its short-circuit impedance (about 2-6 below 1 MVA, 5-15 above).
    #[serde(default = "d_xr")]
    pub x_over_r: f64,
    /// Line-to-line voltage on the inverter side of the first transformer, kV.
    #[serde(default = "d_lv_kv")]
    pub lv_kv: f64,
    /// Line-to-line voltage at the point of connection (grid side of the last transformer), kV.
    #[serde(default = "d_pcc_kv")]
    pub pcc_kv: f64,
    /// Voltage between the two transformers, kV (only with `second`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mid_kv: Option<f64>,
    /// Initial symmetrical short-circuit power of the grid at the point of connection, MVA. Absent: stiff grid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid_short_circuit_mva: Option<f64>,
    /// X/R of the grid source impedance.
    #[serde(default = "d_grid_xr")]
    pub grid_x_over_r: f64,
    /// Short-circuit current of the inverters as a multiple of their rated AC current (1.0-2.0; grid-following inverters about 1.1-1.5).
    #[serde(default = "d_fault_pu")]
    pub inverter_fault_current_pu: f64,
    /// Voltage factor c_max of IEC 60909 (1.05 for low voltage with +6 % tolerance, 1.10 otherwise).
    #[serde(default = "d_cmax")]
    pub c_max: f64,
    /// Apply the impedance correction factor K_T = 0.95 c_max / (1 + 0.6 x_T) of IEC 60909-0 to the transformers.
    #[serde(default = "d_true")]
    pub apply_kt: bool,
    /// Reactive power exported with the active power at the plant's peak, % of P (positive: over-excited,
    /// raises the voltage; negative: absorbing, as with a Q(U) or fixed power-factor setting).
    #[serde(default, skip_serializing_if = "d_is_zero")]
    pub reactive_pct_of_p: f64,
    /// A second transformer in series, towards the grid.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second: Option<SeriesTransformer>,
}

/// Second transformer of the chain: its own losses (booked in series with the first) and impedance.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SeriesTransformer {
    pub transformer: Transformer,
    pub uk_pct: f64,
    #[serde(default = "d_xr")]
    pub x_over_r: f64,
}

fn d_xr() -> f64 { 6.0 }
fn d_lv_kv() -> f64 { 0.4 }
fn d_pcc_kv() -> f64 { 20.0 }
fn d_grid_xr() -> f64 { 10.0 }
fn d_fault_pu() -> f64 { 1.1 }
fn d_cmax() -> f64 { 1.05 }
fn d_true() -> bool { true }
fn d_is_zero(v: &f64) -> bool { *v == 0.0 }

impl TransformerNetwork {
    pub fn valid(&self) -> bool {
        let stage = |uk: f64, xr: f64| uk.is_finite() && (1.0..=25.0).contains(&uk) && xr.is_finite() && (0.5..=50.0).contains(&xr);
        stage(self.uk_pct, self.x_over_r)
            && (0.1..=200.0).contains(&self.lv_kv) && (0.1..=500.0).contains(&self.pcc_kv)
            && self.mid_kv.is_none_or(|v| (0.1..=500.0).contains(&v))
            && self.grid_short_circuit_mva.is_none_or(|s| s.is_finite() && s > 0.0 && s <= 1.0e6)
            && self.grid_x_over_r.is_finite() && (0.1..=50.0).contains(&self.grid_x_over_r)
            && (1.0..=2.5).contains(&self.inverter_fault_current_pu) && (1.0..=1.2).contains(&self.c_max)
            && (-100.0..=100.0).contains(&self.reactive_pct_of_p)
            && self.second.as_ref().is_none_or(|s| s.transformer.valid() && stage(s.uk_pct, s.x_over_r))
    }
}

/// DC bus converter shared by several charge controllers (STO-001): every controller delivers
/// onto one DC bus and a single converter with its own efficiency and power limit feeds the battery.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DcBusConverter {
    /// Bus-to-battery conversion efficiency, 0-1 (typical 0.96-0.99).
    pub efficiency: f64,
    /// Maximum power the converter passes into the battery, kW (input side).
    pub max_power_kw: f64,
}

impl DcBusConverter {
    pub fn valid(&self) -> bool {
        (0.5..=1.0).contains(&self.efficiency) && self.max_power_kw.is_finite() && self.max_power_kw > 0.0
    }
}

/// Constant and tracker loads of the plant that no inverter or battery data covers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SystemConsumption {
    /// Monitoring, data logger, controller and communication equipment, W, around the clock.
    #[serde(default)]
    pub monitoring_w: f64,
    /// Drive power of one tracker, W, averaged over the hours in which the array produces power
    /// (the motors move in daylight; stow movements are not resolved at hourly resolution).
    #[serde(default)]
    pub tracker_motor_w: f64,
    /// Number of trackers. Absent: one per array that has a tracking configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracker_count: Option<u32>,
}

impl SystemConsumption {
    pub fn valid(&self) -> bool {
        [self.monitoring_w, self.tracker_motor_w].iter().all(|v| v.is_finite() && (0.0..=1.0e6).contains(v))
            && self.tracker_count.is_none_or(|n| n <= 100_000)
    }
}

/// Behaviour at the start of a grid outage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackupBehaviour {
    /// Time the backup supply needs to take over at the start of an outage, s. The critical load is
    /// not served in this time (reported as unserved energy of the first outage hour).
    #[serde(default)]
    pub transfer_time_s: f64,
    /// PV only operates in an outage when a grid-forming device supplies the island. When set and no
    /// grid-forming battery inverter or hybrid inverter exists, PV output is lost during outages.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub require_grid_forming: bool,
}

impl BackupBehaviour {
    pub fn valid(&self) -> bool { self.transfer_time_s.is_finite() && (0.0..=3600.0).contains(&self.transfer_time_s) }
}

/// DC-DC charge controller that charges a battery directly from a PV array (PV-generator
/// coupling). The controller replaces the inverter of the named inverter unit: the unit's PV
/// string is not converted to AC, its power goes through the controller into the battery. The
/// battery discharges through the battery inverter of the storage's AC coupling.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChargeController {
    /// Inverter unit (in `electrical.inverters`) whose PV input is wired to the controller.
    pub unit_id: String,
    /// DC-DC conversion efficiency, 0-1 (MPPT controllers: 0.95-0.99).
    pub efficiency: f64,
    /// Maximum charge current into the battery, A.
    pub max_current_a: f64,
    /// Battery voltage the current limit refers to, V (default: the battery's nominal voltage).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_voltage_v: Option<f64>,
}

impl ChargeController {
    pub fn valid(&self) -> bool {
        (0.5..=1.0).contains(&self.efficiency) && self.max_current_a.is_finite() && self.max_current_a > 0.0
            && self.battery_voltage_v.is_none_or(|v| v.is_finite() && v > 0.0)
    }
}

/// Cooling mode of a reversible heat pump. Cooling demand follows the hours above the set point:
/// `Q = k · max(T_out − T_set, 0)` while the schedule allows cooling. The energy efficiency ratio
/// falls linearly with the ambient temperature through the two given points (typical split units:
/// EER 4.0-5.0 at 25 °C and 2.5-3.5 at 35 °C).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cooling {
    pub setpoint_c: f64,
    /// Cooling load per kelvin above the set point, kW/K.
    pub load_kw_per_k: f64,
    /// Cooling capacity of the unit, kW.
    pub capacity_kw: f64,
    pub eer_at_25c: f64,
    pub eer_at_35c: f64,
    /// Daily window in local hours `[from, to)` in which cooling runs. Absent: all day.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hours: Option<[u32; 2]>,
}

impl Cooling {
    pub fn valid(&self) -> bool {
        (15.0..=35.0).contains(&self.setpoint_c) && (0.001..=5000.0).contains(&self.load_kw_per_k)
            && (0.01..=10_000.0).contains(&self.capacity_kw)
            && [self.eer_at_25c, self.eer_at_35c].iter().all(|e| (1.0..=12.0).contains(e))
            && self.hours.is_none_or(|[a, b]| a <= 23 && (1..=24).contains(&b))
    }

    /// EER at an ambient temperature, extrapolated linearly and kept within 1.5-10.
    pub fn eer(&self, ambient_c: f64) -> f64 {
        (self.eer_at_25c + (ambient_c - 25.0) * (self.eer_at_35c - self.eer_at_25c) / 10.0).clamp(1.5, 10.0)
    }

    pub fn runs_at(&self, local_hour_of_day: u32) -> bool {
        self.hours.is_none_or(|[from, to]| if from < to { (from..to).contains(&local_hour_of_day) } else { local_hour_of_day >= from || local_hour_of_day < to })
    }
}
