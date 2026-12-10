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
