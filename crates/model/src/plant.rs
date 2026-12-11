// SPDX-License-Identifier: GPL-3.0-or-later
//! Plant configuration beyond the PV arrays: explicit inverter/MPPT stringing,
//! grid connection, consumption, battery storage with allocated reserves,
//! tariffs, economics and design variants.
//!
//! Every section is optional on disk (`#[serde(default)]`), so schema-1
//! projects open unchanged and behave exactly as before.
use crate::economics::{ComponentOm, DynamicPrices, FollowUpInvestment, ExportPriceChange, Incentive, LoanTerms, SpotSeries, TariffPhase, Taxes};
use serde::{Deserialize, Serialize};

// ---------------------------------------------------------------- stringing

/// Where an equipment record or tariff came from in an external catalog, pinned to one revision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogRef {
    /// Entity family (module, pvinverter, batterysystem, batteryinverter, generator, tariff, …).
    pub family: String,
    pub id: String,
    pub version: i64,
    /// SHA-256 of the imported source file and its dataset name.
    pub source_sha256: String,
    pub dataset: String,
}

/// A group of identical strings from one array on one MPPT input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct StringGroup {
    pub array_id: String,
    pub modules_per_string: u32,
    pub strings: u32,
    /// Segments bearing the same ID within this MPPT share one series current.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub series_chain: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimizer: Option<BuckOptimizer>,
}

/// Archived module-level buck converter and its documented operating envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BuckOptimizer {
    pub catalog_ref: CatalogRef,
    pub model: String,
    pub rated_w: f64,
    pub mppt_min_v: f64,
    pub mppt_max_v: f64,
    pub input_max_v: f64,
    pub input_max_a: f64,
    pub output_max_v: f64,
    pub output_max_a: f64,
    pub efficiency_curve: Vec<[f64; 2]>,
}

impl BuckOptimizer {
    pub fn valid(&self) -> bool {
        !self.model.trim().is_empty() && !self.catalog_ref.id.is_empty()
            && [self.rated_w, self.mppt_min_v, self.mppt_max_v, self.input_max_v,
                self.input_max_a, self.output_max_v, self.output_max_a].into_iter()
                .all(|v| (0.01..=100_000.0).contains(&v))
            && self.mppt_min_v < self.mppt_max_v && self.mppt_max_v <= self.input_max_v
            && !self.efficiency_curve.is_empty() && self.efficiency_curve.len() <= 32
            && self.efficiency_curve.iter().all(|p| (0.0..=1.0).contains(&p[0]) && (0.01..=1.0).contains(&p[1]))
            && self.efficiency_curve.windows(2).all(|p| p[1][0] > p[0][0])
    }
}

/// Positions of each physical string pattern in a single MPPT. Ordinary
/// groups still represent separate strings wired in parallel.
pub fn physical_strings(groups: &[StringGroup]) -> Vec<Vec<usize>> {
    let mut chains = std::collections::HashMap::new();
    let mut strings: Vec<Vec<usize>> = vec![];
    for (index, group) in groups.iter().enumerate() {
        let string = group.series_chain.map_or(strings.len(), |id| *chains.entry(id).or_insert(strings.len()));
        if string == strings.len() { strings.push(vec![]); }
        strings[string].push(index);
    }
    strings
}

/// One physical inverter and the strings on each of its MPPT inputs.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InverterUnit {
    pub id: String,
    pub name: String,
    /// Equipment record in the project library.
    pub inverter_id: String,
    /// `mppts[i]` lists the string groups on MPPT input `i`.
    pub mppts: Vec<Vec<StringGroup>>,
    /// MPPT inputs connected in parallel to act as one tracker (0-based indices per group).
    #[serde(default)]
    pub interconnected: Vec<Vec<usize>>,
}

/// Electrical design. With `manual == false` the stringing is derived from
/// each array's string count and inverter selection (Easy mode); with
/// `manual == true` the user's assignment is used as entered and validated.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Electrical {
    pub manual: bool,
    pub inverters: Vec<InverterUnit>,
}

