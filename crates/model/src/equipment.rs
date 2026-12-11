// SPDX-License-Identifier: GPL-3.0-or-later
//! Equipment records. The same schema is used for user-authored items,
//! imports and catalog items (brief: "works identically"). Generic items are
//! SolarCraft's own illustrative defaults, not real products.
use serde::{Deserialize, Serialize};
use solarcraft_pv::diode::{self, Datasheet, DeSotoRef};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provenance { Generic, User, Imported, Catalog }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModuleSpec {
    #[serde(default)]
    pub catalog_ref: Option<crate::plant::CatalogRef>,
    pub id: String,
    pub manufacturer: String,
    pub model: String,
    pub provenance: Provenance,
    pub technology: String,
    pub cells_in_series: u32,
    pub length_m: f64,
    pub width_m: f64,
    pub v_oc: f64,
    pub i_sc: f64,
    pub v_mp: f64,
    pub i_mp: f64,
    /// A/K
    pub alpha_sc: f64,
    /// V/K
    pub beta_voc: f64,
    /// %/K
    pub gamma_pmp: f64,
    /// Fitted CEC six-parameter model (set by [`ModuleSpec::fit`]).
    pub model_params: Option<ModelParams>,
    /// Maximum system voltage, V (limits string Voc together with the inverter).
    #[serde(default)]
    pub max_system_voltage_v: Option<f64>,
    /// Number of bypass diodes (substrings) and their forward voltage, V.
    #[serde(default)]
    pub bypass_diodes: Option<u32>,
    #[serde(default)]
    pub bypass_diode_voltage_v: Option<f64>,
    #[serde(default)]
    pub half_cell: bool,
    /// Voc increase before stabilisation (fraction), applied in the cold-voltage check.
    #[serde(default)]
    pub voc_initial_increase: Option<f64>,
    /// Only transformer inverters may be used with this module.
    #[serde(default)]
    pub requires_transformer_inverter: bool,
    #[serde(default)]
    pub nameplate_w: Option<f64>,
    #[serde(default)]
    pub description: String,
    /// Rear/front efficiency ratio for bifacial modules.
    #[serde(default)]
    pub bifaciality: Option<f64>,
    /// Second (low-irradiance) datasheet operating point at 25 °C.
    #[serde(default)]
    pub low_light: Option<LowLightPoint>,
    #[serde(default)]
    pub thickness_m: Option<f64>,
    #[serde(default)]
    pub weight_kg: Option<f64>,
    /// Source-specific values kept verbatim whose meaning is not yet verified (not used in calculations).
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub unverified: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    pub datasheet_ref: String,
    /// Maximum series (reverse-current) overcurrent protection rating, A, when the datasheet gives one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_series_fuse_a: Option<f64>,
    /// Incidence angle modifier of this module; wins over the project setting when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub iam: Option<crate::IamModel>,
}

/// A datasheet operating point at reduced irradiance (cell temperature 25 °C).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LowLightPoint { pub irradiance_w_m2: f64, pub v_mp: f64, pub i_mp: f64, pub v_oc: f64, pub i_sc: f64 }

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelParams {
    pub i_l_ref: f64, pub i_o_ref: f64, pub r_s: f64, pub r_sh_ref: f64, pub a_ref: f64, pub adjust: f64,
    pub fit_exact: bool, pub fit_acceptable: bool, pub pmp_rel_err: f64, pub gamma_abs_err: f64, pub beta_voc_abs_err: f64,
    /// Relative error of the fitted model's MPP power at the datasheet low-light point (when given).
    #[serde(default)]
    pub low_light_pmp_rel_err: Option<f64>,
}

impl ModuleSpec {
    pub fn pmp_stc(&self) -> f64 { self.v_mp * self.i_mp }
    pub fn area(&self) -> f64 { self.length_m * self.width_m }
    /// Cell count as a catalog declares it (half-cell modules count each half cell).
    pub fn declared_cells(&self) -> u32 {
        if self.half_cell { self.cells_in_series.saturating_mul(2) } else { self.cells_in_series }
    }

