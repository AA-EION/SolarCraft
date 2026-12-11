// SPDX-License-Identifier: GPL-3.0-or-later
//! Hourly state of the optional cell-level battery models (STO-003): the KiBaM wells, the ageing
//! damage counter and the equivalent-circuit pack. Model definitions and literature are documented
//! in `solarcraft_model::cellmodel`.
use solarcraft_model::cellmodel::{CellModel, Ecm, LeadAcid, RateModel};
use solarcraft_model::equipment::BatterySpec;

pub(crate) struct CellState {
    model: CellModel,
    /// Nominal pack energy, Wh, and nominal pack voltage, V.
    e_cap: f64,
    v_nom: f64,
    /// KiBaM wells, Wh (total stored energy above empty split into available and bound charge).
    y1: f64,
    y2: f64,
    /// Equivalent circuit pack: cells in series, pack resistance (ohm), pack capacity (Ah).
    series: f64,
    r_pack: f64,
    pack_ah: f64,
    /// Turning-point half-cycle counting of the state of charge.
    last_soc: f64,
    anchor_soc: f64,
    direction: i8,
    damage: f64,
    /// Total stored energy after the previous hour, Wh.
    last_total: f64,
    /// Resistance multiplier from the temperature model (1 without it) and the dynamic polarisation
    /// voltage of the optional RC element: `v_rc` in volts (positive in the discharge direction),
    /// `r1_pack` ohms and `tau_s` seconds; parallel strings of cells.
    r_scale: f64,
    /// Multiplier of the cycle damage from the temperature model (1 without it).
    ageing_scale: f64,
    parallel: f64,
    r1_pack: f64,
    tau_s: f64,
    v_rc: f64,
}

impl CellState {
    pub(crate) fn new(model: &CellModel, spec: &BatterySpec, e_cap: f64, stored_wh: f64) -> Self {
        let v_nom = spec.cells.as_ref().map_or(spec.nominal_voltage_v, |c| c.pack_voltage()).max(1.0);
        let soc = (stored_wh / e_cap).clamp(0.0, 1.0);
        let (mut series, mut r_pack, mut pack_ah) = (1.0, 0.0, e_cap / v_nom);
        if let CellModel::Ecm(ecm) = model {
            let mean_ocv = (ecm.ocv(0.2) + ecm.ocv(0.5) + ecm.ocv(0.8)) / 3.0;
            series = f64::from(ecm.series_cells.unwrap_or(0)).max(if ecm.series_cells.is_some() { 1.0 } else { (v_nom / mean_ocv).round().max(1.0) });
            let parallel = (pack_ah / ecm.cell_capacity_ah).max(1.0);
            r_pack = ecm.r_cell_mohm / 1000.0 * series / parallel;
            pack_ah = parallel * ecm.cell_capacity_ah;
        }
        let c = match model { CellModel::LeadAcid(LeadAcid { rate: RateModel::Kibam { c, .. }, .. }) => *c, _ => 1.0 };
        let parallel = (pack_ah / match model { CellModel::Ecm(ecm) => ecm.cell_capacity_ah, _ => 1.0 }).max(1.0);
        Self { model: model.clone(), e_cap, v_nom, y1: c * stored_wh, y2: (1.0 - c) * stored_wh, series, r_pack, pack_ah,
            last_soc: soc, anchor_soc: soc, direction: 0, damage: 0.0, last_total: stored_wh,
            r_scale: 1.0, ageing_scale: 1.0, parallel, r1_pack: 0.0, tau_s: 0.0, v_rc: 0.0 }
    }

    /// Add a first-order RC polarisation element (equivalent-circuit model only).
    pub(crate) fn with_rc(mut self, rc: &solarcraft_model::cellmodel::RcElement) -> Self {
        if self.ecm().is_some() {
            self.r1_pack = rc.r1_mohm / 1000.0 * self.series / self.parallel;
            self.tau_s = rc.tau_s();
        }
        self
    }