/// A scene can use inferred route order or an exact, complete assignment for
/// an array. Partial or stale explicit assignments must be repaired first.
pub fn check_mppt_bindings<'a>(
    electrical: &Electrical, array: &str, routes: impl IntoIterator<Item = &'a solarcraft_scene::place::StringRoute>,
) -> Result<bool, &'static str> {
    let routes: Vec<_> = routes.into_iter().collect();
    if routes.iter().all(|route| route.binding.is_none()) { return Ok(false); }
    let mut slots = std::collections::HashSet::new();
    let mut units = std::collections::HashMap::new();
    for unit in &electrical.inverters {
        if units.insert(unit.id.as_str(), unit).is_some() { return Err("the inverter identifier is ambiguous"); }
    }
    for route in routes {
        let binding = route.binding.as_ref().ok_or("every route for the array needs an assignment")?;
        let group = units.get(binding.unit_id.as_str()).and_then(|u| u.mppts.get(binding.input))
            .and_then(|groups| groups.get(binding.group)).ok_or("an inverter, MPPT or group no longer exists")?;
        if group.array_id != array || route.modules.len() != group.modules_per_string as usize || binding.copy >= group.strings as usize {
            return Err("a route's array, module count or string copy differs from its assigned electrical group");
        }
        if !slots.insert(binding) { return Err("an electrical string copy is bound more than once"); }
    }
    let expected: usize = electrical.inverters.iter().flat_map(|u| u.mppts.iter().flatten())
        .filter(|g| g.array_id == array).map(|g| g.strings as usize).sum();
    if slots.len() != expected { return Err("some electrical strings have no route"); }
    Ok(true)
}