    pub fn datasheet(&self) -> Datasheet {
        Datasheet { v_oc: self.v_oc, i_sc: self.i_sc, v_mp: self.v_mp, i_mp: self.i_mp, alpha_sc: self.alpha_sc, beta_voc: self.beta_voc, cells_in_series: self.cells_in_series, gamma_pmp: self.gamma_pmp }
    }
    /// Fit the electrical model from datasheet values (CEC six-parameter method).
    pub fn fit(&mut self) -> Result<(), String> {
        let d = self.datasheet();
        let (p, r) = diode::fit_cec(&d).map_err(|e| format!("cannot fit module {}: {e:?}", self.id))?;
        self.model_params = Some(ModelParams {
            i_l_ref: p.i_l_ref, i_o_ref: p.i_o_ref, r_s: p.r_s, r_sh_ref: p.r_sh_ref, a_ref: p.a_ref, adjust: p.adjust,
            fit_exact: r.exact, fit_acceptable: r.acceptable(&d), pmp_rel_err: r.pmp_rel_err, gamma_abs_err: r.gamma_abs_err, beta_voc_abs_err: r.beta_voc_abs_err,
            low_light_pmp_rel_err: None,
        });
        // Check the fit against the datasheet's low-irradiance point, when it has a usable one.
        if let (Some(ll), Some(dp)) = (self.low_light.clone(), self.desoto()) {
            let p_sheet = ll.v_mp * ll.i_mp;
            if ll.irradiance_w_m2 > 0.0 && p_sheet > 0.0 {
                let p_model = diode::calcparams_desoto(ll.irradiance_w_m2, 25.0, &dp).mpp().2;
                if let Some(mp) = self.model_params.as_mut() { mp.low_light_pmp_rel_err = Some(p_model / p_sheet - 1.0); }
            }
        }
        Ok(())
    }
    /// Empirical part-load model from the STC and low-irradiance datasheet points, when both are usable.
    pub fn empirical(&self) -> Option<solarcraft_pv::empirical::EmpiricalRef> {
        let ll = self.low_light.as_ref()?;
        solarcraft_pv::empirical::EmpiricalRef::new(solarcraft_pv::empirical::EmpiricalPoints {
            v_oc: self.v_oc, i_sc: self.i_sc, v_mp: self.v_mp, i_mp: self.i_mp,
            g_part: ll.irradiance_w_m2, v_oc_part: ll.v_oc, i_sc_part: ll.i_sc, v_mp_part: ll.v_mp, i_mp_part: ll.i_mp,
            beta_voc: self.beta_voc, alpha_sc: self.alpha_sc, gamma: self.gamma_pmp / 100.0,
        }, self.desoto()?)
    }
    pub fn desoto(&self) -> Option<DeSotoRef> {
        self.model_params.as_ref().map(|m| DeSotoRef { alpha_sc: self.alpha_sc, a_ref: m.a_ref, i_l_ref: m.i_l_ref, i_o_ref: m.i_o_ref, r_sh_ref: m.r_sh_ref, r_s: m.r_s, eg_ref: 1.121, d_eg_dt: -0.0002677, adjust: m.adjust })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InverterSpec {
    #[serde(default)]
    pub catalog_ref: Option<crate::plant::CatalogRef>,
    pub id: String,
    pub manufacturer: String,
    pub model: String,
    pub provenance: Provenance,
    /// Maximum AC output, W.
    pub pac_max_w: f64,
    /// Nominal (European/CEC-like) efficiency used by the PVWatts curve.
    pub eta_nominal: f64,
    pub mppt_v_min: f64,
    pub mppt_v_max: f64,
    pub v_dc_max: f64,
    pub mppt_count: u32,
    /// Maximum input current per MPPT, A.
    pub i_max_per_mppt: f64,
    /// Night tare consumption, W.
    pub night_w: f64,
    /// Maximum DC input power, W (None: no separate DC limit).
    #[serde(default)]
    pub pdc_max_w: Option<f64>,
    /// Part-load efficiency curve: (P_dc / P_dc,nominal, efficiency) knots, ascending.
    /// When absent the PVWatts curve with `eta_nominal` is used.
    #[serde(default)]
    pub efficiency_curve: Vec<[f64; 2]>,
    /// DC battery port of a hybrid inverter.
    #[serde(default)]
    pub battery_port: Option<BatteryPort>,
    /// Per-input limits when the MPP trackers differ (expanded: one entry per tracker).
    /// Empty: every tracker uses the inverter-level window and current.
    #[serde(default)]
    pub inputs: Vec<MpptInput>,
    /// DC power the efficiency curve's load fractions refer to, W (default: pac_max_w / eta_nominal).
    #[serde(default)]
    pub pdc_nominal_w: Option<f64>,
    #[serde(default)]
    pub v_dc_nominal: Option<f64>,
    #[serde(default)]
    pub phases: Option<u32>,
    #[serde(default)]
    pub standby_w: Option<f64>,
    #[serde(default)]
    pub transformer: Option<bool>,
    /// Inverter start threshold, W DC (source "minimum feed-in power").
    #[serde(default)]
    pub start_power_w: Option<f64>,
    /// Efficiency change per 100 V deviation from `v_dc_nominal`. PV*SOL catalog
    /// records encode a relative loss magnitude, sometimes with a negative sign.
    #[serde(default)]
    pub eta_change_per_100v: Option<f64>,
    /// Catalog MPP adaptation efficiencies in the 20% and 100% fields.
    #[serde(default)]
    pub mpp_matching: Option<[f64; 2]>,
    /// MPPT interconnection rule: 0 none allowed, 1 any, 2 none or all.
    #[serde(default)]
    pub mppt_interconnection: Option<u32>,
    /// Aggregate DC operating and short-circuit current limits, A.
    #[serde(default)]
    pub i_dc_max: Option<f64>,
    #[serde(default)]
    pub i_sc_dc_max: Option<f64>,
    /// Physical DC input connectors (string inputs).
    #[serde(default)]
    pub dc_connectors: Option<u32>,
    #[serde(default)]
    pub v_ac: Option<f64>,
    /// Module-level conversion: modules served by one unit (1, 2 or 4). Every unit has its own
    /// MPP tracker, so string mismatch and string voltage windows do not apply; the per-unit
    /// input limits, DC/AC limits and efficiency curve do.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modules_per_unit: Option<u32>,
    /// Residual-current device type the installation needs upstream of this inverter. `TypeA`
    /// (default) states that the inverter excludes DC fault currents on the AC side.
    #[serde(default, skip_serializing_if = "RcdType::is_default")]
    pub rcd_type: RcdType,
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub unverified: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    pub datasheet_ref: String,
    /// Efficiency curves at up to three DC voltages (ELEC-007), see [`VoltageEfficiency`]. When
    /// present they replace the single curve and the linear voltage correction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voltage_efficiency: Option<VoltageEfficiency>,
    /// The inverter can form the AC grid in an outage. Absent: only inverters with a battery port can.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid_forming: Option<bool>,
    /// AC output limit over ambient temperature: (°C, W) points in ascending temperature, linear
    /// between them, the first power below the first point and no output above the last (the
    /// highest operating temperature). Empty: `pac_max_w` at every temperature. Points may exceed
    /// `pac_max_w` (maximum power available at low temperature, PVsyst `PMaxOUT` at `TPMax`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub temperature_derating: Vec<[f64; 2]>,
}

/// Part-load efficiency curves at up to three DC voltages, in the form of the CEC and Sandia
/// inverter tests (minimum, nominal and maximum MPP voltage). The efficiency at an operating point
/// interpolates linearly in the DC voltage between the curves and is held at the outer curve outside
/// the voltage range. Each curve is `(P_dc / P_dc,nominal, efficiency)` with ascending load.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoltageEfficiency {
    pub curves: Vec<VoltageCurve>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VoltageCurve {
    pub v_dc: f64,
    pub curve: Vec<[f64; 2]>,
}

impl VoltageEfficiency {
    pub fn valid(&self) -> bool {
        (1..=3).contains(&self.curves.len())
            && self.curves.windows(2).all(|w| w[1].v_dc > w[0].v_dc)
            && self.curves.iter().all(|c| c.v_dc > 0.0 && !c.curve.is_empty()
                && c.curve.windows(2).all(|w| w[1][0] > w[0][0]) && c.curve.iter().all(|k| k[0] > 0.0 && (0.0..=1.0).contains(&k[1])))
    }

    /// Curves from the CEC/Sandia inverter test: efficiencies at the load fractions 10, 20, 30, 50, 75 and
    /// 100 % of the rated AC power for the minimum, nominal and maximum MPP voltage. `pac_over_pdc_nominal`
    /// is the rated AC power over the DC power the efficiency curve's load axis refers to
    /// (`InverterSpec::pdc_nominal_w`), so the AC load fractions become DC load fractions
    /// `f * P_ac / (eta * P_dc,nominal)`.
    pub fn from_cec_test(voltages: [f64; 3], efficiencies: [[f64; 6]; 3], pac_over_pdc_nominal: f64) -> Option<Self> {
        const LOAD: [f64; 6] = [0.1, 0.2, 0.3, 0.5, 0.75, 1.0];
        let curves: Vec<VoltageCurve> = voltages.iter().zip(&efficiencies).map(|(&v_dc, eta)| {
            let mut curve: Vec<[f64; 2]> = LOAD.iter().zip(eta).filter(|(_, e)| **e > 0.0).map(|(f, e)| [f * pac_over_pdc_nominal / e, *e]).collect();
            curve.sort_by(|a, b| a[0].total_cmp(&b[0]));
            curve.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-9);
            VoltageCurve { v_dc, curve }
        }).collect();
        let result = Self { curves };
        result.valid().then_some(result)
    }

    /// Efficiency at a load fraction and a DC voltage.
    pub fn efficiency(&self, load: f64, v_dc: f64) -> f64 {
        let at = |c: &VoltageCurve| curve_efficiency(&c.curve, load);
        let (first, last) = (&self.curves[0], &self.curves[self.curves.len() - 1]);
        if v_dc <= first.v_dc { return at(first); }
        if v_dc >= last.v_dc { return at(last); }
        let upper = self.curves.partition_point(|c| c.v_dc < v_dc);
        let (lo, hi) = (&self.curves[upper - 1], &self.curves[upper]);
        let t = (v_dc - lo.v_dc) / (hi.v_dc - lo.v_dc);
        at(lo) + t * (at(hi) - at(lo))
    }
}

/// Residual-current device type (IEC 60755 classification).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RcdType { #[default] TypeA, TypeB }

impl RcdType { pub fn is_default(&self) -> bool { *self == RcdType::TypeA } }

/// Limits of one MPP tracker input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MpptInput {
    pub v_min: f64,
    pub v_max: f64,
    /// Maximum operating input current, A.
    pub i_max: f64,
    /// Maximum short-circuit current the input accepts, A.
    #[serde(default)]
    pub i_sc_max: Option<f64>,
    /// Maximum DC power on this input, W.
    #[serde(default)]
    pub p_max_w: Option<f64>,
}