    pub(crate) fn set_resistance_scale(&mut self, scale: f64) { self.r_scale = scale; }
    /// Cycle damage multiplier for the next hours (cell temperature effect).
    pub(crate) fn set_ageing_scale(&mut self, scale: f64) { self.ageing_scale = scale; }

    /// Advance the polarisation voltage over a step of `step_h` hours at the mean net discharge power
    /// `net_discharge_w` of the step (negative while charging).
    pub(crate) fn step_rc(&mut self, net_discharge_w: f64, soc: f64, step_h: f64) {
        let Some(e) = self.ecm() else { return };
        if self.r1_pack <= 0.0 || self.tau_s <= 0.0 { return; }
        let current = net_discharge_w / (self.series * e.ocv(soc)).max(1.0);
        let a = (-step_h * 3600.0 / self.tau_s).exp();
        self.v_rc = self.v_rc * a + current * self.r1_pack * (1.0 - a);
    }

    /// Present polarisation voltage, V.
    #[cfg(test)]
    pub(crate) fn polarisation_v(&self) -> f64 { self.v_rc }

    fn lead(&self) -> Option<&LeadAcid> { if let CellModel::LeadAcid(l) = &self.model { Some(l) } else { None } }
    fn ecm(&self) -> Option<&Ecm> { if let CellModel::Ecm(e) = &self.model { Some(e) } else { None } }

    /// Cell-side efficiency of a charge at terminal power `p_w` and state of charge `soc` (fraction).
    /// `base` is the battery's constant cell efficiency, used by the equivalent circuit as the
    /// coulombic part before the I²R loss.
    pub(crate) fn charge_efficiency(&self, soc: f64, p_w: f64) -> f64 {
        if let Some(l) = self.lead() { return l.charge_efficiency(soc); }
        let Some(e) = self.ecm() else { return 1.0 };
        let (v, r, p) = (self.series * e.ocv(soc) - self.v_rc, self.r_pack * self.r_scale, p_w.abs());
        if p <= 0.0 || r <= 0.0 { return e.coulombic_efficiency; }
        let i = (-v + (v * v + 4.0 * r * p).sqrt()) / (2.0 * r);
        (e.coulombic_efficiency * v * i / p).clamp(0.5, 1.0)
    }

    /// Cell-side efficiency of a discharge delivering terminal power `p_w`.
    pub(crate) fn discharge_efficiency(&self, soc: f64, p_w: f64) -> f64 {
        if let Some(l) = self.lead() {
            let factor = match &l.rate {
                RateModel::Peukert { exponent, rated_hours } => {
                    let rated_current = self.pack_ah / rated_hours;
                    let current = p_w.abs() / self.v_nom;
                    if rated_current > 0.0 && current > 0.0 { (current / rated_current).powf(exponent - 1.0).clamp(0.9, 3.0) } else { 1.0 }
                }
                RateModel::Kibam { .. } => 1.0,
            };
            return l.discharge_efficiency / factor;
        }
        let Some(e) = self.ecm() else { return 1.0 };
        let (v, r, p) = (self.series * e.ocv(soc) - self.v_rc, self.r_pack * self.r_scale, p_w.abs());
        if p <= 0.0 || r <= 0.0 { return e.coulombic_efficiency; }
        let disc = v * v - 4.0 * r * p;
        if disc < 0.0 { return 0.5; }
        let i = (v - disc.sqrt()) / (2.0 * r);
        (e.coulombic_efficiency * (1.0 - i * r / v)).clamp(0.5, 1.0)
    }

    /// Terminal charge power the model allows, W, given the battery's own limit.
    pub(crate) fn charge_limit(&self, soc: f64, limit_w: f64) -> f64 {
        match &self.model {
            CellModel::LeadAcid(l) => {
                let mut p = limit_w * l.charge_power_fraction(soc);
                if let RateModel::Kibam { c, k_per_h } = &l.rate { p = p.min(self.kibam_charge_max(*c, *k_per_h)); }
                p
            }
            CellModel::Ecm(e) => {
                let i = e.max_charge_c * self.pack_ah;
                limit_w.min((self.series * e.ocv(soc) - self.v_rc) * i + self.r_pack * self.r_scale * i * i)
            }
        }
    }

