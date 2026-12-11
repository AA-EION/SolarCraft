// SPDX-License-Identifier: GPL-3.0-or-later
//! Hourly energy flows: inverters, consumption, battery dispatch and grid.
//!
//! The battery's usable energy is split into three allocations (backup,
//! self-consumption, grid services). Every stored watt-hour belongs to exactly
//! one allocation, so the same energy can never be promised twice. Charging
//! fills the allocations in the configured priority order; each use may only
//! discharge the allocations it is entitled to:
//!
//! | Use | May discharge |
//! |---|---|
//! | Normal consumption | self-consumption |
//! | Peak shaving / export window | grid services |
//! | Outage (critical load only, grid absent) | self-consumption, then grid services, then backup |
//!
//! Sign convention: all flows are non-negative magnitudes in Wh per hour.
//! The system boundary balance closes every hour:
//! PV DC + import = load served + standby + export + curtailed + clipped +
//! inverter losses + AC wiring losses + battery conversion losses + Δstored + self-discharge.
use crate::wiring::{Delivery, Routed};
use serde::{Deserialize, Serialize};
use solarcraft_model::equipment::{BatteryInverterSpec, BatterySpec, InverterSpec};
use solarcraft_model::plant::{BatteryModel, Coupling, EnergyUse, FeedIn, GridService, MaintenanceKind, Storage, TimedBatteryOperation};
use solarcraft_model::Project;

mod battery_fleet;
mod dc_fleet;
mod optimizer;
use battery_fleet::{AcFleet, HybridTransfers};
use dc_fleet::{DcFleet, DcHour};
pub use optimizer::DispatchPrices;
use optimizer::{Limits, Planner};

/// One inverter's hourly DC input after DC losses.
#[derive(Clone)]
pub struct UnitInput<'a> {
    pub id: &'a str,
    pub spec: &'a InverterSpec,
    pub dc_w: Vec<f64>,
    /// Power-weighted DC operating voltage per hour (0 when idle).
    pub v_dc: Vec<f64>,
    /// AC output limit per hour after temperature derating, W (empty: the rating `pac_max_w`).
    /// It can exceed the rating where the derating curve allows more power at low temperature.
    pub ac_cap_w: Vec<f64>,
}
impl UnitInput<'_> {
    pub fn v(&self, k: usize) -> Option<f64> { self.v_dc.get(k).copied().filter(|v| *v > 0.0) }
    /// AC output limit in hour `k`, W.
    pub fn cap(&self, k: usize) -> f64 { self.ac_cap_w.get(k).copied().unwrap_or(self.spec.pac_max_w) }
    /// Inverter AC output and DC power converted in hour `k` (see [`inverter_ac`]).
    pub fn ac(&self, pdc: f64, k: usize) -> (f64, f64) { inverter_ac_capped(self.spec, pdc, self.v(k), self.cap(k)) }
}

/// Inverter AC output (before AC wiring) and the DC power actually converted.
/// Below the start threshold (`start_power_w`, DC side) the inverter does not operate.
pub fn inverter_ac(spec: &InverterSpec, pdc: f64, v: Option<f64>) -> (f64, f64) {
    inverter_ac_capped(spec, pdc, v, spec.pac_max_w)
}

/// As [`inverter_ac`] with the AC output limited to `cap_w` (temperature derating).
pub fn inverter_ac_capped(spec: &InverterSpec, pdc: f64, v: Option<f64>, cap_w: f64) -> (f64, f64) {
    if pdc <= 0.0 || spec.start_power_w.is_some_and(|s| pdc < s) { return (0.0, 0.0); }
    let pdc_lim = spec.pdc_max_w.map_or(pdc, |m| pdc.min(m));
    let ac = pdc_lim * spec.efficiency_v(pdc_lim, v);
    if ac <= cap_w { return (ac, pdc_lim); }
    if cap_w <= 0.0 { return (0.0, 0.0); }
    let dc = dc_for_ac(spec, cap_w, v);
    (cap_w, dc)
}