/// DC battery input of a hybrid inverter.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatteryPort {
    pub v_min: f64,
    pub v_max: f64,
    pub p_charge_max_w: f64,
    pub p_discharge_max_w: f64,
    /// DC/DC conversion efficiency between the PV bus and the battery
    /// (used when no part-load curve is given, and by the simple battery model).
    pub dc_dc_efficiency: f64,
    /// Part-load efficiency of the DC/DC stage: (P / `p_rated_w`, efficiency) knots,
    /// ascending load. Empty: the constant `dc_dc_efficiency`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub efficiency_curve: Vec<[f64; 2]>,
    /// Power the curve's load fractions refer to, W (default: the charge limit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p_rated_w: Option<f64>,
}

impl BatteryPort {
    /// DC/DC efficiency at a transfer of `w` watts (linear between knots, held flat outside them).
    pub fn efficiency(&self, w: f64) -> f64 {
        let c = &self.efficiency_curve;
        if c.is_empty() { return self.dc_dc_efficiency; }
        let x = w.abs() / self.p_rated_w.unwrap_or(self.p_charge_max_w).max(1e-9);
        if x <= c[0][0] { return c[0][1]; }
        for k in c.windows(2) {
            if x <= k[1][0] { return k[0][1] + (k[1][1] - k[0][1]) * (x - k[0][0]) / (k[1][0] - k[0][0]).max(1e-12); }
        }
        c[c.len() - 1][1]
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Chemistry { Lfp, Nmc, LeadAcid, Other }

/// A battery unit (pack or modular system with its BMS).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatterySpec {
    #[serde(default)]
    pub catalog_ref: Option<crate::plant::CatalogRef>,
    pub id: String,
    pub manufacturer: String,
    pub model: String,
    pub provenance: Provenance,
    pub chemistry: Chemistry,
    pub capacity_kwh: f64,
    pub nominal_voltage_v: f64,
    /// Hardware SOC limits, % of nominal capacity.
    pub soc_min_pct: f64,
    pub soc_max_pct: f64,
    pub p_charge_max_kw: f64,
    pub p_discharge_max_kw: f64,
    /// DC round-trip efficiency of the cells/BMS.
    pub roundtrip_efficiency: f64,
    pub self_discharge_pct_per_month: f64,
    /// Full equivalent cycles to 80 % remaining capacity.
    pub cycle_life: f64,
    /// Cell or block data behind the pack (detailed model).
    #[serde(default)]
    pub cells: Option<BatteryCells>,
    /// Built-in converter of an integrated battery system (AC or DC side).
    #[serde(default)]
    pub converter: Option<Converter>,
    #[serde(default, skip_serializing_if = "serde_json::Map::is_empty")]
    pub unverified: serde_json::Map<String, serde_json::Value>,
    #[serde(default)]
    pub datasheet_ref: String,
    /// Optional cell-level model (lead-acid KiBaM/Peukert with ageing, or Li-ion equivalent circuit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell_model: Option<crate::cellmodel::CellModel>,
}

/// Cells (or blocks) of a pack: `series` × `parallel` per string, `strings` in parallel.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatteryCells {
    pub chemistry_code: Option<u32>,
    pub cell_voltage_v: f64,
    pub series: u32,
    pub parallel: u32,
    #[serde(default = "one")]
    pub strings: u32,
    /// Internal resistance per cell, Ω.
    pub internal_resistance_ohm: f64,
    /// (discharge time h, capacity Ah) per cell, ascending time.
    pub capacity_ah_by_hours: Vec<[f64; 2]>,
    /// (depth of discharge %, cycles to end of life).
    pub cycles_by_dod: Vec<[f64; 2]>,
}
fn one() -> u32 { 1 }