    pub(crate) fn discharge_limit(&self, soc: f64, limit_w: f64) -> f64 {
        match &self.model {
            CellModel::LeadAcid(l) => match &l.rate {
                RateModel::Kibam { c, k_per_h } => limit_w.min(self.kibam_discharge_max(*c, *k_per_h)),
                RateModel::Peukert { .. } => limit_w,
            },
            CellModel::Ecm(e) => {
                let i = e.max_discharge_c * self.pack_ah;
                limit_w.min(((self.series * e.ocv(soc) - self.v_rc) * i - self.r_pack * self.r_scale * i * i).max(0.0))
            }
        }
    }

    fn kibam_terms(&self, c: f64, k: f64) -> (f64, f64) {
        let e = (-k).exp();
        (e, 1.0 - e + c * (k - 1.0 + e))
    }

    /// Largest constant discharge power over the next hour that keeps the available well non-negative
    /// (Manwell and McGowan, 1993), W.
    fn kibam_discharge_max(&self, c: f64, k: f64) -> f64 {
        let (e, den) = self.kibam_terms(c, k);
        let y0 = self.y1 + self.y2;
        ((k * self.y1 * e + y0 * k * c * (1.0 - e)) / den).max(0.0)
    }

    /// Largest constant charge power over the next hour that keeps the available well within its capacity, W.
    fn kibam_charge_max(&self, c: f64, k: f64) -> f64 {
        let (e, den) = self.kibam_terms(c, k);
        let y0 = self.y1 + self.y2;
        (-(-k * c * self.e_cap + k * self.y1 * e + y0 * k * c * (1.0 - e)) / den).max(0.0)
    }

    /// Advance the state by one hour. `total_wh` is the stored energy above empty at the end of the
    /// hour (hardware floor included).
    pub(crate) fn step(&mut self, total_wh: f64) {
        let net_discharge = self.last_total - total_wh;
        if let Some(LeadAcid { rate: RateModel::Kibam { c, k_per_h }, .. }) = self.lead().cloned() {
            let (e, _) = self.kibam_terms(c, k_per_h);
            let y0 = self.y1 + self.y2;
            let g = (k_per_h - 1.0 + e) / k_per_h;
            let y1 = self.y1 * e + (y0 * k_per_h * c - net_discharge) * (1.0 - e) / k_per_h - net_discharge * c * g;
            let y2 = self.y2 * e + y0 * (1.0 - c) * (1.0 - e) - net_discharge * (1.0 - c) * g;
            self.y1 = y1.clamp(0.0, c * self.e_cap);
            self.y2 = y2.clamp(0.0, (1.0 - c) * self.e_cap);
        }
        self.last_total = total_wh;
        let soc = (total_wh / self.e_cap).clamp(0.0, 1.0);
        if self.lead().is_some() { self.count_cycles(soc); }
        self.last_soc = soc;
    }

    /// Turning-point half-cycle count: every reversal closes a half cycle whose depth is the swing
    /// since the previous turning point; each one consumes `0.5 / N(depth)` of the life.
    fn count_cycles(&mut self, soc: f64) {
        let Some(lead) = self.lead().cloned() else { return };
        let diff = soc - self.last_soc;
        if diff.abs() < 1e-9 { return; }
        let dir = if diff > 0.0 { 1 } else { -1 };
        if self.direction == 0 { self.direction = dir; return; }
        if dir != self.direction {
            let depth = (self.last_soc - self.anchor_soc).abs();
            if depth >= 0.01 { self.damage += 0.5 * self.ageing_scale / lead.cycles_to_failure(depth); }
            self.anchor_soc = self.last_soc;
            self.direction = dir;
        }
    }