// ---------------------------------------------------------------- grid

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum FeedIn {
    /// Self-consumption first; only the surplus is exported.
    #[default]
    Surplus,
    /// All PV energy is exported; consumption is supplied from the grid.
    Full,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Grid {
    pub feed_in: FeedIn,
    /// Active export limit at the connection point, kW (None = unlimited).
    pub export_limit_kw: Option<f64>,
    /// 1 or 3.
    pub phases: u32,
    /// Line-to-neutral voltage, V.
    pub voltage_v: f64,
}
impl Default for Grid { fn default() -> Self { Grid { feed_in: FeedIn::Surplus, export_limit_kw: None, phases: 1, voltage_v: 230.0 } } }

// ---------------------------------------------------------------- loads

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyntheticProfile {
    /// Morning and evening peaks, more use at weekends.
    Residential,
    /// Weekday working hours.
    Office,
    /// Opening hours Monday to Saturday.
    Retail,
    /// Constant load.
    Flat,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum LoadProfile {
    /// No consumption modelled (pure grid feed-in plant).
    #[default]
    None,
    /// SolarCraft's own parametric daily/weekly/seasonal shape scaled to the annual total.
    Synthetic { profile: SyntheticProfile },
    /// Imported interval series stored as a project blob (kWh per interval, local standard time).
    Series {
        blob: String,
        name: String,
        step_minutes: u32,
        values: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        local_year: Option<i32>,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Loads {
    pub profile: LoadProfile,
    /// Annual consumption, kWh (synthetic profiles; imported series keep their own total).
    pub annual_kwh: f64,
    /// Share of the load that is critical and must be supplied during outages (0–1).
    pub critical_fraction: f64,
}
impl Default for Loads { fn default() -> Self { Loads { profile: LoadProfile::None, annual_kwh: 4000.0, critical_fraction: 0.3 } } }

/// An independently profiled load on the grid-connected site's common AC bus.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsumerLoad {
    pub id: String,
    pub name: String,
    pub profile: LoadProfile,
    pub annual_kwh: f64,
}

// ---------------------------------------------------------------- storage

/// How the battery is electrically connected.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Coupling {
    /// On the DC battery port of a hybrid inverter (`unit_id` in [`Electrical`]).
    /// PV can charge the battery before conversion, including energy the
    /// inverter would otherwise clip.
    DcHybrid { unit_id: String },
    /// On the AC bus through its own bidirectional battery inverter.
    AcCoupled { battery_inverter_id: String },
    /// Integrated battery system on the AC bus through its own built-in converter.
    Integrated,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum BatteryModel {
    /// Energy bucket: constant efficiencies and power limits, self-discharge.
    #[default]
    Simple,
    /// Adds the converter part-load efficiency curve, SOC-dependent charge and
    /// discharge tapering and throughput ageing.
    Detailed,
}

/// Uses of stored energy. Each kWh in the battery belongs to exactly one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Hash)]
#[serde(rename_all = "snake_case")]
pub enum EnergyUse { Backup, SelfConsumption, GridServices }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GridService {
    #[default]
    None,
    /// Discharge the grid-services allocation to the grid in a daily window (local hours, end exclusive).
    ExportWindow { start_hour: u32, end_hour: u32, power_kw: f64 },
    /// Discharge the grid-services allocation to keep grid import below a limit.
    PeakShaving { import_limit_kw: f64 },
}

/// A grid outage. `start_hour` is the hour of the year in local standard time (0–8759).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Outage { pub start_hour: u32, pub hours: u32 }

/// A daily forced battery operation in local standard time, with times in seconds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimedBatteryOperation {
    pub target_soc_pct: f64,
    pub power_kw: f64,
    pub periods: Vec<[u32; 2]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Storage {
    pub battery_id: String,
    /// Identical battery units in parallel.
    pub units: u32,
    pub coupling: Coupling,
    pub model: BatteryModel,
    /// Operating SOC window, % of nominal capacity (within the battery's hardware limits).
    pub soc_min_pct: f64,
    pub soc_max_pct: f64,
    pub initial_soc_pct: f64,
    /// Allocation of the usable energy (between soc_min and soc_max), %.
    /// Self-consumption receives the remainder: 100 − backup − grid services.
    pub backup_reserve_pct: f64,
    pub grid_services_pct: f64,
    /// Order in which charging energy fills the allocations.
    pub charge_priority: Vec<EnergyUse>,
    /// Recharge the backup reserve from the grid when it falls below 90 % of its allocation
    /// (hysteresis: charging continues until full).
    pub grid_charge_backup: bool,
    pub grid_service: GridService,
    pub outages: Vec<Outage>,
    /// Backup generator that supplies critical load the battery cannot cover during outages.
    #[serde(default)]
    pub generator_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed_charge: Option<TimedBatteryOperation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed_discharge: Option<TimedBatteryOperation>,
    /// Optional charge strategies (delayed charging, maintenance charging, optimised dispatch).
    /// The default keeps plain self-consumption dispatch.
    #[serde(default, skip_serializing_if = "StorageStrategy::is_default")]
    pub strategy: StorageStrategy,
}

/// Optional battery charge strategies; every field defaults to "off".
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct StorageStrategy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delayed_charge: Option<DelayedCharge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maintenance: Option<MaintenanceCharge>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimized: Option<OptimizedDispatch>,
    /// PV-generator coupling: a DC-DC charge controller charges the battery directly from one
    /// inverter unit's PV input; the battery discharges through its battery inverter (AC coupling).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charge_controller: Option<crate::sysext::ChargeController>,
    /// Further charge controllers on the same battery (STO-001); each takes one more inverter unit's PV input.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub extra_charge_controllers: Vec<crate::sysext::ChargeController>,
    /// One DC bus converter shared by all charge controllers instead of one battery link each.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dc_bus: Option<crate::sysext::DcBusConverter>,
    /// Temperature dependence, calendar ageing and RC dynamics of the battery (STO-003).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effects: Option<crate::cellmodel::BatteryEffects>,
}

impl StorageStrategy {
    pub fn is_default(&self) -> bool { *self == Self::default() }
}

/// Forecast-free delayed charging: before `fallback_hour` (local clock) PV charges the battery only
/// with the surplus above a threshold, so the battery fills around the midday peak instead of in the
/// morning. From `fallback_hour` on, normal charging resumes so the battery still fills before evening.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DelayedCharge {
    /// Fixed surplus threshold, kW.
    pub threshold_kw: f64,
    /// Threshold as a share of the grid export limit, % (used instead of `threshold_kw` when an export limit is set).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub threshold_pct_of_export_limit: Option<f64>,
    /// Local clock hour (0-23) from which charging is no longer delayed.
    pub fallback_hour: u32,
}

impl DelayedCharge {
    /// Surplus power in W below which the battery is not charged yet.
    pub fn threshold_w(&self, export_limit_w: Option<f64>) -> f64 {
        match (self.threshold_pct_of_export_limit, export_limit_w) {
            (Some(pct), Some(limit)) => limit * pct / 100.0,
            _ => self.threshold_kw * 1000.0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaintenanceKind {
    /// Short top-up to `target_soc_pct`.
    Boost,
    /// Full charge to the top of the SOC window.
    Full,
    /// Full charge followed by a hold of `hold_hours` with no discharge.
    Equalize,
}

/// Periodic maintenance charge (lead-acid practice): every `interval_days` the battery is charged to
/// the target, from PV first and, when `allow_grid`, from the grid. Its energy is reported separately.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MaintenanceCharge {
    pub kind: MaintenanceKind,
    pub interval_days: u32,
    /// Target SOC, % of nominal capacity (Boost only; Full and Equalize charge to the window top).
    pub target_soc_pct: f64,
    /// Charge power limit, kW.
    pub power_kw: f64,
    pub allow_grid: bool,
    /// Local clock hour at which a due cycle starts.
    pub start_hour: u32,
    /// Hold after reaching the target (Equalize), hours.
    #[serde(default)]
    pub hold_hours: u32,
}

/// Perfect-foresight dispatch that minimises the electricity bill by dynamic programming over a
/// discretised SOC grid with a rolling horizon (replanned every 24 h).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OptimizedDispatch {
    /// Look-ahead, hours (24-96).
    pub horizon_hours: u32,
    /// SOC grid points (8-129).
    pub soc_levels: u32,
    /// Wear cost per kWh of battery throughput (in tariff currency).
    #[serde(default)]
    pub wear_cost_per_kwh: f64,
}

impl Default for OptimizedDispatch {
    fn default() -> Self { Self { horizon_hours: 48, soc_levels: 33, wear_cost_per_kwh: 0.0 } }
}

impl Storage {
    pub fn self_consumption_pct(&self) -> f64 { 100.0 - self.backup_reserve_pct - self.grid_services_pct }
}

// ---------------------------------------------------------------- tariff & economics

/// A time-of-use period in local standard time. Hours: `start_hour` inclusive, `end_hour`
/// exclusive (end < start wraps past midnight). `months` 1–12; empty = all months.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TouPeriod {
    pub name: String,
    pub price: f64,
    pub start_hour: u32,
    pub end_hour: u32,
    pub weekdays: bool,
    pub weekends: bool,
    #[serde(default)]
    pub months: Vec<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExportCompensation {
    None,
    /// Fixed price per exported kWh.
    Fixed { price: f64 },
    /// Monthly net metering: exports offset imports of the same month at the import
    /// price; the remaining surplus is paid at `surplus_price`.
    NetMetering { surplus_price: f64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetMeteringPeriod {
    Monthly,
    Annual,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NetMeteringCreditCap {
    /// Maximum accumulated credit in each settlement zone, in kWh.
    BankKwh { kwh: f64 },
    /// Limit credits by withholding the remaining percentage of PV production.
    ProductionPercent { percent: f64 },
    /// Archived `ProzentDerLast`: the stored number caps monthly PV minus load in kWh.
    ArchivedLoadPercent { value: f64 },
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum NetMeteringMinimum {
    /// Minimum annual energy charge before fixed fees or surplus payouts.
    AnnualCharge { amount: f64 },
    /// Minimum billed kWh in each month of a single-zone monthly contract.
    MonthlyKwh { kwh: f64 },
}

/// Terms with independent energy settlement in each tariff zone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetMeteringTerms {
    pub period: NetMeteringPeriod,
    /// Carry positive balances to subsequent months of the billing year.
    pub rollover: bool,
    /// Ordered by tariff zone, with one rate table per zone.
    #[serde(default)]
    pub zone_rates: Vec<CatalogTierRate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub savings_degradation: Option<MeteringDegradation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub credit_cap: Option<NetMeteringCreditCap>,
    /// Use signed inverter AC production for the archived percentage threshold.
    #[serde(default, skip_serializing_if = "is_false")]
    pub use_inverter_net: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<NetMeteringMinimum>,
}

fn is_false(value: &bool) -> bool { !*value }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MeteringDegradation {
    /// Editing this native input switches the projection to the edited annual rate.
    pub reference_annual_pct: f64,
    pub arrays: Vec<DegradationArray>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DegradationArray {
    pub kwp: f64,
    /// Years and remaining power as a fraction, starting at (0, 1).
    pub points: Vec<(u32, f64)>,
}

impl MeteringDegradation {
    /// Module-area-weighted output remaining in the specified month (January = 1).
    pub fn retention(&self, month: u32) -> Option<f64> {
        let years = f64::from(month) / 12.0;
        let mut power = 0.0;
        let mut initial = 0.0;
        for array in &self.arrays {
            let first = array.points.windows(2).find(|pair| years <= f64::from(pair[1].0));
            let [(start, low), (end, high)] = first.or_else(|| array.points.windows(2).last())? else {
                return None;
            };
            if end <= start || !array.kwp.is_finite() || array.kwp <= 0.0 {
                return None;
            }
            let retention = low + (high - low) * (years - f64::from(*start)) / f64::from(end - start);
            power += array.kwp * retention.clamp(0.0, 1.0);
            initial += array.kwp;
        }
        let ratio = power / initial;
        ratio.is_finite().then_some(ratio)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Consumer {
    ElectricVehicles,
    Heating,
    Custom(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsumerNetMetering {
    /// Share of metered site exports assigned to this consumer before settlement.
    pub export_share_pct: f64,
    pub surplus_price: f64,
    pub terms: NetMeteringTerms,
}

/// Floor on the annual energy charge for an ordinary import contract.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DemandMinimum {
    pub annual_charge: f64,
    /// Imported consumers can share the same supplier contract and one floor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_contract: Option<String>,
}

impl DemandMinimum {
    pub fn valid(&self) -> bool {
        (0.0..=1e12).contains(&self.annual_charge)
            && self.shared_contract.as_ref().is_none_or(|id| !id.is_empty() && id.len() <= 200)
    }
}

/// Capacity-price terms. All demand is the hourly import in kW.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct CapacityTariff {
    /// Charge per kW of the year's highest hourly import (billed once a year).
    #[serde(default)]
    pub annual_peak_per_kw: f64,
    /// Contracted capacity, kW; zero means none.
    #[serde(default)]
    pub contracted_kw: f64,
    /// Fixed price per contracted kW and year, charged whatever is imported.
    #[serde(default)]
    pub contracted_price_per_kw_year: f64,
    /// Penalty per kW by which a month's peak exceeds the contracted capacity (charged for each month with an overrun).
    #[serde(default)]
    pub overrun_penalty_per_kw: f64,
    /// Ratchet on the monthly demand charge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ratchet: Option<DemandRatchet>,
    /// Demand averaging interval in minutes (15 or 30). Applies when the base load is an imported
    /// series with data at least that fine; otherwise (and when unset) demand is the hourly import.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub demand_interval_minutes: Option<u32>,
}

/// Billing demand = max(month's peak, `pct` % of the highest peak of the previous `months` months).
/// The year repeats, so January looks back into the preceding months of the same year.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct DemandRatchet { pub pct: f64, pub months: u32 }

impl CapacityTariff {
    pub fn valid(&self) -> bool {
        [self.annual_peak_per_kw, self.contracted_kw, self.contracted_price_per_kw_year, self.overrun_penalty_per_kw]
            .iter().all(|v| v.is_finite() && (0.0..=1e9).contains(v))
            && self.ratchet.is_none_or(|r| r.pct.is_finite() && (0.0..=100.0).contains(&r.pct) && (1..=12).contains(&r.months))
            && self.demand_interval_minutes.is_none_or(|m| matches!(m, 15 | 30))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConsumerTariff {
    pub consumer: Consumer,
    pub name: String,
    pub import_price: f64,
    #[serde(default)]
    pub fixed_per_month: f64,
    #[serde(default)]
    pub demand_charge_per_kw_month: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub demand_minimum: Option<DemandMinimum>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub zones: Option<ZoneSchedule>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_ref: Option<CatalogRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_metering: Option<ConsumerNetMetering>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Tariff {
    pub name: String,
    pub currency: String,
    /// Import price per kWh outside any time-of-use period.
    pub import_price: f64,
    #[serde(default)]
    pub tou: Vec<TouPeriod>,
    pub export: ExportCompensation,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net_metering: Option<NetMeteringTerms>,
    pub fixed_per_month: f64,
    /// Charge per kW of the month's highest hourly import.
    pub demand_charge_per_kw_month: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub demand_minimum: Option<DemandMinimum>,
    /// Annual-peak, contracted-capacity and ratchet charges on top of the monthly demand charge.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity: Option<CapacityTariff>,
    /// Holidays billed as a Sunday (or Saturday) in time-of-use periods and zone schedules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holidays: Option<crate::holidays::HolidayCalendar>,
    /// Annual price escalation, %.
    pub import_escalation_pct: f64,
    pub export_escalation_pct: f64,
    /// Separate import meters for supported hourly demands. Other imports use the site tariff.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub consumer_rates: Vec<ConsumerTariff>,
    /// Zone schedule (time-of-use grid) that sets the import price per hour when present.
    #[serde(default)]
    pub zones: Option<ZoneSchedule>,
    #[serde(default)]
    pub catalog_ref: Option<CatalogRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub export_catalog_ref: Option<CatalogRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_import_rate: Option<CatalogTierRate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_base_charge: Option<CatalogTierRate>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_export_rate: Option<CatalogTierRate>,
    /// Fixed export price changes over the analysis period (e.g. the end of a guaranteed term).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub export_changes: Vec<ExportPriceChange>,
    /// Replacement tariffs for later years of the analysis period.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phases: Vec<TariffPhase>,
    /// Hourly import and/or export price series stored in the project.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynamic: Option<DynamicPrices>,
    /// Hourly prices loaded for a run; never stored.
    #[serde(skip)]
    pub spot: Option<std::sync::Arc<SpotSeries>>,
}

/// A pinned rate table and the value originally written to the editable tariff.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CatalogTierRate {
    pub tiers: Vec<[f64; 3]>,
    pub zoning: bool,
    pub applied_rate: f64,
    pub unit_scale: f64,
}

impl CatalogTierRate {
    pub fn rate(tiers: &[[f64; 3]], quantity: f64, zoning: bool) -> Option<f64> {
        let mut sorted = tiers.to_vec();
        sorted.sort_by(|a, b| a[0].total_cmp(&b[0]));
        let first = sorted.first()?;
        if sorted.len() == 1 || quantity <= first[0] || quantity <= 0.0 { return Some(first[2]); }
        if !zoning {
            return sorted.iter().rev().find(|band| quantity >= band[0]).map(|band| band[2]);
        }
        let mut cost = first[0] * first[2];
        for (i, band) in sorted.iter().enumerate() {
            let end = sorted.get(i + 1).map_or(quantity, |next| next[0].min(quantity));
            cost += (end - band[0]).max(0.0) * band[2];
        }
        Some(cost / quantity)
    }

    fn resolve(&self, current_rate: f64, quantity: f64) -> f64 {
        if current_rate != self.applied_rate { return current_rate; }
        Self::rate(&self.tiers, quantity, self.zoning)
            .map_or(current_rate, |rate| rate * self.unit_scale)
    }
}

impl NetMeteringTerms {
    pub fn rate(&self, zone: usize, price: f64, quantity_kwh: f64) -> f64 {
        self.zone_rates.get(zone).map_or(price, |rate| rate.resolve(price, quantity_kwh))
    }

    pub fn valid(&self, zones: Option<&ZoneSchedule>) -> bool {
        let nonnegative = |value: f64| value.is_finite() && value >= 0.0;
        if self.credit_cap.is_some_and(|cap| match cap {
            NetMeteringCreditCap::BankKwh { kwh } => !nonnegative(kwh),
            NetMeteringCreditCap::ProductionPercent { percent } => !(0.0..=100.0).contains(&percent),
            NetMeteringCreditCap::ArchivedLoadPercent { value } => !nonnegative(value),
        }) || self.minimum.is_some_and(|minimum| match minimum {
            NetMeteringMinimum::AnnualCharge { amount } => !nonnegative(amount),
            NetMeteringMinimum::MonthlyKwh { kwh } => !nonnegative(kwh)
                || self.period != NetMeteringPeriod::Monthly
                || zones.is_some_and(|z| z.zone_prices.len() != 1 || z.rows.iter().flatten().any(|&code| code != 1)),
        }) {
            return false;
        }
        if self.zone_rates.is_empty() { return true; }
        let Some(zones) = zones else { return false; };
        zones.zone_prices.len() == self.zone_rates.len()
            && zones.zone_prices.iter().all(|price| price.is_finite() && *price >= 0.0)
            && self.zone_rates.iter().all(|rate| {
                rate.tiers.first().is_some_and(|first| first[0] == 0.0)
                    && rate.tiers.windows(2).all(|pair| pair[0][0] < pair[1][0])
                    && rate.tiers.iter().flatten().all(|value| value.is_finite() && *value >= 0.0)
                    && rate.applied_rate.is_finite() && rate.applied_rate >= 0.0
                    && rate.unit_scale.is_finite() && rate.unit_scale > 0.0
            })
    }
}

impl Tariff {
    pub fn for_run(&self, annual_load_kwh: f64, installed_kwp: f64) -> Self {
        let mut tariff = self.clone();
        if let Some(rule) = &self.catalog_import_rate {
            tariff.import_price = rule.resolve(self.import_price, annual_load_kwh);
        }
        if let Some(rule) = &self.catalog_base_charge {
            tariff.fixed_per_month = rule.resolve(self.fixed_per_month, annual_load_kwh);
        }
        if let (Some(rule), ExportCompensation::Fixed { price }) = (&self.catalog_export_rate, &mut tariff.export) {
            *price = rule.resolve(*price, installed_kwp);
        }
        tariff
    }
}

/// Rate zones per hour: rows of 12 months × 24 hours (288 slots, zero-based month × 24 + hour),
/// a row selected per weekday, zone codes (1-based) selecting a price.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ZoneSchedule {
    /// Row index for each weekday in .NET order: Sunday = 0 … Saturday = 6.
    pub weekday_rows: [usize; 7],
    pub rows: Vec<Vec<u32>>,
    /// Price per zone code (index = code − 1) and its display name.
    pub zone_prices: Vec<f64>,
    #[serde(default)]
    pub zone_names: Vec<String>,
    /// Source offset in minutes, preserved; not applied by the hourly adapter.
    #[serde(default)]
    pub time_plus_minutes: Option<i64>,
    /// The original encoded payload (Base64 of UTF-16LE JSON).
    #[serde(default)]
    pub raw_encoded: String,
}

impl ZoneSchedule {
    /// Zone code at a weekday (0 = Monday … 6 = Sunday), zero-based month and hour.
    pub fn zone(&self, weekday_mon0: u32, month0: u32, hour: u32) -> Option<u32> {
        let dotnet = ((weekday_mon0 + 1) % 7) as usize;
        let row = self.rows.get(*self.weekday_rows.get(dotnet)?)?;
        row.get((month0 * 24 + hour) as usize).copied()
    }
    pub fn price(&self, weekday_mon0: u32, month0: u32, hour: u32) -> Option<f64> {
        let z = self.zone(weekday_mon0, month0, hour)?;
        self.zone_prices.get(z.checked_sub(1)? as usize).copied()
    }
}

impl Default for Tariff {
    fn default() -> Self {
        Tariff { name: "Flat tariff".into(), currency: "EUR".into(), import_price: 0.30, tou: vec![], export: ExportCompensation::Fixed { price: 0.08 }, net_metering: None,
                 fixed_per_month: 0.0, demand_charge_per_kw_month: 0.0, demand_minimum: None, capacity: None, holidays: None, import_escalation_pct: 2.0, export_escalation_pct: 0.0, consumer_rates: vec![], zones: None, catalog_ref: None, export_catalog_ref: None, catalog_import_rate: None, catalog_base_charge: None, catalog_export_rate: None,
                 export_changes: vec![], phases: vec![], dynamic: None, spot: None }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Loan { pub amount: f64, pub rate_pct: f64, pub years: u32 }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Economics {
    pub horizon_years: u32,
    pub discount_rate_pct: f64,
    /// Investment: fixed part + per kWp DC + per kWh of battery.
    pub cost_fixed: f64,
    pub cost_per_kwp: f64,
    pub cost_per_battery_kwh: f64,
    /// Operation and maintenance, % of investment per year (escalated with `om_escalation_pct`).
    pub om_pct_of_investment: f64,
    pub om_escalation_pct: f64,
    /// Replacements: (year, cost). Defaults: inverters in year 13, battery in year 12.
    pub inverter_replacement_year: u32,
    pub inverter_replacement_cost: f64,
    pub battery_replacement_year: u32,
    pub battery_replacement_cost: f64,
    /// PV output degradation per year, %.
    pub degradation_pct_per_year: f64,
    pub subsidy: f64,
    /// Single annuity loan (kept for older projects); financed together with `loans`.
    pub loan: Option<Loan>,
    /// Further loans: annuity, equal principal or bullet.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loans: Vec<LoanTerms>,
    /// Grants and production bonuses over time.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub incentives: Vec<Incentive>,
    /// VAT, income tax and depreciation (disabled by default).
    #[serde(default, skip_serializing_if = "Taxes::is_default")]
    pub tax: Taxes,
    /// Dated follow-up investments and replacements beyond the inverter and battery.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub follow_ups: Vec<FollowUpInvestment>,
    /// Operation and maintenance by component, added to the percentage-of-investment O&M.
    #[serde(default, skip_serializing_if = "ComponentOm::is_default")]
    pub component_om: ComponentOm,
}

impl Default for Economics {
    fn default() -> Self {
        Economics { horizon_years: 20, discount_rate_pct: 4.0, cost_fixed: 1500.0, cost_per_kwp: 1100.0, cost_per_battery_kwh: 450.0,
                    om_pct_of_investment: 1.0, om_escalation_pct: 2.0, inverter_replacement_year: 13, inverter_replacement_cost: 0.0,
                    battery_replacement_year: 12, battery_replacement_cost: 0.0, degradation_pct_per_year: 0.4, subsidy: 0.0, loan: None,
                    loans: vec![], incentives: vec![], tax: Taxes::default(), follow_ups: vec![], component_om: ComponentOm::default() }
    }
}

// ---------------------------------------------------------------- variants

/// A named snapshot of the design (everything except variants and customer data).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Variant {
    pub id: String,
    pub name: String,
    pub created_unix: i64,
    pub design: serde_json::Value,
}