impl BatteryCells {
    /// Pack nominal voltage, V.
    pub fn pack_voltage(&self) -> f64 { self.cell_voltage_v * self.series as f64 }
    /// Pack resistance, Ω (series cells add, parallel cells and strings divide).
    pub fn pack_resistance(&self) -> f64 { self.internal_resistance_ohm * self.series as f64 / (self.parallel.max(1) * self.strings.max(1)) as f64 }
    /// Capacity at a discharge time (h), Ah per cell, interpolated in log(time).
    pub fn capacity_ah(&self, hours: f64) -> f64 {
        let k = &self.capacity_ah_by_hours;
        if k.is_empty() { return 0.0; }
        if hours <= k[0][0] { return k[0][1]; }
        for w in k.windows(2) {
            if hours <= w[1][0] { let t = (hours.ln() - w[0][0].ln()) / (w[1][0].ln() - w[0][0].ln()); return w[0][1] + t * (w[1][1] - w[0][1]); }
        }
        k[k.len() - 1][1]
    }
    /// Pack energy at the 10-hour rate, kWh.
    pub fn energy_kwh(&self) -> f64 { self.pack_voltage() * self.capacity_ah(10.0) * (self.parallel.max(1) * self.strings.max(1)) as f64 / 1000.0 }
    /// Cycles to end of life at a depth of discharge (%), interpolated.
    pub fn cycles_at(&self, dod_pct: f64) -> Option<f64> {
        let k = &self.cycles_by_dod;
        if k.is_empty() { return None; }
        if dod_pct <= k[0][0] { return Some(k[0][1]); }
        for w in k.windows(2) { if dod_pct <= w[1][0] { let t = (dod_pct - w[0][0]) / (w[1][0] - w[0][0]); return Some(w[0][1] + t * (w[1][1] - w[0][1])); } }
        Some(k[k.len() - 1][1])
    }
}