    /// Remaining capacity, % of nominal: lead-acid is at end of life (80 %) when the damage reaches 1.
    pub(crate) fn remaining_capacity_pct(&self) -> f64 { 100.0 * (1.0 - 0.2 * self.damage.min(5.0)) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use solarcraft_model::cellmodel::{CellModel, Ecm, LeadAcid, RateModel};

    fn lead(rate: RateModel) -> LeadAcid {
        LeadAcid { rate, charge_efficiency_low_soc: 0.9, charge_efficiency_full: 0.7, efficiency_taper_start_pct: 80.0, discharge_efficiency: 0.95,
            absorption_start_pct: 80.0, float_charge_fraction: 0.05, cycles_at_full_dod: 400.0, wohler_exponent: 1.2 }
    }
    fn state(model: CellModel, soc: f64) -> CellState {
        let spec = BatterySpec::generic_lfp(10.0);
        CellState::new(&model, &spec, 10_000.0, soc * 10_000.0)
    }

    #[test]
    fn peukert_penalises_high_discharge_power_and_charge_efficiency_falls_near_full() {
        let s = state(CellModel::LeadAcid(lead(RateModel::Peukert { exponent: 1.25, rated_hours: 20.0 })), 0.6);
        // 500 W is the 20-hour rate of a 10 kWh pack: no penalty; ten times the power costs 10^0.25.
        assert!((s.discharge_efficiency(0.6, 500.0) - 0.95).abs() < 0.01);
        assert!((s.discharge_efficiency(0.6, 5000.0) - 0.95 / 10f64.powf(0.25)).abs() < 0.01);
        assert_eq!((s.charge_efficiency(0.5, 1000.0), s.charge_efficiency(1.0, 1000.0)), (0.9, 0.7));
        assert!((s.charge_efficiency(0.9, 1000.0) - 0.8).abs() < 1e-12);
        // Absorption: the charge power falls to the float share at full charge.
        assert_eq!(s.charge_limit(0.5, 4000.0), 4000.0);
        assert!((s.charge_limit(1.0, 4000.0) - 200.0).abs() < 1e-9);
    }

    #[test]
    fn kibam_available_well_limits_a_long_discharge_and_recovers_at_rest() {
        let mut s = state(CellModel::LeadAcid(lead(RateModel::Kibam { c: 0.3, k_per_h: 0.5 })), 1.0);
        let full = s.discharge_limit(1.0, 1e9);
        assert!((full - 3525.0).abs() < 5.0, "{full}");
        // Discharge 1.5 kW for two hours, then rest.
        let mut total = 10_000.0;
        for _ in 0..2 { total -= 1500.0; s.step(total); }
        let tired = s.discharge_limit(total / 10_000.0, 1e9);
        assert!(tired < full * 0.8, "{tired}");
        for _ in 0..8 { s.step(total); }
        assert!(s.discharge_limit(total / 10_000.0, 1e9) > tired * 1.15);
        // The wells always hold the stored energy.
        assert!((s.y1 + s.y2 - total).abs() < 1e-6, "{} {} {total}", s.y1, s.y2);
    }

    #[test]
    fn woehler_ageing_favours_shallow_cycles_per_energy_and_counts_turning_points() {
        let throughput_damage = |depth: f64, cycles: usize| {
            let mut s = state(CellModel::LeadAcid(lead(RateModel::Peukert { exponent: 1.2, rated_hours: 20.0 })), 1.0);
            let (mut moved, mut soc) = (0.0, 1.0f64);
            for _ in 0..cycles {
                for target in [1.0 - depth, 1.0] { while (soc - target).abs() > 1e-9 { let step = (target - soc).clamp(-0.1, 0.1); soc += step; moved += step.abs(); s.step(soc * 10_000.0); } }
            }
            (s.damage, moved)
        };
        let (deep, deep_moved) = throughput_damage(1.0, 4);
        let (shallow, shallow_moved) = throughput_damage(0.2, 20);
        assert!((deep_moved - 8.0).abs() < 1e-6 && (shallow_moved - 8.0).abs() < 1e-6);
        // Four 100 % cycles use 4 / 400 of the life minus the final half cycle still open.
        assert!(deep > 0.007 && deep < 0.011, "{deep}");
        assert!(shallow < deep * 0.85, "shallow {shallow} deep {deep}");
        let aged = state(CellModel::LeadAcid(lead(RateModel::Peukert { exponent: 1.2, rated_hours: 20.0 })), 1.0);
        assert_eq!(aged.remaining_capacity_pct(), 100.0);
    }

    #[test]
    fn rc_polarisation_settles_to_the_ohmic_drop_at_hourly_steps_and_lags_at_short_steps() {
        let ecm = Ecm { ocv_soc: vec![[0.0, 3.0], [0.5, 3.6], [1.0, 4.2]], cell_capacity_ah: 20.0, r_cell_mohm: 2.0, max_charge_c: 0.5, max_discharge_c: 1.0,
            coulombic_efficiency: 0.995, series_cells: None };
        let rc = solarcraft_model::cellmodel::RcElement { r1_mohm: 1.0, c1_kf: 20.0 }; // tau = 20 s
        let build = || state(CellModel::Ecm(ecm.clone()), 0.5).with_rc(&rc);
        let (mut hourly, mut short) = (build(), build());
        let r1_pack = hourly.r1_pack;
        let i = 5000.0 / (hourly.series * 3.6);
        hourly.step_rc(5000.0, 0.5, 1.0);
        short.step_rc(5000.0, 0.5, 10.0 / 3600.0);
        assert!((hourly.polarisation_v() - i * r1_pack).abs() < 1e-9 * i * r1_pack);
        assert!((short.polarisation_v() - i * r1_pack * (1.0 - (-0.5f64).exp())).abs() < 1e-9);
        // The polarisation voltage lowers the discharge efficiency and raises the charge-side voltage drop.
        let fresh = build();
        assert!(hourly.discharge_efficiency(0.5, 5000.0) < fresh.discharge_efficiency(0.5, 5000.0));
        hourly.step_rc(-5000.0, 0.5, 1.0);
        assert!(hourly.polarisation_v() < 0.0);
        // Cold cells: a larger resistance scale costs efficiency.
        let mut cold = build();
        cold.set_resistance_scale(2.0);
        assert!(cold.discharge_efficiency(0.5, 5000.0) < fresh.discharge_efficiency(0.5, 5000.0));
    }

    #[test]
    fn equivalent_circuit_loses_more_at_high_power_and_limits_current_by_c_rate() {
        let ecm = Ecm { ocv_soc: vec![[0.0, 3.0], [0.5, 3.6], [1.0, 4.2]], cell_capacity_ah: 20.0, r_cell_mohm: 2.0, max_charge_c: 0.5, max_discharge_c: 1.0,
            coulombic_efficiency: 0.995, series_cells: None };
        let s = state(CellModel::Ecm(ecm), 0.5);
        assert_eq!(s.series, 57.0);
        let (low, high) = (s.discharge_efficiency(0.5, 500.0), s.discharge_efficiency(0.5, 5000.0));
        assert!(low > high && high > 0.97 && low < 0.995, "{low} {high}");
        let (cl, ch) = (s.charge_efficiency(0.5, 500.0), s.charge_efficiency(0.5, 5000.0));
        assert!(cl > ch && ch > 0.97, "{cl} {ch}");
        // 1C discharge of a 48.8 Ah pack at about 205 V open circuit: roughly 10 kW minus the I2R drop; 0.5C charge half of it.
        let (dis, chg) = (s.discharge_limit(0.5, 1e9), s.charge_limit(0.5, 1e9));
        assert!(dis > 9000.0 && dis < 10_000.0 && chg > 4800.0 && chg < 5200.0, "{dis} {chg}");
        assert!(s.discharge_limit(0.5, 3000.0) == 3000.0);
    }
}