/// DC input needed for an AC output (bisection; the output is monotonic in input).
pub fn dc_for_ac(spec: &InverterSpec, ac: f64, v: Option<f64>) -> f64 {
    if ac <= 0.0 { return 0.0; }
    let hi_lim = spec.pdc_max_w.unwrap_or(spec.pdc0_w() * 3.0);
    let (mut lo, mut hi) = (0.0, hi_lim);
    if hi * spec.efficiency_v(hi, v) < ac { return hi; }
    for _ in 0..60 { let m = 0.5 * (lo + hi); if m * spec.efficiency_v(m, v) < ac { lo = m } else { hi = m } }
    hi
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Flows {
    pub pv_dc: Vec<f32>,
    pub pv_ac: Vec<f32>,
    /// PV inverter AC delivery before the export limiter, including shared hybrid battery output.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inverter_ac_gross: Vec<f32>,
    /// Inverter AC delivery net of its standby and hybrid reverse AC draw.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inverter_ac_net: Vec<f32>,
    pub clipped: Vec<f32>,
    pub load: Vec<f32>,
    pub load_served: Vec<f32>,
    pub pv_to_load: Vec<f32>,
    #[serde(default)]
    pub battery_to_load: Vec<f32>,
    #[serde(default)]
    pub grid_to_load: Vec<f32>,
    #[serde(default)]
    pub generator_to_load: Vec<f32>,
    #[serde(default)]
    pub ev_to_load: Vec<f32>,
    #[serde(default)]
    pub ev_to_grid: Vec<f32>,
    pub batt_charge: Vec<f32>,
    pub batt_charge_grid: Vec<f32>,
    pub batt_discharge: Vec<f32>,
    pub batt_to_grid: Vec<f32>,
    pub import: Vec<f32>,
    pub export: Vec<f32>,
    pub curtailed: Vec<f32>,
    pub unserved: Vec<f32>,
    #[serde(default)]
    pub generator: Vec<f32>,
    #[serde(default)]
    pub generator_charge: Vec<f32>,
    #[serde(default)]
    pub ac_cable_loss: Vec<f32>,
    #[serde(default)]
    pub routed_ac_wh: std::collections::BTreeMap<usize, Vec<f32>>,
    pub soc_pct: Vec<f32>,
    pub backup_wh: Vec<f32>,
    pub self_wh: Vec<f32>,
    pub grid_services_wh: Vec<f32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub battery_banks: Vec<BatteryBankFlow>,
    pub outage: Vec<bool>,
    /// Hourly balance residual (should be ~0), Wh.
    pub residual: Vec<f32>,
    /// Energy that entered the battery in hours of a maintenance charge (Wh); empty without maintenance charging.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub maintenance_charge: Vec<f32>,
    /// Hours in which grid import exceeded the configured peak-shaving limit, with the reason.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub peak_infeasible: Vec<PeakFlag>,
    /// Cell temperature at the end of each step, C; empty without the battery thermal node (STO-003).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub battery_temp_c: Vec<f32>,
}

/// Why peak shaving could not hold the import limit in an hour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PeakReason {
    /// The grid-services allocation is empty.
    AllocationEmpty,
    /// Battery or converter discharge power is exhausted.
    PowerLimit,
    /// A timed or maintenance operation took precedence.
    TimedOperation,
    /// Another import (for example backup recharging) exceeded the limit.
    Other,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PeakFlag {
    /// Hour index of the simulation.
    pub hour: u32,
    pub excess_wh: f32,
    pub reason: PeakReason,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct BatteryBankFlow {
    pub battery_id: String,
    pub units: u32,
    /// Physical inverter unit for a DC bank. AC groups connect to the shared bus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hybrid_unit_id: Option<String>,
    /// Energy entering the bank's conversion path, including local and grid energy.
    pub charge_wh: Vec<f32>,
    pub charge_grid_wh: Vec<f32>,
    /// Energy leaving the bank before site wiring, measured at its AC bus or hybrid DC port.
    pub discharge_wh: Vec<f32>,
    pub soc_pct: Vec<f32>,
    /// Cell temperature of the bank's thermal node (battery effects), °C; empty without it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub temp_c: Vec<f32>,
}

impl BatteryBankFlow {
    fn new(storage: &Storage, hours: usize) -> Self {
        Self {
            battery_id: storage.battery_id.clone(), units: storage.units,
            hybrid_unit_id: match &storage.coupling {
                Coupling::DcHybrid { unit_id } => Some(unit_id.clone()),
                _ => None,
            },
            charge_wh: Vec::with_capacity(hours), charge_grid_wh: Vec::with_capacity(hours),
            discharge_wh: Vec::with_capacity(hours), soc_pct: Vec::with_capacity(hours), temp_c: vec![],
        }
    }

    fn record(&mut self, charge: f64, grid_charge: f64, discharge: f64, soc: f64) {
        self.charge_wh.push(charge as f32);
        self.charge_grid_wh.push(grid_charge as f32);
        self.discharge_wh.push(discharge as f32);
        self.soc_pct.push(soc as f32);
    }

    /// Record the bank's state at the end of a step (energy meter plus thermal node).
    fn record_state(&mut self, charge: f64, grid_charge: f64, discharge: f64, state: &Batt<'_>) {
        self.record(charge, grid_charge, discharge, 100.0 * state.soc());
        if let Some((_, t)) = state.thermal() { self.temp_c.push(t as f32); }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Balance {
    pub pv_dc_kwh: f64,
    /// PV energy delivered to the AC bus (for a DC-coupled battery, excluding PV that charged it).
    pub pv_ac_kwh: f64,
    /// PV energy that entered the battery on the DC side (DC coupling).
    #[serde(default)]
    pub pv_to_battery_dc_kwh: f64,
    /// Usable PV generation: AC to the bus plus DC-side battery charging.
    #[serde(default)]
    pub pv_generation_kwh: f64,
    pub clipped_kwh: f64,
    /// DC power below the inverter start threshold, booked separately from clipping (opt-in, ELEC-007).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub inverter_threshold_kwh: f64,
    pub curtailed_kwh: f64,
    pub inverter_loss_kwh: f64,
    pub ac_wiring_loss_kwh: f64,
    pub standby_kwh: f64,
    pub load_kwh: f64,
    pub load_served_kwh: f64,
    pub pv_to_load_kwh: f64,
    #[serde(default)]
    pub battery_to_load_kwh: f64,
    #[serde(default)]
    pub grid_to_load_kwh: f64,
    #[serde(default)]
    pub generator_to_load_kwh: f64,
    #[serde(default)]
    pub ev_to_load_kwh: f64,
    #[serde(default)]
    pub ev_to_grid_kwh: f64,
    pub batt_charge_kwh: f64,
    pub batt_charge_grid_kwh: f64,
    pub batt_discharge_kwh: f64,
    pub batt_to_grid_kwh: f64,
    pub batt_conversion_loss_kwh: f64,
    pub self_discharge_kwh: f64,
    pub stored_delta_kwh: f64,
    pub import_kwh: f64,
    pub export_kwh: f64,
    pub unserved_kwh: f64,
    /// Backup generator energy during outages and fuel used (source fuel unit).
    #[serde(default)]
    pub generator_kwh: f64,
    #[serde(default)]
    pub generator_fuel: f64,
    #[serde(default)]
    pub generator_starts: u32,
    #[serde(default)]
    pub generator_hours: u32,
    #[serde(default)]
    pub generator_charge_kwh: f64,
    pub shed_noncritical_kwh: f64,
    pub outage_hours: u32,
    /// Share of PV AC energy used on site (directly or via the battery).
    pub self_consumption_rate: f64,
    /// Share of requested customer load supplied with no immediate grid import.
    /// Battery discharge is classified at use and can include previously grid-charged energy.
    pub autarky: f64,
    pub battery_full_cycles: f64,
    /// Remaining capacity after this year's throughput, % (detailed model).
    pub battery_capacity_after_pct: f64,
    pub max_abs_residual_wh: f64,
    /// Energy that entered the battery during maintenance charges (PV and grid), kWh.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub maintenance_charge_kwh: f64,
    /// Share of it that came from the grid, kWh.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub maintenance_charge_grid_kwh: f64,
    #[serde(default, skip_serializing_if = "is_zero_count")]
    pub maintenance_cycles: u32,
    /// Hours with grid import above the peak-shaving limit (see `Flows::peak_infeasible`).
    #[serde(default, skip_serializing_if = "is_zero_count")]
    pub peak_infeasible_hours: u32,
    /// Transformer load (copper) loss, kWh. Its no-load loss is counted in `standby_kwh`.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub transformer_loss_kwh: f64,
    /// Transformer no-load loss, kWh (already part of `standby_kwh`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub transformer_no_load_kwh: f64,
    /// Monitoring, tracker and grid-forming idle consumption, kWh (already part of `standby_kwh`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub system_consumption_kwh: f64,
    /// Critical load lost to the transfer time at the start of outages, kWh (part of `unserved_kwh`).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub transfer_unserved_kwh: f64,
    /// PV DC energy lost because no grid-forming device supplied an outage, kWh.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub pv_blocked_outage_kwh: f64,
    /// Calendar capacity fade of the year, % of nominal (battery effects, STO-003).
    #[serde(default, skip_serializing_if = "is_zero")]
    pub battery_calendar_fade_pct: f64,
    /// Mean, lowest and highest cell temperature of the year, C (battery thermal node).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_temp_mean_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_temp_min_c: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_temp_max_c: Option<f64>,
}

fn is_zero(v: &f64) -> bool { *v == 0.0 }

/// DC power an inverter does not convert because it is below the start threshold (W).
fn below_threshold(spec: &InverterSpec, pdc: f64) -> f64 {
    if pdc > 0.0 && spec.start_power_w.is_some_and(|s| pdc < s) { pdc } else { 0.0 }
}
fn is_zero_count(v: &u32) -> bool { *v == 0 }

/// Stored energy above the hardware floor, split into allocations.
struct Accounts { cap: [f64; 3], e: [f64; 3] }
const IDX: fn(EnergyUse) -> usize = |u| match u { EnergyUse::Backup => 0, EnergyUse::SelfConsumption => 1, EnergyUse::GridServices => 2 };

impl Accounts {
    fn total(&self) -> f64 { self.e.iter().sum() }
    fn charge(&mut self, mut wh: f64, order: &[EnergyUse]) -> f64 {
        let start = wh;
        for &u in order { let i = IDX(u); let take = (self.cap[i] - self.e[i]).max(0.0).min(wh); self.e[i] += take; wh -= take; }
        start - wh
    }
    fn charge_one(&mut self, wh: f64, u: EnergyUse) -> f64 { self.charge(wh, &[u]) }
    fn available(&self, uses: &[EnergyUse]) -> f64 { uses.iter().map(|&u| self.e[IDX(u)]).sum() }
    fn discharge(&mut self, mut wh: f64, uses: &[EnergyUse]) -> f64 {
        let start = wh;
        for &u in uses { let i = IDX(u); let take = self.e[i].min(wh); self.e[i] -= take; wh -= take; }
        start - wh
    }
}

const NORMAL: [EnergyUse; 1] = [EnergyUse::SelfConsumption];
const SERVICES: [EnergyUse; 1] = [EnergyUse::GridServices];
const OUTAGE: [EnergyUse; 3] = [EnergyUse::SelfConsumption, EnergyUse::GridServices, EnergyUse::Backup];

struct Batt<'a> {
    /// Pack resistance (Ω) and voltage (V) for ohmic losses in the detailed model.
    r_pack: f64,
    v_pack: f64,
    st: &'a Storage,
    spec: &'a BatterySpec,
    acc: Accounts,
    e_cap: f64,
    floor: f64,
    eta_cell: f64,
    p_ch: f64,
    p_dis: f64,
    backup_recharging: bool,
    throughput: f64,
    /// Discharge throughput weighted by the temperature's cycle ageing factor (equals `throughput` without it).
    aged_throughput: f64,
    /// Optional cell-level model (lead-acid KiBaM or Peukert, equivalent circuit); `None` keeps the energy bucket.
    cell: Option<crate::cellstate::CellState>,
    /// Optional temperature, calendar-ageing and RC options (STO-003).
    fx: Option<Fx>,
    /// Resistance multiplier of the temperature model (1 without it).
    r_scale: f64,
}

/// State of the optional battery effects.
struct Fx {
    cfg: solarcraft_model::cellmodel::BatteryEffects,
    t_c: f64,
    started: bool,
    t_sum: f64, t_min: f64, t_max: f64, steps: u32,
    calendar_fade_pct: f64,
}

impl<'a> Batt<'a> {
    fn new(st: &'a Storage, spec: &'a BatterySpec) -> Self {
        let units = f64::from(st.units.max(1));
        let e_cap = spec.capacity_kwh * 1000.0 * units;
        let floor = e_cap * st.soc_min_pct / 100.0;
        let usable = e_cap * (st.soc_max_pct - st.soc_min_pct) / 100.0;
        let cap = [usable * st.backup_reserve_pct / 100.0, usable * st.self_consumption_pct() / 100.0, usable * st.grid_services_pct / 100.0];
        let mut acc = Accounts { cap, e: [0.0; 3] };
        let init = (e_cap * st.initial_soc_pct / 100.0 - floor).clamp(0.0, usable);
        acc.charge(init, &st.charge_priority);
        let r_pack = spec.cells.as_ref().map_or(0.0, |c| c.pack_resistance()) / units;
        let v_pack = spec.cells.as_ref().map_or(spec.nominal_voltage_v, |c| c.pack_voltage()).max(1.0);
        let cell = spec.cell_model.as_ref().map(|model| crate::cellstate::CellState::new(model, spec, e_cap, floor + acc.total()));
        let eta_cell = match &spec.cell_model {
            Some(solarcraft_model::cellmodel::CellModel::Ecm(e)) => e.coulombic_efficiency,
            Some(solarcraft_model::cellmodel::CellModel::LeadAcid(l)) => l.discharge_efficiency,
            None => spec.roundtrip_efficiency.sqrt(),
        };
        let effects = st.strategy.effects.clone().filter(|e| e.thermal.is_some() || e.calendar.is_some() || e.rc.is_some());
        let cell = match (cell, effects.as_ref().and_then(|e| e.rc.as_ref())) { (Some(c), Some(rc)) => Some(c.with_rc(rc)), (c, _) => c };
        Self { r_pack, v_pack, st, spec, acc, e_cap, floor, eta_cell,
            p_ch: spec.p_charge_max_kw * 1000.0 * units, p_dis: spec.p_discharge_max_kw * 1000.0 * units,
            backup_recharging: false, throughput: 0.0, aged_throughput: 0.0, cell, r_scale: 1.0,
            fx: effects.map(|cfg| Fx { t_c: cfg.thermal.as_ref().map_or(25.0, |t| t.reference_c), cfg, started: false, t_sum: 0.0, t_min: f64::INFINITY, t_max: f64::NEG_INFINITY, steps: 0, calendar_fade_pct: 0.0 }) }
    }

    fn dissipate(&mut self, fraction: f64) -> f64 {
        let stored = self.acc.total();
        if stored <= 0.0 { return 0.0; }
        let loss = ((self.floor + stored) * fraction).min(stored);
        let scale = loss / stored;
        for energy in &mut self.acc.e { *energy -= *energy * scale; }
        loss
    }

    fn timed(&self, local_hour: u32, outage: bool) -> (Option<&'a TimedBatteryOperation>, Option<&'a TimedBatteryOperation>) {
        if outage { return (None, None); }
        let second = (local_hour % 24) * 3600;
        let active = |op: &&TimedBatteryOperation| op.periods.iter().any(|[start, end]| {
            if start < end { second >= *start && second < *end } else { second >= *start || second <= *end }
        });
        let soc = self.soc() * 100.0;
        let charge = self.st.timed_charge.as_ref().filter(active).filter(|op| soc < op.target_soc_pct);
        let discharge = self.st.timed_discharge.as_ref().filter(active).filter(|op| soc > op.target_soc_pct);
        if charge.is_some() && discharge.is_some() { (None, None) } else { (charge, discharge) }
    }

    fn full_cycles(&self) -> f64 {
        let usable: f64 = self.acc.cap.iter().sum();
        if usable > 0.0 { self.throughput / usable } else { 0.0 }
    }

    fn remaining_capacity_pct(&self) -> f64 {
        if let Some(cell) = &self.cell { return cell.remaining_capacity_pct() - self.fx.as_ref().map_or(0.0, |fx| fx.calendar_fade_pct); }
        let usable: f64 = self.acc.cap.iter().sum();
        let aged_cycles = if usable > 0.0 { self.aged_throughput / usable } else { 0.0 };
        100.0 * (1.0 - 0.2 * aged_cycles / self.spec.cycle_life.max(1.0)) - self.fx.as_ref().map_or(0.0, |fx| fx.calendar_fade_pct)
    }

    fn soc(&self) -> f64 { (self.floor + self.acc.total()) / self.e_cap }
    /// Rel. position in the operating window (0..1).
    fn window_pos(&self) -> f64 { let u: f64 = self.acc.cap.iter().sum(); if u > 0.0 { self.acc.total() / u } else { 0.0 } }
    fn ch_limit(&self) -> f64 {
        let base = self.ch_limit_base();
        self.cell.as_ref().map_or(base, |cell| cell.charge_limit(self.soc(), base))
    }
    fn ch_limit_base(&self) -> f64 {
        let cold = self.thermal().map_or(1.0, |(node, t)| node.charge_factor(t));
        if self.st.model == BatteryModel::Detailed { let x = self.window_pos(); if x > 0.9 { return cold * self.p_ch * (0.2 + 0.8 * (1.0 - x) / 0.1); } }
        cold * self.p_ch
    }
    /// The thermal node and the present cell temperature, when the temperature model is on.
    fn thermal(&self) -> Option<(&solarcraft_model::cellmodel::ThermalNode, f64)> {
        self.fx.as_ref().and_then(|fx| fx.cfg.thermal.as_ref().map(|t| (t, fx.t_c)))
    }
    /// Cell-side efficiency at a power (W): round-trip share, minus I²R loss in the detailed model.
    /// Cell-side efficiency of a charge or a discharge at a power. With a cell model they depend on
    /// the direction (charge acceptance, Peukert factor, I²R loss); otherwise both equal [`Self::eta_at`].
    fn eta_ch(&self, p_w: f64) -> f64 { self.cell.as_ref().map_or_else(|| self.eta_at(p_w), |cell| cell.charge_efficiency(self.soc(), p_w)) }
    fn eta_dis(&self, p_w: f64) -> f64 { self.cell.as_ref().map_or_else(|| self.eta_at(p_w), |cell| cell.discharge_efficiency(self.soc(), p_w)) }
    /// End-of-hour update of the cell model (KiBaM wells, ageing damage).
    fn cell_step(&mut self) {
        let total = self.floor + self.acc.total();
        if let Some(cell) = self.cell.as_mut() { cell.step(total); }
    }

    /// Energy above the empty window that stays unavailable at the present cell temperature (cold capacity loss), Wh.
    fn discharge_headroom(&self) -> f64 {
        let Some(thermal) = self.fx.as_ref().and_then(|fx| fx.cfg.thermal.as_ref().map(|t| (t, fx.t_c))) else { return f64::INFINITY };
        let usable: f64 = self.acc.cap.iter().sum();
        (self.acc.total() - (1.0 - thermal.0.capacity_factor(thermal.1)) * usable).max(0.0)
    }

    /// Start the thermal node at the first ambient temperature.
    fn fx_init(&mut self, ambient_c: f64) {
        let Some(fx) = self.fx.as_mut() else { return };
        let Some(thermal) = &fx.cfg.thermal else { fx.t_c = ambient_c; return };
        fx.t_c = ambient_c + thermal.ambient_offset_k;
        fx.started = true;
        self.r_scale = thermal.resistance_factor(fx.t_c);
        if let Some(cell) = self.cell.as_mut() { cell.set_resistance_scale(self.r_scale); }
    }

    /// End-of-step update of the battery effects: thermal node, calendar fade, RC polarisation.
    /// `heat_w` is the mean loss of the step, `net_discharge_w` the mean net cell discharge power.
    fn fx_step(&mut self, ambient_c: Option<f64>, heat_w: f64, net_discharge_w: f64, step_h: f64) {
        let soc = self.soc();
        let Some(fx) = self.fx.as_mut() else { return };
        if let Some(thermal) = &fx.cfg.thermal {
            let ambient = ambient_c.unwrap_or(thermal.reference_c - thermal.ambient_offset_k) + thermal.ambient_offset_k;
            if !fx.started { fx.t_c = ambient; fx.started = true; }
            let target = ambient + thermal.r_th_k_per_kw * heat_w.max(0.0) / 1000.0;
            let a = (-step_h / thermal.tau_h).exp();
            fx.t_c = target + (fx.t_c - target) * a;
            fx.t_sum += fx.t_c; fx.t_min = fx.t_min.min(fx.t_c); fx.t_max = fx.t_max.max(fx.t_c); fx.steps += 1;
            self.r_scale = thermal.resistance_factor(fx.t_c);
            if let Some(cell) = self.cell.as_mut() { cell.set_resistance_scale(self.r_scale); }
        }
        if fx.cfg.thermal.is_none() { fx.t_c = ambient_c.unwrap_or(fx.t_c); }
        if let Some(calendar) = &fx.cfg.calendar { fx.calendar_fade_pct += calendar.fade_pct_per_hour(fx.t_c, soc) * step_h; }
        if let Some(cell) = self.cell.as_mut() { cell.step_rc(net_discharge_w, soc, step_h); }
    }
    /// End of a step for one battery group of a fleet: self-discharge, throughput and cycle ageing,
    /// cell model and the optional effects (thermal node, calendar fade, RC). Returns the self-discharge, Wh.
    fn finish_group_step(&mut self, charge_wh: f64, discharge_wh: f64, loss_wh: f64, ambient_c: Option<f64>, step_h: f64) -> f64 {
        let sd = self.dissipate(self.spec.self_discharge_pct_per_month / 100.0 / 730.0);
        self.throughput += discharge_wh;
        let ageing = self.thermal().map_or(1.0, |(node, t)| node.cycle_ageing_factor(t));
        self.aged_throughput += discharge_wh * ageing;
        if let Some(cell) = self.cell.as_mut() { cell.set_ageing_scale(ageing); }
        self.cell_step();
        if self.fx.is_some() { self.fx_step(ambient_c, loss_wh + sd, discharge_wh - charge_wh, step_h); }
        sd
    }

    fn eta_at(&self, p_w: f64) -> f64 {
        if self.st.model == BatteryModel::Detailed && self.r_pack > 0.0 { (self.eta_cell * (1.0 - p_w.abs() * self.r_pack * self.r_scale / (self.v_pack * self.v_pack))).max(0.5) } else { self.eta_cell }
    }
    fn dis_limit(&self) -> f64 {
        let base = self.dis_limit_base();
        self.cell.as_ref().map_or(base, |cell| cell.discharge_limit(self.soc(), base))
    }
    fn dis_limit_base(&self) -> f64 {
        if self.st.model == BatteryModel::Detailed { let x = self.window_pos(); if x < 0.1 { return self.p_dis * (0.2 + 0.8 * x / 0.1); } }
        self.p_dis
    }
}

/// Remaining transfer for the current step, measured at the converter and at the cells.
#[derive(Clone, Copy)]
struct TransferBudget {
    terminal: f64,
    cells: f64,
}

impl TransferBudget {
    fn used(&mut self, terminal: f64, cells: f64) {
        self.terminal = (self.terminal - terminal).max(0.0);
        self.cells = (self.cells - cells).max(0.0);
    }
}

pub struct EnergyResult { pub flows: Flows, pub balance: Balance }

/// `load_w[k]`: consumption in hour k (UTC index); `local_hour[k]`: local hour of year (0..8759).
pub fn dispatch(p: &Project, units: &[UnitInput], load_w: &[f64], local_hour: &[u32], f_ac: f64) -> Result<EnergyResult, String> {
    dispatch_with_delivery(p, units, load_w, local_hour, Delivery { fixed_pct: 100.0 * (1.0 - f_ac), hourly_pct: None, availability: 1.0 })
}

pub fn dispatch_with_delivery(p: &Project, units: &[UnitInput], load_w: &[f64], local_hour: &[u32], ac: Delivery) -> Result<EnergyResult, String> {
    let routed = if p.hourly_cables.routed.is_empty() { Routed::default() } else { Routed::new(p, &solarcraft_model::derive::electrical(p))? };
    dispatch_bus(p, units, load_w, local_hour, ac, VehiclePower::default(), &routed)
}

/// As [`dispatch`], with the ambient air temperature per hour (C) for the battery thermal node (STO-003).
pub fn dispatch_with_ambient(p: &Project, units: &[UnitInput], load_w: &[f64], local_hour: &[u32], f_ac: f64, ambient_c: &[f32]) -> Result<EnergyResult, String> {
    let ac = Delivery { fixed_pct: 100.0 * (1.0 - f_ac), hourly_pct: None, availability: 1.0 };
    let routed = if p.hourly_cables.routed.is_empty() { Routed::default() } else { Routed::new(p, &solarcraft_model::derive::electrical(p))? };
    dispatch_bus(p, units, load_w, local_hour, ac, VehiclePower { ambient_c, ..Default::default() }, &routed)
}

/// As [`dispatch`], with the hourly prices that optimised dispatch needs.
pub fn dispatch_priced(p: &Project, units: &[UnitInput], load_w: &[f64], local_hour: &[u32], f_ac: f64, prices: &DispatchPrices) -> Result<EnergyResult, String> {
    let ac = Delivery { fixed_pct: 100.0 * (1.0 - f_ac), hourly_pct: None, availability: 1.0 };
    let routed = if p.hourly_cables.routed.is_empty() { Routed::default() } else { Routed::new(p, &solarcraft_model::derive::electrical(p))? };
    dispatch_bus(p, units, load_w, local_hour, ac, VehiclePower { prices: Some(prices), ..Default::default() }, &routed)
}

#[derive(Default)]
pub(crate) struct VehiclePower<'a> {
    pub site: &'a [f32], pub grid: &'a [f32], pub prices: Option<&'a DispatchPrices>,
    /// Ambient air temperature per step, C (battery thermal node); empty: the node's reference temperature.
    pub ambient_c: &'a [f32],
    /// Real duration of one step in hours (0 means 1). The sub-hourly ledger runs the same code with
    /// every quantity expressed per step and passes the step length here for the time-dependent models.
    pub step_h: f64,
}

/// Maintenance-charge cycle state.
#[derive(Default)]
struct Maintenance { phase: u8, hold_left: u32, last_day: i64 }
/// A maintenance charge counts as complete within this SOC distance of its target (self-discharge keeps topping up otherwise).
const FULL_TOLERANCE_PCT: f64 = 0.25;

pub(crate) fn dispatch_bus(p: &Project, units: &[UnitInput], load_w: &[f64], local_hour: &[u32], ac: Delivery, ev: VehiclePower, routed: &Routed) -> Result<EnergyResult, String> {
    let n = local_hour.len();
    let islanded = p.workflow.system.islanded();
    // PV that cannot operate in an outage without a grid-forming device (STO-008).
    let blocked = crate::sysext::block_pv_in_outage(p, units, local_hour);
    let units: &[UnitInput] = blocked.as_ref().map_or(units, |b| b.units.as_slice());
    let extras = &p.plant_extras;
    let island_extras = p.island_plan.as_ref().and_then(|plan| plan.extras.as_ref());
    let transformer = extras.transformer.as_ref().filter(|_| !islanded);
    let system_load = extras.consumption.as_ref().map(|c| crate::sysext::consumption_parts(p, c));
    let transfer_s = extras.backup.as_ref().map_or(0.0, |b| b.transfer_time_s);
    let charger = p.storage.as_ref().and_then(|s| s.strategy.charge_controller.as_ref())
        .filter(|_| p.additional_storage.is_empty());
    let charger_unit = charger.and_then(|c| units.iter().position(|u| u.id == c.unit_id));
    // Further charge controllers and the shared DC bus converter (STO-001).
    let extra_chargers: Vec<(&solarcraft_model::sysext::ChargeController, usize)> = charger.map_or_else(Vec::new, |_| {
        p.storage.as_ref().map_or_else(Vec::new, |s| s.strategy.extra_charge_controllers.iter()
            .filter_map(|c| units.iter().position(|u| u.id == c.unit_id).map(|i| (c, i))).collect())
    });
    let dc_bus = charger.and_then(|_| p.storage.as_ref().and_then(|s| s.strategy.dc_bus.as_ref()));
    let step_h = if ev.step_h > 0.0 { ev.step_h } else { 1.0 };
    let ev_ambient = ev.ambient_c;
    let threshold_booking = extras.inverter_threshold_loss;
    let full_feed_in = p.grid.feed_in == FeedIn::Full;
    let grid_limit = p.grid.export_limit_kw.map(|k| k * 1000.0);
    let crit = p.loads.critical_fraction;

    // Storage setup.
    let mut hybrid_unit: Option<usize> = None;
    let mut batinv: Option<&BatteryInverterSpec> = None;
    let mut port: Option<&solarcraft_model::equipment::BatteryPort> = None;
    let (mut port_ch, mut port_dis) = (f64::INFINITY, f64::INFINITY);
    let mut ac_fleet = AcFleet::new(p, n)?;
    // Charge controllers of individual AC battery groups (several groups): (group, inverter unit).
    let group_chargers: Vec<(usize, usize)> = ac_fleet.as_ref().map_or_else(Vec::new, |fleet| fleet.chargers().into_iter()
        .filter_map(|(group, cc)| units.iter().position(|u| u.id == cc.unit_id).map(|i| (group, i))).collect());
    let mut dc_fleet = DcFleet::new(p, units, n)?;
    let dc_bank = p.storage_banks().enumerate().find(|(_, bank)| matches!(bank.coupling, Coupling::DcHybrid { .. }));
    let single = if dc_fleet.is_some() { None }
        else if ac_fleet.is_some() { dc_bank.map(|(_, bank)| bank) }
        else { p.storage.as_ref() };
    let mut hybrid_meter = dc_bank.filter(|_| ac_fleet.is_some() && dc_fleet.is_none())
        .map(|(index, bank)| (index, BatteryBankFlow::new(bank, n)));
    let integrated_converter = single
        .filter(|s| matches!(s.coupling, Coupling::Integrated))
        .and_then(|s| p.library.battery(&s.battery_id))
        .and_then(|battery| battery.converter.as_ref());
    let copies = single.map_or(1.0, |s| f64::from(s.units.max(1)));
    let integrated: Option<BatteryInverterSpec> = integrated_converter.map(|c| BatteryInverterSpec {
        id: String::new(), manufacturer: String::new(), model: String::new(),
        provenance: solarcraft_model::equipment::Provenance::Generic,
        p_ac_max_w: c.p_rated_w * copies, efficiency_curve: c.efficiency_curve.clone(), standby_w: c.standby_w * copies, datasheet_ref: String::new(), catalog_ref: None, battery_v_min: None, battery_v_max: None, battery_i_max: None, grid_forming: None });
    let (mut ac_charge_limit, mut ac_discharge_limit) = (f64::INFINITY, f64::INFINITY);
    let mut batt = match single {
        None => None,
        Some(st) => {
            let spec = p.library.battery(&st.battery_id).ok_or("battery missing")?;
            match &st.coupling {
                Coupling::DcHybrid { unit_id } => {
                    let i = units.iter().position(|u| u.id == unit_id).ok_or("hybrid inverter unit missing")?;
                    let bp = units[i].spec.battery_port.as_ref().ok_or("inverter has no battery port")?;
                    hybrid_unit = Some(i); port = Some(bp); port_ch = bp.p_charge_max_w; port_dis = bp.p_discharge_max_w;
                }
                Coupling::AcCoupled { battery_inverter_id } => {
                    let inverter = p.library.battery_inverter(battery_inverter_id).ok_or("battery inverter missing")?;
                    batinv = Some(inverter);
                    ac_charge_limit = inverter.p_ac_max_w;
                    ac_discharge_limit = inverter.p_ac_max_w;
                }
                Coupling::Integrated => {
                    let converter = integrated_converter.ok_or("integrated converter missing")?;
                    ac_charge_limit = converter.p_charge_max_w * copies;
                    ac_discharge_limit = converter.p_discharge_max_w * copies;
                }
            }
            if batinv.is_none() { batinv = integrated.as_ref(); }
            Some(Batt::new(st, spec))
        }
    };
    if let Some(first) = ev_ambient.first().map(|t| f64::from(*t)) {
        if let Some(bt) = batt.as_mut() { bt.fx_init(first); }
        if let Some(fleet) = ac_fleet.as_mut() { fleet.fx_init(first); }
        if let Some(fleet) = dc_fleet.as_mut() { fleet.fx_init(first); }
    }
    let outage_set: std::collections::HashSet<u32> = p.storage_banks().flat_map(|s| &s.outages)
        .flat_map(|outage| (0..outage.hours.min(8760)).map(|h| (outage.start_hour % 8760 + h) % 8760)).collect();
    // DC/DC stage of a hybrid inverter's battery port: part-load curve in the detailed model.
    let port_eta = |w: f64, model: BatteryModel| -> f64 { port.map_or(1.0, |p| if model == BatteryModel::Detailed { p.efficiency(w).max(0.5) } else { p.dc_dc_efficiency }) };
    let bi_eta = |w: f64, model: BatteryModel| -> f64 { batinv.map_or(1.0, |b| if model == BatteryModel::Detailed { b.efficiency(w).max(0.5) } else { b.efficiency(b.p_ac_max_w * 0.5) }) };

    let ac_modes: Vec<_> = units.iter().map(|u| routed.ac_delivery(ac, u.id, u.spec.pac_max_w)).collect();
    let ac_hybrid = hybrid_unit.map_or(ac, |i| ac_modes[i]);
    let ac_links: Vec<_> = units.iter().map(|u| routed.ac.get(u.id)).collect();
    let hybrid_input: Vec<_> = (0..units.len()).map(|i| Some(i) == hybrid_unit || Some(i) == charger_unit
        || group_chargers.iter().any(|(_, unit)| *unit == i)
        || extra_chargers.iter().any(|(_, unit)| *unit == i)
        || dc_fleet.as_ref().is_some_and(|fleet| fleet.binds(i))).collect();
    let mut f = Flows::default();
    let push = |v: &mut Vec<f32>, x: f64| v.push(x as f32);
    let mut b = Balance::default();
    let generator = p.storage.as_ref().and_then(|s| s.generator_id.as_ref()).and_then(|id| p.library.generator(id));
    let self_dis_per_h = batt.as_ref().map_or(0.0, |bt| bt.spec.self_discharge_pct_per_month / 100.0 / 730.0) * step_h;

    let control = p.island_plan.as_ref().filter(|_| islanded && generator.is_some());
    let mut on = false;
    let mut hold = 0u32;
    let mut charge_latched = false;
    let mut pv_curtailed_kwh = 0.0;
    const SOC_MARGIN: f64 = 1e-9;
    // Charge strategies of the single battery (delayed, maintenance, optimised).
    let strategy = batt.as_ref().map(|bt| &bt.st.strategy);
    let delayed = strategy.and_then(|s| s.delayed_charge.as_ref());
    let maintenance = strategy.and_then(|s| s.maintenance.as_ref());
    let mut maint = Maintenance::default();
    let peak_limit_w = batt.as_ref().and_then(|bt| match bt.st.grid_service { GridService::PeakShaving { import_limit_kw } => Some(import_limit_kw * 1000.0), _ => None });
    let mut planner = match (strategy.and_then(|s| s.optimized.as_ref()).filter(|_| !islanded && !full_feed_in), batt.as_ref()) {
        (Some(cfg), Some(bt)) => {
            let prices = ev.prices.ok_or("Optimised dispatch needs hourly prices (use the simulation entry points or dispatch_priced).")?;
            let conv = if batinv.is_some() { bi_eta(batinv.map_or(0.0, |b| b.p_ac_max_w) * 0.5, bt.st.model) }
                else { let w = port_ch.min(bt.p_ch) * 0.5; port_eta(w, bt.st.model) * hybrid_unit.map_or(1.0, |i| units[i].spec.efficiency(w)) }.max(0.05);
            let net: Vec<f64> = (0..n).map(|k| {
                let mut pv = f64::from(ev.site.get(k).copied().unwrap_or(0.0));
                let mut idle = batinv.map_or(0.0, |b| b.standby_w);
                for (i, u) in units.iter().enumerate() {
                    let (out, _) = u.ac(u.dc_w[k].max(0.0), k);
                    pv += ac_modes[i].delivered(out, u.spec.pac_max_w);
                    if u.dc_w[k] <= 0.0 && !hybrid_input[i] { idle += u.spec.night_w; }
                }
                pv - load_w.get(k).copied().unwrap_or(0.0) - idle
            }).collect();
            let lim = Limits { window_wh: bt.acc.cap[1], eta_c: conv * bt.eta_cell, eta_d: conv * bt.eta_cell,
                p_charge: port_ch.min(ac_charge_limit).min(bt.p_ch / conv), p_discharge: port_dis.min(ac_discharge_limit).min(bt.p_dis * conv), export_limit: grid_limit };
            (lim.window_wh > 0.0 && lim.p_charge > 0.0).then(|| Planner::new(cfg, prices, net, lim))
        }
        _ => None,
    };
    for k in 0..n {
        if let (Some(plan), Some(bt)) = (control.filter(|p| p.charge_battery), batt.as_ref()) {
            let soc = bt.soc() * 100.0;
            if soc <= plan.start_soc_pct + SOC_MARGIN { charge_latched = true; }
            if soc >= plan.stop_soc_pct - SOC_MARGIN { charge_latched = false; }
        }
        let lh = local_hour[k];
        let outage = islanded || outage_set.contains(&lh);
        let vehicle_export = if outage || full_feed_in { 0.0 } else { f64::from(ev.grid.get(k).copied().unwrap_or(0.0)) };
        let export_limit = grid_limit.map(|limit| (limit - vehicle_export).max(0.0));
        let load = load_w.get(k).copied().unwrap_or(0.0);
        let served_target_full = if outage && !islanded { load * crit } else { load };
        // The backup supply needs `transfer_s` to take over: the critical load of that part of the first outage hour is lost.
        let transfer_loss = if outage && !islanded && transfer_s > 0.0 && !outage_set.contains(&((lh + 8759) % 8760)) {
            served_target_full * (transfer_s / 3600.0).min(1.0)
        } else { 0.0 };
        let served_target = served_target_full - transfer_loss;
        // Inverter standby when a unit has no DC input.
        let other_inverter_idle: f64 = units.iter().enumerate()
            .filter(|(i, u)| u.dc_w[k] <= 0.0 && !hybrid_input[*i]).map(|(_, u)| u.spec.night_w).sum();
        let mut standby = other_inverter_idle + ac_fleet.as_ref().map_or(0.0, AcFleet::standby);
        if let Some(bi) = batinv { standby += bi.standby_w; }
        // Complete system self-consumption: monitoring, tracker motors, grid-forming idle (ELEC-012, SIM-016).
        let mut sys_load = 0.0;
        if let Some((constant, tracker)) = system_load { sys_load += constant + if units.iter().any(|u| u.dc_w[k] > 0.0) { tracker } else { 0.0 }; }
        if let (true, Some(ex), true) = (islanded, island_extras, batinv.is_some()) { sys_load += ex.forming_idle_w; }
        standby += sys_load;
        let pv_dc: f64 = units.iter().map(|u| u.dc_w[k].max(0.0)).sum();
        let e_before = batt.as_ref().map_or(0.0, |x| x.acc.total()) + ac_fleet.as_ref().map_or(0.0, AcFleet::stored)
            + dc_fleet.as_ref().map_or(0.0, DcFleet::stored);
        let (mut inv_loss, mut clipped, mut ac_bus_loss, mut ac_cable_loss, mut hy_ac) = (0.0, 0.0, 0.0, 0.0, 0.0);
        let mut threshold = 0.0;
        let (mut ch_in, mut ch_grid, mut dis_out, mut to_grid, mut conv_loss) = (0.0, 0.0, 0.0, 0.0, 0.0);
        let mut pv_dc_to_batt = 0.0;
        let mut hybrid_dc_used = 0.0;
        let (mut charge, mut discharge) = batt.as_ref().map_or(
            (TransferBudget { terminal: 0.0, cells: 0.0 }, TransferBudget { terminal: 0.0, cells: 0.0 }),
            |battery| {
                let current_limit = batinv.and_then(|inv| inv.battery_i_max)
                    .map_or(f64::INFINITY, |amps| amps * battery.v_pack);
                (
                    TransferBudget {
                        terminal: port_ch.min(ac_charge_limit),
                        cells: (battery.ch_limit() * battery.eta_cell).min(current_limit),
                    },
                    TransferBudget {
                        terminal: port_dis.min(ac_discharge_limit),
                        cells: (battery.dis_limit() / battery.eta_cell).min(current_limit).min(battery.discharge_headroom()),
                    },
                )
            },
        );
        // PV*SOL samples each saved period at the start of the local hour.
        // When both requests are active its controller keeps ordinary dispatch.
        let (user_ch, user_dis) = batt.as_ref().map_or((None, None), |bt| bt.timed(lh, outage));
        // Strategy overrides reuse the timed-operation paths: a charge or discharge power and a target.
        let (mut synth_ch, mut synth_dis): (Option<TimedBatteryOperation>, Option<TimedBatteryOperation>) = (None, None);
        let (mut maint_hour, mut pv_only) = (false, false);
        if let (Some(m), Some(bt), false) = (maintenance, batt.as_ref(), outage) {
            let soc = bt.soc() * 100.0;
            let target = if m.kind == MaintenanceKind::Boost { m.target_soc_pct } else { bt.st.soc_max_pct };
            let day = i64::from(lh / 24);
            if maint.phase == 0 {
                // A full charge reached in normal operation also counts as a maintenance charge.
                if m.kind != MaintenanceKind::Equalize && soc >= target - FULL_TOLERANCE_PCT { maint.last_day = day; }
                if lh % 24 == m.start_hour && day - maint.last_day >= i64::from(m.interval_days) { maint.phase = 1; }
            }
            if maint.phase == 1 && soc >= target - FULL_TOLERANCE_PCT {
                if m.kind == MaintenanceKind::Equalize && m.hold_hours > 0 { maint.phase = 2; maint.hold_left = m.hold_hours; }
                else { maint.phase = 0; maint.last_day = day; b.maintenance_cycles += 1; }
            }
            if maint.phase > 0 {
                let power_kw = if maint.phase == 1 { m.power_kw } else { 0.0 };
                synth_ch = Some(TimedBatteryOperation { target_soc_pct: target, power_kw, periods: vec![] });
                maint_hour = true;
                pv_only = !m.allow_grid;
                if maint.phase == 2 {
                    maint.hold_left -= 1;
                    if maint.hold_left == 0 { maint.phase = 0; maint.last_day = day; b.maintenance_cycles += 1; }
                }
            }
        }
        let mut plan_hour = false;
        if let (false, true, true, false, Some(pl), Some(bt)) = (maint_hour, user_ch.is_none(), user_dis.is_none(), outage, planner.as_mut(), batt.as_ref()) {
            if k % 24 == 0 || !pl.covers(k) { pl.replan(k); }
            let x = pl.setpoint(k, bt.acc.e[1]);
            let st = bt.st;
            plan_hour = true;
            if x < -1e-6 { synth_dis = Some(TimedBatteryOperation { target_soc_pct: st.soc_min_pct, power_kw: -x / 1000.0, periods: vec![] }); }
            else { synth_ch = Some(TimedBatteryOperation { target_soc_pct: st.soc_max_pct, power_kw: x.max(0.0) / 1000.0, periods: vec![] }); }
        }
        let (timed_ch, timed_dis) = if maint_hour { (synth_ch.as_ref(), None) } else if plan_hour { (synth_ch.as_ref(), synth_dis.as_ref()) } else { (user_ch, user_dis) };
        let delay_w = delayed.filter(|d| !outage && timed_ch.is_none() && timed_dis.is_none() && lh % 24 < d.fallback_hour)
            .map_or(0.0, |d| d.threshold_w(grid_limit));
        if let (Some(t), Some(bt)) = (timed_ch, batt.as_ref()) {
            charge.terminal = charge.terminal.min(t.power_kw * 1000.0);
            charge.cells = charge.cells.min(((t.target_soc_pct / 100.0 - bt.soc()) * bt.e_cap).max(0.0));
        }
        if let (Some(t), Some(bt)) = (timed_dis, batt.as_ref()) {
            discharge.terminal = discharge.terminal.min(t.power_kw * 1000.0);
            discharge.cells = discharge.cells.min(((bt.soc() - t.target_soc_pct / 100.0) * bt.e_cap).max(0.0));
        }
        // Non-hybrid units.
        let mut ac_other = 0.0;
        for (i, u) in units.iter().enumerate() {
            if hybrid_input[i] { continue; }
            let (output, dc_used) = u.ac(u.dc_w[k].max(0.0), k);
            let ac = ac_modes[i];
            let delivered = ac.delivered(output, u.spec.pac_max_w);
            clipped += u.dc_w[k].max(0.0) - dc_used;
            if threshold_booking { threshold += below_threshold(u.spec, u.dc_w[k]); }
            inv_loss += dc_used - output;
            ac_bus_loss += output - delivered;
            ac_cable_loss += output - ac.after_wire(output, u.spec.pac_max_w);
            ac_other += delivered;
            if let Some(links) = ac_links[i] { record_ac(&mut f, links, output - ac.after_wire(output, u.spec.pac_max_w)); }
        }
        // PV-generator coupling: the charge controller feeds the battery straight from its PV input (STO-001).
        if let (Some(cc), Some(ci), Some(bt)) = (charger, charger_unit, batt.as_mut()) {
            if !extra_chargers.is_empty() || dc_bus.is_some() {
                // Several controllers, optionally behind one shared DC bus converter.
                let mut list = vec![(cc, ci)];
                list.extend(extra_chargers.iter().copied());
                let rows: Vec<(f64, f64, f64)> = list.iter().map(|&(c, i)| {
                    let pv_h = units[i].dc_w[k].max(0.0);
                    let limit = c.max_current_a * c.battery_voltage_v.unwrap_or(bt.v_pack);
                    let terminal = pv_h.min(limit / c.efficiency);
                    (pv_h, terminal, terminal * c.efficiency)
                }).collect();
                let on_bus: f64 = rows.iter().map(|r| r.2).sum();
                let (bus_scale, bus_eta) = dc_bus.map_or((1.0, 1.0), |bus| {
                    let cap = bus.max_power_kw * 1000.0;
                    (if on_bus > cap && on_bus > 0.0 { cap / on_bus } else { 1.0 }, bus.efficiency)
                });
                let battery_in = on_bus * bus_scale * bus_eta;
                let wanted = (battery_in * bt.eta_ch(battery_in)).min(charge.cells);
                let got = bt.acc.charge(wanted, &bt.st.charge_priority);
                let full = battery_in * bt.eta_ch(battery_in);
                let share = if full > 0.0 { got / full } else { 0.0 };
                let used = rows.iter().map(|r| r.1).sum::<f64>() * bus_scale * share;
                charge.cells = (charge.cells - got).max(0.0);
                ch_in += used; conv_loss += used - got; pv_dc_to_batt += used;
                clipped += rows.iter().map(|r| r.0).sum::<f64>() - used;
            } else {
            let pv_h = units[ci].dc_w[k].max(0.0);
            let limit = cc.max_current_a * cc.battery_voltage_v.unwrap_or(bt.v_pack);
            let terminal = pv_h.min(limit / cc.efficiency);
            let eta = cc.efficiency * bt.eta_ch(terminal * cc.efficiency);
            let got = bt.acc.charge((terminal * eta).min(charge.cells), &bt.st.charge_priority);
            let used = if eta > 0.0 { got / eta } else { 0.0 };
            charge.cells = (charge.cells - got).max(0.0);
            ch_in += used; conv_loss += used - got; pv_dc_to_batt += used;
            clipped += pv_h - used;
            }
        }
        // Charge controllers of individual battery groups; booked after the hybrid exchange below.
        let mut group_controller_in = 0.0;
        if let Some(fleet) = ac_fleet.as_mut() {
            for &(group, unit) in &group_chargers {
                let pv_h = units[unit].dc_w[k].max(0.0);
                let (used, got) = fleet.controller_charge(group, pv_h, lh, outage);
                group_controller_in += used; conv_loss += used - got; pv_dc_to_batt += used;
                clipped += pv_h - used;
            }
        }
        // Demand the PV/battery side must meet on the AC bus.
        let demand = if full_feed_in && !outage { standby } else { served_target + standby };
        let vehicle_ac = f64::from(ev.site.get(k).copied().unwrap_or(0.0));
        let mut supply = ac_other + vehicle_ac;
        let mut pv_ac_h = ac_other;

        if let (Some(hi), Some(bt)) = (hybrid_unit, batt.as_mut()) {
            // ---- DC-coupled battery on the hybrid inverter's port.
            let u = &units[hi];
            let ac = ac_hybrid;
            let pv_h = u.dc_w[k].max(0.0);
            let target_inv = ac.upstream((demand - ac_other - vehicle_ac).max(0.0), u.spec.pac_max_w);
            let (ac_pv, _) = u.ac(pv_h, k);
            let mut dc_in = pv_h;
            let mut pv_to_batt_dc = 0.0;
            if ac_pv >= target_inv - 1e-9 && timed_dis.is_none() {
                let dc_target = dc_for_ac(u.spec, target_inv, u.v(k)).min(pv_h);
                let surplus_dc = (pv_h - dc_target - delay_w).max(0.0);
                let terminal = surplus_dc.min(charge.terminal);
                let eta = port_eta(terminal, bt.st.model) * bt.eta_ch(terminal);
                let want_cell = (terminal * eta).min(charge.cells);
                let got = bt.acc.charge(want_cell, &bt.st.charge_priority);
                pv_to_batt_dc = got / eta;
                charge.used(pv_to_batt_dc, got);
                pv_dc_to_batt = pv_to_batt_dc;
                ch_in += pv_to_batt_dc; conv_loss += pv_to_batt_dc - got;
                dc_in = pv_h - pv_to_batt_dc;
            } else if (!full_feed_in || outage) && timed_ch.is_none() && timed_dis.is_none() {
                let need = (dc_for_ac(u.spec, target_inv, u.v(k)) - pv_h).clamp(0.0, discharge.terminal);
                let uses: &[EnergyUse] = if outage { &OUTAGE } else { &NORMAL };
                let eta = port_eta(need, bt.st.model) * bt.eta_dis(need);
                let want_cell = (need / eta).min(discharge.cells);
                let got = bt.acc.discharge(want_cell, uses);
                let out = got * eta;
                dis_out += out; conv_loss += got - out;
                discharge.used(out, got);
                dc_in = pv_h + out;
            }
            let (output, dc_used) = u.ac(dc_in, k);
            let clip_h = dc_in - dc_used;
            let delivered = ac.delivered(output, u.spec.pac_max_w);
            clipped += clip_h;
            if threshold_booking { threshold += below_threshold(u.spec, dc_in); }
            inv_loss += dc_used - output;
            ac_bus_loss += output - delivered;
            ac_cable_loss += output - ac.after_wire(output, u.spec.pac_max_w);
            hy_ac = output;
            hybrid_dc_used = dc_used;
            supply += delivered;
            // PV share of the hybrid output (battery discharge is not PV).
            let pv_share = if dc_used > 0.0 { (pv_h - pv_to_batt_dc).clamp(0.0, dc_used) / dc_used } else { 0.0 };
            pv_ac_h += delivered * pv_share;
        }

        let mut import = 0.0;
        let mut export = 0.0;
        let mut curtailed = 0.0;
        let mut unserved = 0.0;
        // ---- AC-coupled battery and grid exchange.
        let net = supply - demand;
        if let (Some(_), Some(bt)) = (batinv, batt.as_mut()) {
            if net > 0.0 && timed_dis.is_none() {
                let ac_in = (net - delay_w).max(0.0).min(charge.terminal);
                let eta = bi_eta(ac_in, bt.st.model) * bt.eta_ch(ac_in);
                let want_cell = (ac_in * eta).min(charge.cells);
                let got = bt.acc.charge(want_cell, &bt.st.charge_priority);
                let used = if eta > 0.0 { got / eta } else { 0.0 };
                charge.used(used, got);
                ch_in += used; conv_loss += used - got;
                supply -= used;
            } else if net < 0.0 && (!full_feed_in || outage) && timed_ch.is_none() && timed_dis.is_none() {
                let uses: &[EnergyUse] = if outage { &OUTAGE } else { &NORMAL };
                let generator_priority = generator.filter(|_| charge_latched || hold > 0).map_or(0.0, |g| g.max_va);
                let want_ac = (-net - generator_priority).max(0.0).min(discharge.terminal);
                let eta = bi_eta(want_ac, bt.st.model) * bt.eta_dis(want_ac);
                let want_cell = (want_ac / eta).min(discharge.cells);
                let got = bt.acc.discharge(want_cell, uses);
                let out = got * eta;
                dis_out += out; conv_loss += got - out;
                discharge.used(out, got);
                supply += out;
            }
        }
        let mut balance = supply - demand;
        let multi_dc = if let Some(fleet) = &mut dc_fleet {
            let step = fleet.step(units, &ac_modes, &ac_links, &mut f, k, lh, balance, outage, full_feed_in, export_limit,
                ev_ambient.get(k).map(|t| f64::from(*t)), step_h);
            balance = step.balance;
            supply += step.ac - step.ac_charge;
            pv_ac_h += step.pv_ac;
            pv_dc_to_batt += step.dc_charge;
            ch_in += step.dc_charge + step.ac_charge;
            ch_grid += step.grid_charge;
            dis_out += step.discharge;
            to_grid += step.export;
            clipped += step.clipped;
            if threshold_booking { threshold += step.threshold; }
            inv_loss += step.inverter_loss;
            ac_bus_loss += step.bus_loss;
            ac_cable_loss += step.cable_loss;
            conv_loss += step.conversion_loss;
            step
        } else {
            DcHour::default()
        };
        if let Some(bt) = batt.as_mut() {
            if let Some(t) = timed_ch {
                // The hybrid cannot simultaneously invert PV and draw reverse AC.
                if (hybrid_unit.is_none() || hy_ac <= 1e-9) && !pv_only {
                    let lim = charge.terminal.min(t.power_kw * 1000.0)
                        .min(hybrid_unit.map_or(f64::INFINITY, |i| units[i].spec.pac_max_w));
                    let eta = if batinv.is_some() { bi_eta(lim, bt.st.model) } else { port_eta(lim, bt.st.model) * hybrid_unit.map_or(1.0, |i| units[i].spec.efficiency(lim)) } * bt.eta_ch(lim);
                    let got = bt.acc.charge(charge.cells.min(lim * eta), &bt.st.charge_priority);
                    let input = if eta > 0.0 { got / eta } else { 0.0 };
                    charge.used(input, got);
                    ch_grid += input; conv_loss += input - got; balance -= input;
                }
            } else if timed_dis.is_some() && ch_in == 0.0 {
                let requested = export_limit.map_or(discharge.terminal, |limit| discharge.terminal.min((limit - balance).max(0.0)));
                let before = balance.max(0.0);
                let out = extra_discharge(bt, requested, hybrid_unit.map(|i| &units[i]), batinv, k, ac_hybrid, &port_eta, &mut discharge, &mut hy_ac, hybrid_dc_used, &mut conv_loss, &mut inv_loss, &mut ac_bus_loss, &mut ac_cable_loss, &NORMAL);
                dis_out += out.0; balance += out.1; to_grid += balance.max(0.0) - before;
            }
        }
        // Grid services (never during outages).
        if let (Some(bt), false) = (batt.as_mut(), outage || timed_ch.is_some() || timed_dis.is_some()) {
            match bt.st.grid_service {
                GridService::PeakShaving { import_limit_kw } => {
                    let over = -balance - import_limit_kw * 1000.0;
                    if over > 0.0 && ch_in == 0.0 {
                        let out = extra_discharge(bt, over, hybrid_unit.map(|i| &units[i]), batinv, k, ac_hybrid, &port_eta, &mut discharge, &mut hy_ac, hybrid_dc_used, &mut conv_loss, &mut inv_loss, &mut ac_bus_loss, &mut ac_cable_loss, &SERVICES);
                        dis_out += out.0; balance += out.1;
                    }
                }
                GridService::ExportWindow { start_hour, end_hour, power_kw } => {
                    let h = lh % 24;
                    let inwin = if start_hour <= end_hour { h >= start_hour && h < end_hour } else { h >= start_hour || h < end_hour };
                    if inwin && ch_in == 0.0 {
                        let export_before = balance.max(0.0);
                        let requested = power_kw * 1000.0;
                        let requested = export_limit.map_or(requested, |limit| requested.min((limit - balance).max(0.0)));
                        let out = extra_discharge(bt, requested, hybrid_unit.map(|i| &units[i]), batinv, k, ac_hybrid, &port_eta, &mut discharge, &mut hy_ac, hybrid_dc_used, &mut conv_loss, &mut inv_loss, &mut ac_bus_loss, &mut ac_cable_loss, &SERVICES);
                        dis_out += out.0;
                        balance += out.1;
                        to_grid += balance.max(0.0) - export_before;
                    }
                }
                GridService::None => {}
            }
            // Backup reserve recovery from the grid (hysteresis 90 % → 100 %).
            if bt.st.grid_charge_backup {
                let (cap, e) = (bt.acc.cap[0], bt.acc.e[0]);
                if cap > 0.0 && e < 0.9 * cap { bt.backup_recharging = true; }
                if bt.backup_recharging && dis_out == 0.0 && charge.terminal > 0.0
                    && (hybrid_meter.is_none() || hy_ac <= 1e-9)
                {
                    // Under peak shaving the recharge may not push the grid import over the limit.
                    let headroom = peak_limit_w.map_or(f64::INFINITY, |limit| (limit - (-balance).max(0.0)).max(0.0));
                    let lim_ac = charge.terminal.min(headroom).min(
                        hybrid_unit.map_or(f64::INFINITY, |i| units[i].spec.pac_max_w),
                    );
                    let eta = if batinv.is_some() { bi_eta(lim_ac, bt.st.model) } else { port_eta(lim_ac, bt.st.model) * hybrid_unit.map_or(1.0, |i| units[i].spec.efficiency(lim_ac)) } * bt.eta_ch(lim_ac);
                    let want_cell = (cap - e).min(charge.cells).min(lim_ac * eta).max(0.0);
                    let got = bt.acc.charge_one(want_cell, EnergyUse::Backup);
                    let grid_in = if eta > 0.0 { got / eta } else { 0.0 };
                    ch_grid += grid_in; conv_loss += grid_in - got; balance -= grid_in;
                    if bt.acc.e[0] >= cap * 0.999 { bt.backup_recharging = false; }
                }
            }
        }
        if let Some((unit, links)) = hybrid_unit.and_then(|i| ac_links[i].map(|links| (&units[i], links))) {
            record_ac(&mut f, links, hy_ac - ac_hybrid.after_wire(hy_ac, unit.spec.pac_max_w));
        }
        let mut hybrid_idle = 0.0;
        let hybrid_delivery = hybrid_unit.map_or(0.0, |i| {
            let unit = &units[i];
            if hy_ac <= 0.0 && ch_grid <= 0.0 {
                hybrid_idle = if unit.dc_w[k] <= 0.0 { unit.spec.night_w } else {
                    unit.spec.standby_w.unwrap_or(unit.spec.night_w)
                };
            }
            ac_hybrid.delivered(hy_ac, unit.spec.pac_max_w)
        });
        standby += hybrid_idle + multi_dc.idle;
        balance -= hybrid_idle;
        // MV transformer after the inverters: no-load loss while energised, load loss with the square of the loading (ELEC-008).
        let (mut tr_no_load, mut tr_copper) = (0.0, 0.0);
        if let (Some(t), false) = (transformer, outage) {
            (tr_no_load, tr_copper) = crate::sysext::chain_hour(extras, t, ac_other + hybrid_delivery + multi_dc.ac);
            standby += tr_no_load;
            balance -= tr_no_load + tr_copper;
            supply -= tr_copper;
        }
        // Bank exchanges are measured where each converter connects. The DC bank's
        // reverse draw belongs to the hybrid AC meter, even when another PV inverter
        // supplies part of it. The AC banks only respond to the residual bus balance.
        let hybrid_reverse = if hybrid_unit.is_some() { ch_grid } else { multi_dc.reverse };
        if hybrid_meter.is_some() {
            let local_charge = hybrid_reverse.min((balance + hybrid_reverse).max(0.0));
            ch_in += local_charge;
            ch_grid -= local_charge;
        }
        let single_charge = ch_in + ch_grid;
        let single_grid_charge = ch_grid;
        let single_discharge = dis_out;
        let mut sd = multi_dc.self_discharge;
        if let Some(fleet) = &mut ac_fleet {
            let step = fleet.step(balance, lh, outage, full_feed_in, export_limit,
                HybridTransfers { charged_wh: single_charge, discharged_wh: single_discharge },
                ev_ambient.get(k).map(|t| f64::from(*t)), step_h);
            supply += step.pv_charge_wh.mul_add(-1.0, step.discharge_wh);
            balance = step.balance_wh;
            ch_in += step.pv_charge_wh;
            ch_grid += step.grid_charge_wh;
            dis_out += step.discharge_wh;
            to_grid += step.export_wh;
            conv_loss += step.loss_wh;
            sd += step.self_discharge_wh;
        }
        ch_in += group_controller_in;
        let (mut gen_out, mut gen_charge) = (0.0, 0.0);
        if outage {
            if let Some(g) = generator {
                let needed = (-balance).max(0.0);
                if needed > 0.0 || hold > 0 || charge_latched {
                    let minimum = control.map_or(0.0, |p| g.rated_va * p.minimum_generator_pct / 100.0);
                    if let (Some(plan), Some(bt)) = (control.filter(|_| charge_latched && dis_out <= 1e-9), batt.as_mut()) {
                        if batinv.is_some() {
                            let available = (g.max_va - needed).max(0.0).min(charge.terminal);
                            let eta = bi_eta(available, bt.st.model) * bt.eta_ch(available);
                            let desired = ((plan.stop_soc_pct / 100.0 - bt.soc()) * bt.e_cap).max(0.0)
                                .min(charge.cells).min(available * eta);
                            let got = bt.acc.charge(desired, &bt.st.charge_priority);
                            gen_charge = if eta > 0.0 { got / eta } else { 0.0 };
                            ch_in += gen_charge;
                            conv_loss += gen_charge - got;
                        }
                    }
                    gen_out = (needed + gen_charge).max(minimum).min(g.max_va);
                    if gen_out > 0.0 {
                        if !on {
                            b.generator_starts += 1;
                            b.generator_fuel += island_extras.map_or(0.0, |e| e.generator_start_fuel);
                            hold = control.map_or(0, |p| p.minimum_run_hours);
                        }
                        b.generator_hours += 1;
                        b.generator_fuel += g.fuel_rate(gen_out);
                    }
                    balance += gen_out - gen_charge;
                }
            }
            on = gen_out > 0.0;
            hold = hold.saturating_sub(1);
            curtailed = balance.max(0.0);
            unserved = (-balance).max(0.0);
        } else if balance > 0.0 {
            export = balance;
            if let Some(l) = export_limit { if export > l { curtailed = export - l; export = l; } }
        } else if balance < -1e-9 {
            import = -balance;
        }
        // Reserve export capacity before stationary dispatch. An actual bus
        // deficit absorbs vehicle power first, and only its remainder is sold.
        let vehicle_offset = vehicle_export.min(import);
        let ev_to_grid = vehicle_export - vehicle_offset;
        import -= vehicle_offset;
        export += ev_to_grid;
        if full_feed_in && !outage { import += served_target; }
        if let (Some(limit), false, false) = (peak_limit_w, outage, full_feed_in) {
            if import > limit + 1e-6 {
                let reason = if timed_ch.is_some() || timed_dis.is_some() { PeakReason::TimedOperation }
                    else if batt.as_ref().is_some_and(|bt| bt.acc.e[2] <= 1.0) { PeakReason::AllocationEmpty }
                    else if discharge.terminal <= 1e-6 || discharge.cells <= 1e-6 { PeakReason::PowerLimit }
                    else { PeakReason::Other };
                f.peak_infeasible.push(PeakFlag { hour: k as u32, excess_wh: (import - limit) as f32, reason });
                b.peak_infeasible_hours += 1;
            }
        }
        let served = if outage { (served_target - unserved).max(0.0) } else { served_target };
        let unserved_standby = if outage { (unserved - served_target).max(0.0) } else { 0.0 };
        let standby = (standby - unserved_standby).max(0.0);
        unserved = (served_target - served).max(0.0) + transfer_loss;
        let shed = if outage { load - served_target_full } else { 0.0 };
        // Self-discharge (proportional across allocations).
        if let Some(bt) = batt.as_mut() {
            // End the charge cycle at the measured target before applying self-discharge.
            if charge_latched && control.is_some_and(|plan| bt.soc() * 100.0 >= plan.stop_soc_pct - SOC_MARGIN) {
                charge_latched = false;
            }
            sd += bt.dissipate(self_dis_per_h);
            bt.throughput += single_discharge;
            let ageing = bt.thermal().map_or(1.0, |(node, t)| node.cycle_ageing_factor(t));
            bt.aged_throughput += single_discharge * ageing;
            if let Some(cell) = bt.cell.as_mut() { cell.set_ageing_scale(ageing); }
            bt.cell_step();
            if bt.fx.is_some() {
                let ambient = ev_ambient.get(k).map(|t| f64::from(*t));
                bt.fx_step(ambient, conv_loss + sd, single_discharge - single_charge, step_h);
                if bt.fx.as_ref().is_some_and(|fx| fx.cfg.thermal.is_some()) { f.battery_temp_c.push(bt.fx.as_ref().map_or(0.0, |fx| fx.t_c) as f32); }
            }
            if let Some((_, meter)) = &mut hybrid_meter {
                meter.record(single_charge, single_grid_charge, single_discharge, 100.0 * bt.soc());
            }
        }
        let e_after = batt.as_ref().map_or(0.0, |x| x.acc.total()) + ac_fleet.as_ref().map_or(0.0, AcFleet::stored)
            + dc_fleet.as_ref().map_or(0.0, DcFleet::stored);
        let ac_wiring = ac_bus_loss;
        // Stored energy change counts cell energy; conversion losses are booked separately.
        let clipped = clipped - threshold;
        let resid = (pv_dc + import + gen_out + vehicle_ac + vehicle_export) - (served + standby + export + curtailed + clipped + threshold + inv_loss + ac_wiring + tr_copper + conv_loss + (e_after - e_before) + sd);
        // Supply available from PV and storage reaches the island load before
        // the generator. Generator charging and surplus stay off the load ledger.
        let grid_to_load = if full_feed_in && !outage { served } else {
            let overhead = if hybrid_meter.is_some() || dc_fleet.is_some() { standby } else { hybrid_idle + sys_load + tr_no_load };
            (import - ch_grid - overhead).clamp(0.0, served)
        };
        let generator_to_load = (served - grid_to_load - supply.max(0.0)).max(0.0)
            .min((gen_out - gen_charge).max(0.0));
        let on_site_to_load = (served - grid_to_load - generator_to_load).max(0.0);
        let pv_to_load = pv_ac_h.min(on_site_to_load);
        let ev_to_load = (vehicle_ac + vehicle_offset).min((on_site_to_load - pv_to_load).max(0.0));
        let battery_to_load = on_site_to_load - pv_to_load - ev_to_load;
        let gross_inverter_ac = ac_other + hybrid_delivery + multi_dc.ac;
        let inverter_idle = (other_inverter_idle + hybrid_idle + multi_dc.idle - unserved_standby).max(0.0);
        push(&mut f.inverter_ac_gross, gross_inverter_ac);
        push(&mut f.inverter_ac_net, gross_inverter_ac - inverter_idle - hybrid_reverse);
        for (v, x) in [(&mut f.pv_dc, pv_dc), (&mut f.pv_ac, pv_ac_h), (&mut f.clipped, clipped), (&mut f.load, load), (&mut f.load_served, served), (&mut f.pv_to_load, pv_to_load),
                       (&mut f.grid_to_load, grid_to_load), (&mut f.generator_to_load, generator_to_load), (&mut f.ev_to_load, ev_to_load), (&mut f.ev_to_grid, ev_to_grid), (&mut f.battery_to_load, battery_to_load),
                       (&mut f.batt_charge, ch_in + ch_grid), (&mut f.batt_charge_grid, ch_grid), (&mut f.batt_discharge, dis_out), (&mut f.batt_to_grid, to_grid), (&mut f.import, import), (&mut f.export, export),
                       (&mut f.curtailed, curtailed), (&mut f.unserved, unserved), (&mut f.generator, gen_out), (&mut f.generator_charge, gen_charge), (&mut f.ac_cable_loss, ac_cable_loss), (&mut f.residual, resid)] { push(v, x); }
        let (soc, allocations) = if let Some(fleet) = &dc_fleet {
            let states = || fleet.states().chain(ac_fleet.iter().flat_map(AcFleet::states));
            let capacity: f64 = states().map(|bank| bank.e_cap).sum();
            let stored: f64 = states().map(|bank| bank.floor + bank.acc.total()).sum();
            let allocations = states().fold([0.0; 3], |sum, bank| std::array::from_fn(|i| sum[i] + bank.acc.e[i]));
            (100.0 * stored / capacity, allocations)
        } else { match (batt.as_ref(), ac_fleet.as_ref()) {
            (hybrid, Some(fleet)) => {
                let ac = fleet.allocations();
                let allocations = hybrid.map_or(ac, |bt| std::array::from_fn(|i| ac[i] + bt.acc.e[i]));
                (fleet.soc_pct(hybrid), allocations)
            }
            (Some(bt), None) => (100.0 * bt.soc(), bt.acc.e),
            (None, None) => (0.0, [0.0; 3]),
        }};
        push(&mut f.soc_pct, soc);
        push(&mut f.backup_wh, allocations[0]);
        push(&mut f.self_wh, allocations[1]);
        push(&mut f.grid_services_wh, allocations[2]);
        f.outage.push(outage);
        let kw = 1e-3;
        let pv_curtailed = if outage { (supply - demand).max(0.0).min(curtailed) } else { curtailed };
        pv_curtailed_kwh += pv_curtailed * kw;
        b.pv_dc_kwh += pv_dc * kw; b.pv_ac_kwh += pv_ac_h * kw; b.pv_to_battery_dc_kwh += pv_dc_to_batt * kw; b.clipped_kwh += clipped * kw; b.inverter_threshold_kwh += threshold * kw; b.curtailed_kwh += curtailed * kw; b.inverter_loss_kwh += inv_loss * kw;
        b.ac_wiring_loss_kwh += ac_wiring * kw; b.standby_kwh += standby * kw; b.load_kwh += load * kw; b.load_served_kwh += served * kw; b.pv_to_load_kwh += pv_to_load * kw;
        b.grid_to_load_kwh += grid_to_load * kw; b.generator_to_load_kwh += generator_to_load * kw; b.ev_to_load_kwh += ev_to_load * kw; b.ev_to_grid_kwh += ev_to_grid * kw; b.battery_to_load_kwh += battery_to_load * kw;
        b.batt_charge_kwh += (ch_in + ch_grid) * kw; b.batt_charge_grid_kwh += ch_grid * kw; b.batt_discharge_kwh += dis_out * kw; b.batt_to_grid_kwh += to_grid * kw;
        b.batt_conversion_loss_kwh += conv_loss * kw; b.self_discharge_kwh += sd * kw; b.stored_delta_kwh += (e_after - e_before) * kw;
        b.import_kwh += import * kw; b.export_kwh += export * kw; b.unserved_kwh += unserved * kw; b.generator_kwh += gen_out * kw; b.generator_charge_kwh += gen_charge * kw; b.shed_noncritical_kwh += shed * kw;
        b.outage_hours += u32::from(outage);
        b.transformer_loss_kwh += tr_copper * kw; b.transformer_no_load_kwh += tr_no_load * kw;
        b.system_consumption_kwh += sys_load * kw; b.transfer_unserved_kwh += transfer_loss * kw;
        if maintenance.is_some() {
            let entered = if maint_hour { ch_in + ch_grid } else { 0.0 };
            push(&mut f.maintenance_charge, entered);
            b.maintenance_charge_kwh += entered * kw;
            if maint_hour { b.maintenance_charge_grid_kwh += ch_grid * kw; }
        }
        b.max_abs_residual_wh = b.max_abs_residual_wh.max(resid.abs());
    }
    b.pv_generation_kwh = b.pv_ac_kwh + b.pv_to_battery_dc_kwh;
    b.pv_blocked_outage_kwh = blocked.as_ref().map_or(0.0, |blocked| blocked.lost_wh * 1e-3);
    let pv_exported = (b.export_kwh - b.batt_to_grid_kwh - b.ev_to_grid_kwh).max(0.0);
    b.self_consumption_rate = if b.pv_generation_kwh > 0.0 { ((b.pv_generation_kwh - pv_exported - pv_curtailed_kwh).max(0.0) / b.pv_generation_kwh).min(1.0) } else { 0.0 };
    b.autarky = if b.load_kwh > 0.0 { ((b.load_served_kwh - b.grid_to_load_kwh) / b.load_kwh).clamp(0.0, 1.0) } else { 0.0 };
    if let Some(bt) = &batt {
        b.battery_full_cycles = bt.full_cycles();
        b.battery_capacity_after_pct = bt.remaining_capacity_pct();
        if let Some(fx) = &bt.fx {
            b.battery_calendar_fade_pct = fx.calendar_fade_pct;
            if fx.steps > 0 {
                b.battery_temp_mean_c = Some(fx.t_sum / f64::from(fx.steps));
                (b.battery_temp_min_c, b.battery_temp_max_c) = (Some(fx.t_min), Some(fx.t_max));
            }
        }
    }
    if ac_fleet.is_some() || dc_fleet.is_some() {
        // Several groups: capacity-weighted calendar fade, and temperature statistics over every thermal node.
        let hybrid = batt.as_ref().filter(|_| dc_fleet.is_none());
        let states: Vec<&Batt<'_>> = dc_fleet.iter().flat_map(DcFleet::states)
            .chain(ac_fleet.iter().flat_map(AcFleet::states)).chain(hybrid).collect();
        let capacity: f64 = states.iter().map(|bank| bank.e_cap).sum();
        let fx: Vec<_> = states.iter().filter_map(|bank| bank.fx.as_ref().map(|fx| (bank.e_cap, fx))).collect();
        if !fx.is_empty() && capacity > 0.0 {
            b.battery_calendar_fade_pct = fx.iter().map(|(cap, fx)| cap * fx.calendar_fade_pct).sum::<f64>() / capacity;
            let measured: Vec<_> = fx.iter().filter(|(_, fx)| fx.steps > 0).collect();
            let steps: u32 = measured.iter().map(|(_, fx)| fx.steps).sum();
            if steps > 0 {
                b.battery_temp_mean_c = Some(measured.iter().map(|(_, fx)| fx.t_sum).sum::<f64>() / f64::from(steps));
                b.battery_temp_min_c = measured.iter().map(|(_, fx)| fx.t_min).reduce(f64::min);
                b.battery_temp_max_c = measured.iter().map(|(_, fx)| fx.t_max).reduce(f64::max);
            }
        }
    }
    if let Some(fleet) = dc_fleet {
        let states = || fleet.states().chain(ac_fleet.iter().flat_map(AcFleet::states));
        let usable: f64 = states().flat_map(|bank| bank.acc.cap).sum();
        let throughput: f64 = states().map(|bank| bank.throughput).sum();
        let capacity: f64 = states().map(|bank| bank.e_cap).sum();
        let available: f64 = states().map(|bank| bank.e_cap * bank.remaining_capacity_pct()).sum();
        b.battery_full_cycles = if usable > 0.0 { throughput / usable } else { 0.0 };
        b.battery_capacity_after_pct = available / capacity;
        f.battery_banks = ac_fleet.map_or_else(Vec::new, AcFleet::into_flows);
        fleet.insert_meters(&mut f.battery_banks);
    } else if let Some(fleet) = ac_fleet {
        (b.battery_full_cycles, b.battery_capacity_after_pct) = fleet.capacity_metrics(batt.as_ref());
        f.battery_banks = fleet.into_flows();
        if let Some((index, meter)) = hybrid_meter { f.battery_banks.insert(index, meter); }
    }
    Ok(EnergyResult { flows: f, balance: b })
}

fn record_ac(flows: &mut Flows, links: &[crate::wiring::Link], total_loss: f64) {
    let total: f64 = links.iter().map(|l| l.resistance).sum();
    for link in links {
        let loss = if total > 0.0 { total_loss * link.resistance / total } else { 0.0 };
        flows.routed_ac_wh.entry(link.index).or_default().push(loss as f32);
    }
}

/// Discharge `ac_wanted` (AC Wh) from the given allocations through the battery's converter path.
/// Returns (energy out of the storage system, AC energy added to the bus).
#[allow(clippy::too_many_arguments)]
fn extra_discharge(bt: &mut Batt, ac_wanted: f64, hybrid: Option<&UnitInput>, batinv: Option<&BatteryInverterSpec>, k: usize, ac: Delivery,
                   port_eta: &dyn Fn(f64, BatteryModel) -> f64, remaining: &mut TransferBudget, hy_ac: &mut f64, dc_now: f64,
                   conv_loss: &mut f64, inv_loss: &mut f64, ac_bus_loss: &mut f64, ac_cable_loss: &mut f64, uses: &[EnergyUse]) -> (f64, f64) {
    if ac_wanted <= 0.0 || remaining.terminal <= 0.0 || remaining.cells <= 0.0 {
        return (0.0, 0.0);
    }
    if let Some(bi) = batinv {
        let want = ac_wanted.min(remaining.terminal);
        let converter_eta = if bt.st.model == BatteryModel::Detailed {
            bi.efficiency(want).max(0.5)
        } else {
            bi.efficiency(bi.p_ac_max_w * 0.5)
        };
        let eta = converter_eta * bt.eta_dis(want);
        let got = bt.acc.discharge((want / eta).min(remaining.cells), uses);
        let out = got * eta;
        remaining.used(out, got);
        *conv_loss += got - out;
        return (out, out);
    }
    let Some(u) = hybrid else { return (0.0, 0.0) };
    let headroom = (u.cap(k) - *hy_ac).max(0.0);
    let rating = u.spec.pac_max_w;
    let ac_at_bus = ac.delivered(*hy_ac, rating);
    let ac_add = (ac.upstream(ac_at_bus + ac_wanted, rating) - *hy_ac).clamp(0.0, headroom);
    if ac_add <= 0.0 { return (0.0, 0.0); }
    let dc_need = (dc_for_ac(u.spec, *hy_ac + ac_add, u.v(k)) - dc_now)
        .clamp(0.0, remaining.terminal);
    let eta = port_eta(dc_need, bt.st.model) * bt.eta_dis(dc_need);
    let want_cell = (dc_need / eta).min(remaining.cells).min(bt.acc.available(uses));
    let (ac_new, dc_used) = u.ac(dc_now + want_cell * eta, k);
    let ac_gain = (ac_new - *hy_ac).max(0.0);
    if ac_gain <= 0.0 { return (0.0, 0.0); }
    let out_dc = (dc_used - dc_now).max(0.0).min(want_cell * eta);
    let got = bt.acc.discharge(out_dc / eta, uses);
    remaining.used(out_dc, got);
    *conv_loss += got - out_dc;
    *inv_loss += out_dc - ac_gain;
    let delivered = ac.delivered(ac_new, rating) - ac_at_bus;
    *ac_bus_loss += ac_gain - delivered;
    *ac_cable_loss += ac_gain - (ac.after_wire(ac_new, rating) - ac.after_wire(*hy_ac, rating));
    *hy_ac = ac_new;
    (out_dc, delivered)
}