/// Power converter of an integrated battery system.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Converter {
    pub p_rated_w: f64,
    pub p_charge_max_w: f64,
    pub p_discharge_max_w: f64,
    /// (P / P_rated, efficiency) knots.
    pub efficiency_curve: Vec<[f64; 2]>,
    #[serde(default)]
    pub standby_w: f64,
}

/// A bidirectional battery inverter on the AC bus (AC coupling).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BatteryInverterSpec {
    #[serde(default)]
    pub catalog_ref: Option<crate::plant::CatalogRef>,
    pub id: String,
    pub manufacturer: String,
    pub model: String,
    pub provenance: Provenance,
    pub p_ac_max_w: f64,
    /// (P / P_rated, efficiency) knots; used in both directions.
    pub efficiency_curve: Vec<[f64; 2]>,
    pub standby_w: f64,
    /// Battery-side limits: voltage window and maximum current.
    #[serde(default)]
    pub battery_v_min: Option<f64>,
    #[serde(default)]
    pub battery_v_max: Option<f64>,
    #[serde(default)]
    pub battery_i_max: Option<f64>,
    #[serde(default)]
    pub datasheet_ref: String,
    /// Forms the AC grid in an outage. Absent: yes (battery inverters are backup-capable).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub grid_forming: Option<bool>,
}

/// A backup generator with its fuel-rate curve.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GeneratorSpec {
    #[serde(default)]
    pub catalog_ref: Option<crate::plant::CatalogRef>,
    pub id: String,
    pub manufacturer: String,
    pub model: String,
    pub provenance: Provenance,
    /// Rated and maximum apparent power, VA (real power assumes unity power factor).
    pub rated_va: f64,
    pub max_va: f64,
    pub phases: u32,
    pub voltage_v: f64,
    /// (load fraction of rated, fuel per hour) knots; the fuel volume unit comes from the source.
    pub fuel_curve: Vec<[f64; 2]>,
    #[serde(default)]
    pub fuel_unit: String,
    #[serde(default)]
    pub datasheet_ref: String,
}

impl GeneratorSpec {
    /// Fuel per hour at a delivered power (W); zero when idle.
    pub fn fuel_rate(&self, p_w: f64) -> f64 {
        if p_w <= 0.0 { return 0.0; }
        let x = p_w / self.rated_va;
        let k = &self.fuel_curve;
        if k.is_empty() { return 0.0; }
        if k.len() == 1 || x <= k[0][0] { return k[0][1]; }
        for w in k.windows(2) { if x <= w[1][0] { let t = (x - w[0][0]) / (w[1][0] - w[0][0]); return w[0][1] + t * (w[1][1] - w[0][1]); } }
        let n = k.len(); let (a, b) = (k[n - 2], k[n - 1]);
        b[1] + (x - b[0]) * (b[1] - a[1]) / (b[0] - a[0]).max(1e-9)
    }
}

/// Interpolate an efficiency curve at a load fraction (0 at zero load, flat beyond the last knot).
pub fn curve_efficiency(curve: &[[f64; 2]], x: f64) -> f64 {
    if curve.is_empty() || x <= 0.0 { return 0.0; }
    let mut prev = [0.0, 0.0];
    for k in curve {
        if x <= k[0] { let t = if k[0] > prev[0] { (x - prev[0]) / (k[0] - prev[0]) } else { 1.0 }; return prev[1] + t * (k[1] - prev[1]); }
        prev = *k;
    }
    prev[1]
}

impl InverterSpec {
    /// DC rating such that eta_nominal · pdc0 = pac_max (PVWatts convention).
    pub fn pdc0_w(&self) -> f64 { self.pac_max_w / self.eta_nominal }

    /// Limits of MPP tracker `i` (0-based).
    pub fn input(&self, i: usize) -> MpptInput {
        self.inputs.get(i).cloned().unwrap_or(MpptInput { v_min: self.mppt_v_min, v_max: self.mppt_v_max, i_max: self.i_max_per_mppt, i_sc_max: None, p_max_w: None })
    }

    /// Module-level units: 1, 2 or 4 modules per unit.
    pub fn module_level(&self) -> Option<u32> { self.modules_per_unit.filter(|m| matches!(m, 1 | 2 | 4)) }

    /// `n` identical units operated as one aggregate: AC and DC ratings, night and standby
    /// consumption scale with the count; the efficiency curve (load fractions) does not change.
    /// The per-unit start threshold is not scaled: it is applied to each unit before aggregation.
    pub fn scaled(&self, n: f64) -> Self {
        let mut s = self.clone();
        s.pac_max_w *= n;
        s.night_w *= n;
        s.pdc_max_w = s.pdc_max_w.map(|v| v * n);
        s.pdc_nominal_w = Some(self.pdc_nominal_w.unwrap_or_else(|| self.pdc0_w()) * n);
        s.standby_w = s.standby_w.map(|v| v * n);
        s.start_power_w = None;
        for point in &mut s.temperature_derating { point[1] *= n; }
        s
    }

    /// AC output limit at an ambient temperature, W.
    pub fn ac_limit_at(&self, ambient_c: f64) -> f64 {
        let pts = &self.temperature_derating;
        let (Some(first), Some(last)) = (pts.first(), pts.last()) else { return self.pac_max_w };
        if ambient_c <= first[0] { return first[1]; }
        if ambient_c > last[0] { return 0.0; }
        pts.windows(2).find(|w| ambient_c <= w[1][0]).map_or(last[1], |w| {
            let span = w[1][0] - w[0][0];
            if span <= 0.0 { w[1][1] } else { w[0][1] + (w[1][1] - w[0][1]) * (ambient_c - w[0][0]) / span }
        })
    }

    /// The temperature derating points are finite, ascending in temperature and non-negative.
    pub fn temperature_derating_valid(&self) -> bool {
        self.temperature_derating.iter().all(|p| p[0].is_finite() && p[1].is_finite() && (-60.0..=120.0).contains(&p[0]) && p[1] >= 0.0 && p[1] <= 2.0 * self.pac_max_w)
            && self.temperature_derating.windows(2).all(|w| w[0][0] < w[1][0])
    }

    pub fn generic(pac_kw: f64) -> Self {
        let large = pac_kw > 30.0;
        let mppt = if pac_kw <= 6.0 { 2 } else if pac_kw <= 15.0 { 3 } else if pac_kw <= 30.0 { 4 } else { 6 };
        InverterSpec {
            id: format!("generic-inv-{pac_kw}kw"),
            manufacturer: "Generic".into(),
            model: format!("string inverter {pac_kw} kW"),
            provenance: Provenance::Generic,
            pac_max_w: pac_kw * 1000.0,
            eta_nominal: 0.965,
            mppt_v_min: if large { 200.0 } else { 160.0 },
            mppt_v_max: if large { 1000.0 } else { 850.0 },
            v_dc_max: if large { 1100.0 } else { 1000.0 },
            mppt_count: mppt,
            // ≤ 6 kW: one string per MPPT; larger: two (and more for > 30 kW).
            i_max_per_mppt: if large { 40.0 } else if pac_kw > 6.0 { 32.0 } else { 16.0 },
            night_w: 1.0,
            pdc_max_w: None,
            efficiency_curve: vec![],
            battery_port: None,
            inputs: vec![], pdc_nominal_w: None, v_dc_nominal: None, phases: None, standby_w: None, transformer: None, unverified: Default::default(),
            catalog_ref: None, start_power_w: None, eta_change_per_100v: None, mpp_matching: None, mppt_interconnection: None, i_dc_max: None, i_sc_dc_max: None, dc_connectors: None, v_ac: None,
            modules_per_unit: None, rcd_type: RcdType::TypeA, datasheet_ref: String::new(), voltage_efficiency: None, grid_forming: None,
            temperature_derating: vec![],
        }
    }

    /// SolarCraft's generic hybrid inverter (illustrative values, not a real product).
    pub fn generic_hybrid(pac_kw: f64) -> Self {
        let mut i = InverterSpec::generic(pac_kw);
        i.id = format!("generic-hybrid-{pac_kw}kw");
        i.model = format!("hybrid inverter {pac_kw} kW");
        i.mppt_count = 2;
        i.i_max_per_mppt = 16.0;
        i.pdc_max_w = Some(pac_kw * 1500.0);
        i.efficiency_curve = vec![[0.05, 0.90], [0.10, 0.935], [0.20, 0.955], [0.30, 0.965], [0.50, 0.97], [0.75, 0.968], [1.0, 0.965]];
        i.battery_port = Some(BatteryPort { v_min: 90.0, v_max: 500.0, p_charge_max_w: pac_kw * 1000.0, p_discharge_max_w: pac_kw * 1000.0, dc_dc_efficiency: 0.98, efficiency_curve: vec![], p_rated_w: None });
        i
    }

    fn has_pvsol_catalog_curve(&self) -> bool {
        self.catalog_ref.as_ref().is_some_and(|source| source.family == "pvinverter")
    }

    /// Rated DC power for a tracker or group of interconnected tracker inputs.
    pub fn tracker_dc_rating(&self, input_current_a: f64) -> f64 {
        let nominal = self.pdc_nominal_w.unwrap_or_else(|| self.pdc0_w());
        if self.mppt_count <= 1 { return nominal; }
        let total = self.i_dc_max.filter(|value| *value > 0.0)
            .unwrap_or_else(|| (0..self.mppt_count as usize).map(|i| self.input(i).i_max).sum());
        if total > 0.0 { nominal * (input_current_a / total).min(1.0) } else { nominal }
    }

    /// Power received from a PV*SOL catalog MPPT at the inverter's DC terminals.
    pub fn adapted_tracker_dc(&self, pdc_w: f64, tracker_rating: f64) -> f64 {
        let Some([eta20, eta100]) = self.mpp_matching.filter(|_| self.has_pvsol_catalog_curve() && tracker_rating > 0.0)
            else { return pdc_w; };
        let partial_load = (pdc_w / (0.2 * tracker_rating)).clamp(0.0, 1.0);
        let eta = eta100 - 2.0 * (eta100 - eta20) * (1.0 - partial_load);
        pdc_w * eta.clamp(0.0, 1.0)
    }

    /// AC conversion efficiency at a DC input power (W) and DC voltage (V).
    pub fn efficiency_v(&self, pdc_w: f64, v_dc: Option<f64>) -> f64 {
        if let (Some(curves), Some(voltage)) = (&self.voltage_efficiency, v_dc.filter(|v| *v > 0.0)) {
            if pdc_w <= 0.0 { return 0.0; }
            return curves.efficiency(pdc_w / self.pdc_nominal_w.unwrap_or_else(|| self.pdc0_w()), voltage).clamp(0.0, 1.0);
        }
        let mut eta = self.efficiency(pdc_w);
        if let (Some(change), Some(nominal), Some(voltage)) =
            (self.eta_change_per_100v, self.v_dc_nominal, v_dc.filter(|voltage| *voltage > 0.0))
        {
            let deviation = (voltage - nominal).abs() / 100.0;
            if self.has_pvsol_catalog_curve() {
                eta *= 1.0 - deviation * change.abs();
            } else {
                eta -= deviation * change;
            }
        }
        if let Some([lo, hi]) = self.mpp_matching.filter(|_| !self.has_pvsol_catalog_curve()) {
            let nominal = self.pdc_nominal_w.unwrap_or_else(|| self.pdc0_w());
            eta *= if pdc_w < 0.2 * nominal { lo } else { hi };
        }
        eta.clamp(0.0, 1.0)
    }

    /// AC efficiency at a DC input power (W), before clipping.
    pub fn efficiency(&self, pdc_w: f64) -> f64 {
        if pdc_w <= 0.0 { return 0.0; }
        if self.efficiency_curve.is_empty() {
            return solarcraft_pv::inverter::pvwatts_unclipped(pdc_w, self.pdc0_w(), self.eta_nominal, 0.9637) / pdc_w;
        }
        curve_efficiency(&self.efficiency_curve, pdc_w / self.pdc_nominal_w.unwrap_or_else(|| self.pdc0_w()))
    }
}

impl BatterySpec {
    pub fn generic_lfp(kwh: f64) -> Self {
        BatterySpec { id: format!("generic-bat-lfp-{kwh}kwh"), manufacturer: "Generic".into(), model: format!("LFP battery {kwh} kWh"), provenance: Provenance::Generic,
            chemistry: Chemistry::Lfp, capacity_kwh: kwh, nominal_voltage_v: 204.8, soc_min_pct: 5.0, soc_max_pct: 100.0,
            p_charge_max_kw: kwh * 0.5, p_discharge_max_kw: kwh * 0.5, roundtrip_efficiency: 0.95, self_discharge_pct_per_month: 2.0, cycle_life: 6000.0,
            cells: None, converter: None, unverified: Default::default(), datasheet_ref: String::new(), catalog_ref: None, cell_model: None }
    }
}

impl BatteryInverterSpec {
    pub fn generic(kw: f64) -> Self {
        BatteryInverterSpec { id: format!("generic-batinv-{kw}kw"), manufacturer: "Generic".into(), model: format!("battery inverter {kw} kW"), provenance: Provenance::Generic,
            p_ac_max_w: kw * 1000.0, efficiency_curve: vec![[0.05, 0.85], [0.10, 0.91], [0.20, 0.94], [0.50, 0.955], [1.0, 0.95]], standby_w: 5.0, datasheet_ref: String::new(),
            catalog_ref: None, battery_v_min: None, battery_v_max: None, battery_i_max: None, grid_forming: None }
    }
    pub fn efficiency(&self, p_w: f64) -> f64 { curve_efficiency(&self.efficiency_curve, p_w.abs() / self.p_ac_max_w) }
}

pub const GENERIC_INVERTER_SIZES_KW: [f64; 15] = [2.0, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0, 12.0, 15.0, 20.0, 25.0, 30.0, 50.0, 60.0, 100.0];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Library {
    pub modules: Vec<ModuleSpec>,
    pub inverters: Vec<InverterSpec>,
    #[serde(default)]
    pub batteries: Vec<BatterySpec>,
    #[serde(default)]
    pub battery_inverters: Vec<BatteryInverterSpec>,
    #[serde(default)]
    pub generators: Vec<GeneratorSpec>,
    /// Category records (trackers, mounting systems, protection devices, cables, thermal
    /// equipment) pinned from the user library; see `pinned.rs`. Omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pinned_categories: Vec<crate::pinned::PinnedRecord>,
}

impl Library {
    /// SolarCraft's generic defaults (illustrative values, not real products).
    pub fn generic() -> Self {
        let mut m = ModuleSpec {
            id: "generic-mod-400-mono".into(), manufacturer: "Generic".into(), model: "400 W mono 72-cell".into(),
            provenance: Provenance::Generic, technology: "mono-c-Si".into(), cells_in_series: 72, length_m: 2.0, width_m: 1.0,
            v_oc: 48.9, i_sc: 10.6, v_mp: 40.4, i_mp: 9.9, alpha_sc: 0.0053, beta_voc: -0.140, gamma_pmp: -0.36, model_params: None,
            max_system_voltage_v: Some(1000.0), bypass_diodes: Some(3), bypass_diode_voltage_v: None, half_cell: false, bifaciality: None, low_light: None,
            thickness_m: None, weight_kg: None, unverified: Default::default(), datasheet_ref: String::new(),
            catalog_ref: None, voc_initial_increase: None, requires_transformer_inverter: false, nameplate_w: None, description: String::new(), max_series_fuse_a: None, iam: None,
        };
        m.fit().expect("generic module fits");
        Library { modules: vec![m], inverters: vec![], batteries: vec![], battery_inverters: vec![], generators: vec![], pinned_categories: vec![] }
    }
    pub fn module(&self, id: &str) -> Option<&ModuleSpec> { self.modules.iter().find(|m| m.id == id) }
    pub fn inverter(&self, id: &str) -> Option<&InverterSpec> { self.inverters.iter().find(|i| i.id == id) }
    pub fn battery(&self, id: &str) -> Option<&BatterySpec> { self.batteries.iter().find(|i| i.id == id) }
    pub fn generator(&self, id: &str) -> Option<&GeneratorSpec> { self.generators.iter().find(|i| i.id == id) }
    pub fn battery_inverter(&self, id: &str) -> Option<&BatteryInverterSpec> { self.battery_inverters.iter().find(|i| i.id == id) }
    pub fn ensure_inverter(&mut self, inv: InverterSpec) -> String {
        if self.inverter(&inv.id).is_none() { self.inverters.push(inv.clone()); }
        inv.id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_voltage_derating_is_relative_and_symmetric() {
        let mut inverter = InverterSpec::generic(500.0);
        inverter.efficiency_curve = vec![[0.1, 0.98], [1.0, 0.98]];
        inverter.pdc_nominal_w = Some(500_000.0);
        inverter.v_dc_nominal = Some(550.0);
        inverter.catalog_ref = Some(crate::plant::CatalogRef {
            family: "pvinverter".into(), id: "example".into(), version: 1,
            source_sha256: String::new(), dataset: "PVInverters".into(),
        });
        for change in [-0.0015, 0.0015] {
            inverter.eta_change_per_100v = Some(change);
            for voltage in [350.0, 750.0] {
                assert!((inverter.efficiency_v(250_000.0, Some(voltage)) - 0.98 * 0.997).abs() < 1e-12);
            }
            assert_eq!(inverter.efficiency_v(250_000.0, Some(550.0)), 0.98);
        }
    }

    #[test]
    fn catalog_mppt_adaptation_is_at_tracker_dc_terminals() {
        let mut inverter = InverterSpec::generic(20.0);
        inverter.mppt_count = 2;
        inverter.pdc_nominal_w = Some(20_000.0);
        inverter.i_dc_max = Some(40.0);
        inverter.efficiency_curve = vec![[0.05, 0.98], [1.0, 0.98]];
        inverter.mpp_matching = Some([0.94, 0.96]);
        inverter.catalog_ref = Some(crate::plant::CatalogRef {
            family: "pvinverter".into(), id: "example".into(), version: 1,
            source_sha256: String::new(), dataset: "PVInverters".into(),
        });
        let rating = inverter.tracker_dc_rating(10.0);
        assert_eq!(rating, 5_000.0);
        for (input, expected_eta) in [(250.0, 0.93), (500.0, 0.94), (1_000.0, 0.96), (2_000.0, 0.96)] {
            assert!((inverter.adapted_tracker_dc(input, rating) - input * expected_eta).abs() < 1e-12);
        }
        assert_eq!(inverter.efficiency_v(2_000.0, None), 0.98);
        inverter.mppt_count = 1;
        assert_eq!(inverter.tracker_dc_rating(10.0), 20_000.0);
        inverter.catalog_ref = None;
        assert_eq!(inverter.adapted_tracker_dc(2_000.0, rating), 2_000.0);
        assert_eq!(inverter.efficiency_v(2_000.0, None), 0.98 * 0.94);
    }
}
