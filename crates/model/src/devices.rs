// SPDX-License-Identifier: GPL-3.0-or-later
//! Protection device selection for the PV plant (ELEC-010). Deterministic rules after common
//! IEC 60364-7-712 and IEC 62548 practice; see `docs/electrical-protection.md` for the sources.
//! The output is a design suggestion: ratings must be confirmed against local rules and the
//! manufacturer documents of the selected equipment.
use crate::derive::{cold_open_circuit_voltage, module_level_unit_count};
use crate::equipment::RcdType;
use crate::phases::{storage_key, PhaseConnection};
use crate::plant::{physical_strings, Coupling, StringGroup};
use crate::Project;
use serde::Serialize;

/// Standard string-fuse ratings, A.
pub const FUSE_RATINGS_A: [f64; 7] = [10.0, 12.0, 15.0, 16.0, 20.0, 25.0, 32.0];
/// Standard AC circuit-breaker ratings, A (the list continues with [`AC_BREAKER_LARGE_A`]).
pub const AC_BREAKER_RATINGS_A: [f64; 12] = [10.0, 13.0, 16.0, 20.0, 25.0, 32.0, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0];
pub const AC_BREAKER_LARGE_A: [f64; 9] = [160.0, 200.0, 250.0, 315.0, 400.0, 500.0, 630.0, 800.0, 1000.0];
/// Switch-disconnector current classes, A.
pub const ISOLATOR_RATINGS_A: [f64; 16] = [16.0, 20.0, 25.0, 32.0, 40.0, 50.0, 63.0, 80.0, 100.0, 125.0, 160.0, 200.0, 250.0, 315.0, 400.0, 630.0];
/// DC voltage classes, V.
pub const DC_VOLTAGE_CLASSES_V: [f64; 5] = [600.0, 800.0, 1000.0, 1100.0, 1500.0];
/// AC SPD maximum continuous operating voltage classes, V.
pub const AC_SPD_UC_V: [f64; 4] = [275.0, 320.0, 385.0, 440.0];
/// Fuse range as multiples of the module short-circuit current.
pub const FUSE_MIN_FACTOR: f64 = 1.5;
pub const FUSE_MAX_FACTOR: f64 = 2.4;
/// Strings in parallel on one tracker from which string fuses are required.
pub const FUSE_MIN_PARALLEL_STRINGS: u32 = 3;
pub const ISOLATOR_CURRENT_FACTOR: f64 = 1.25;
pub const AC_BREAKER_FACTOR: f64 = 1.25;
pub const SPD_DC_UC_FACTOR: f64 = 1.2;
pub const SPD_AC_UC_FACTOR: f64 = 1.1;
pub const RCD_RESIDUAL_MA: f64 = 30.0;

const EPS: f64 = 1e-9;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceKind { StringFuse, DcIsolator, SpdDc, AcBreaker, Rcd, SpdAc }

#[derive(Debug, Clone, Serialize)]
pub struct Device {
    pub kind: DeviceKind,
    pub unit_id: String,
    pub unit_name: String,
    /// Zero-based MPPT input (first input of an interconnected tracker) for DC devices.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mppt: Option<usize>,
    pub quantity: u32,
    /// Selected standard rating; None when the rule leaves no standard device.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rated_a: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rated_v: Option<f64>,
    /// Bounds the rule derived the rating from.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_a: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_a: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_v: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub poles: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rcd_type: Option<RcdType>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub residual_ma: Option<f64>,
    /// Language-neutral designation used as the BOM model text.
    pub designation: String,
    /// False when no standard device satisfies the rule (the design needs attention).
    pub ok: bool,
    pub basis: &'static str,
    pub note: String,
}

/// Smallest standard rating that is at least `minimum`.
pub fn next_rating(list: &[f64], minimum: f64) -> Option<f64> {
    list.iter().copied().find(|&r| r + EPS >= minimum)
}

/// String fuses are required with three or more strings in parallel on one tracker.
pub fn fuse_required(parallel_strings: u32) -> bool { parallel_strings >= FUSE_MIN_PARALLEL_STRINGS }

/// Smallest standard fuse with 1.5·Isc ≤ In ≤ 2.4·Isc and In ≤ the module's maximum series fuse.
pub fn string_fuse_rating(isc_a: f64, max_series_fuse_a: Option<f64>) -> Option<f64> {
    FUSE_RATINGS_A.iter().copied().find(|&r| {
        r + EPS >= FUSE_MIN_FACTOR * isc_a && r <= FUSE_MAX_FACTOR * isc_a + EPS && max_series_fuse_a.is_none_or(|m| r <= m + EPS)
    })
}

/// Next standard AC breaker size at least 1.25 × the inverter's maximum AC current.
pub fn ac_breaker_rating(max_ac_current_a: f64) -> Option<f64> {
    let need = AC_BREAKER_FACTOR * max_ac_current_a;
    next_rating(&AC_BREAKER_RATINGS_A, need).or_else(|| next_rating(&AC_BREAKER_LARGE_A, need))
}

/// Maximum AC line current of an inverter, A, from its line-to-neutral voltage. A three-phase
/// inverter is balanced.
pub fn ac_current(pac_w: f64, phases: u32, v_ln: f64) -> f64 {
    pac_w / (f64::from(if phases == 3 { 3 } else { 1 }) * v_ln)
}

/// Line-to-neutral voltage of an inverter's AC side; a three-phase rating of 300 V or more is read as line-to-line.
fn line_to_neutral(v_ac: Option<f64>, phases: u32, grid_v: f64) -> f64 {
    match v_ac.filter(|v| *v > 0.0) {
        Some(v) if phases == 3 && v >= 300.0 => v / 3.0_f64.sqrt(),
        Some(v) => v,
        None => grid_v,
    }
}

#[derive(Default)]
struct TrackerStats { strings: u32, isc_a: f64, string_isc_a: f64, voc_v: f64, max_fuse_a: Option<f64> }

fn tracker_stats(p: &Project, groups: &[&StringGroup]) -> TrackerStats {
    let owned: Vec<StringGroup> = groups.iter().map(|g| (*g).clone()).collect();
    let mut t = TrackerStats::default();
    for chain in physical_strings(&owned) {
        let copies = owned[chain[0]].strings;
        let (mut voc, mut isc): (f64, Option<f64>) = (0.0, None);
        for &i in &chain {
            let g = &owned[i];
            let Some(m) = p.arrays.iter().find(|a| a.id == g.array_id).and_then(|a| p.library.module(&a.module_id.value)) else { continue };
            let cap = |v: f64| g.optimizer.as_ref().map_or(v, |o| v.min(o.output_max_v));
            voc += f64::from(g.modules_per_string) * cap(cold_open_circuit_voltage(m, p.simulation.cold_voltage_temperature_c));
            let current = g.optimizer.as_ref().map_or(m.i_sc, |o| o.output_max_a);
            isc = Some(isc.map_or(current, |c| c.min(current)));
            t.max_fuse_a = match (t.max_fuse_a, m.max_series_fuse_a) { (Some(a), Some(b)) => Some(a.min(b)), (a, b) => a.or(b) };
        }
        t.strings += copies;
        t.string_isc_a = t.string_isc_a.max(isc.unwrap_or(0.0));
        t.isc_a += isc.unwrap_or(0.0) * f64::from(copies);
        t.voc_v = t.voc_v.max(voc);
    }
    t
}

fn blank(kind: DeviceKind, unit_id: &str, unit_name: &str, basis: &'static str) -> Device {
    Device { kind, unit_id: unit_id.into(), unit_name: unit_name.into(), mppt: None, quantity: 1, rated_a: None, rated_v: None,
        min_a: None, max_a: None, min_v: None, poles: None, rcd_type: None, residual_ma: None, designation: String::new(), ok: true, basis, note: String::new() }
}

fn amps(a: f64) -> String { format!("{a:.0} A") }

pub fn select(p: &Project) -> Vec<Device> {
    let electrical = crate::derive::electrical(p);
    let mut out = vec![];
    for unit in &electrical.inverters {
        let Some(inv) = p.library.inverter(&unit.inverter_id) else { continue };
        let micro = module_level_unit_count(inv, unit);
        if micro.is_none() { dc_devices(p, unit, &mut out); }
        let count = micro.map_or(1.0, f64::from);
        let connection = p.ac_phases.connection(&unit.id);
        let phases = match connection { PhaseConnection::ThreePhase => 3, c if c.single_phase().is_some() => 1, _ => inv.phases.unwrap_or(p.grid.phases) };
        let v_ln = line_to_neutral(inv.v_ac, phases, p.grid.voltage_v);
        let current = ac_current(inv.pac_max_w * count, phases, v_ln);
        ac_devices(&unit.id, &unit.name, current, phases, v_ln, inv.rcd_type, inv.transformer == Some(false), micro.is_some(), &mut out);
    }
    for (i, bank) in p.storage_banks().enumerate() {
        let Coupling::AcCoupled { battery_inverter_id } = &bank.coupling else { continue };
        let Some(b) = p.library.battery_inverter(battery_inverter_id) else { continue };
        let key = storage_key(i);
        let phases = match p.ac_phases.connection(&key) { PhaseConnection::ThreePhase => 3, c if c.single_phase().is_some() => 1, _ => p.grid.phases };
        let current = ac_current(b.p_ac_max_w, phases, p.grid.voltage_v);
        ac_devices(&key, &format!("{} {}", b.manufacturer, b.model), current, phases, p.grid.voltage_v, RcdType::TypeA, false, false, &mut out);
    }
    out
}

fn dc_devices(p: &Project, unit: &crate::plant::InverterUnit, out: &mut Vec<Device>) {
    let mut trackers: Vec<Vec<usize>> = unit.interconnected.iter().filter(|g| !g.is_empty()).cloned().collect();
    for mi in 0..unit.mppts.len() { if !trackers.iter().any(|g| g.contains(&mi)) { trackers.push(vec![mi]); } }
    trackers.sort_by_key(|g| g[0]);
    let (mut unit_isc, mut unit_voc, mut unit_poles, mut used) = (0.0_f64, 0.0_f64, 0, 0u32);
    for members in &trackers {
        let groups: Vec<&StringGroup> = members.iter().filter_map(|&m| unit.mppts.get(m)).flatten().collect();
        if groups.is_empty() { continue; }
        let t = tracker_stats(p, &groups);
        if t.strings == 0 { continue; }
        used += 1;
        unit_isc = unit_isc.max(t.isc_a);
        unit_voc = unit_voc.max(t.voc_v);
        unit_poles += 2 * members.len() as u32;
        let voc_class = next_rating(&DC_VOLTAGE_CLASSES_V, t.voc_v);
        if fuse_required(t.strings) {
            let mut d = blank(DeviceKind::StringFuse, &unit.id, &unit.name, "IEC 62548: 1.5·Isc ≤ In ≤ 2.4·Isc, In ≤ module maximum series fuse; required with 3 or more parallel strings");
            d.mppt = Some(members[0]);
            d.quantity = 2 * t.strings;
            d.min_a = Some(FUSE_MIN_FACTOR * t.string_isc_a);
            d.max_a = Some(t.max_fuse_a.map_or(FUSE_MAX_FACTOR * t.string_isc_a, |m| m.min(FUSE_MAX_FACTOR * t.string_isc_a)));
            d.min_v = Some(t.voc_v);
            d.rated_v = voc_class;
            d.rated_a = string_fuse_rating(t.string_isc_a, t.max_fuse_a);
            d.ok = d.rated_a.is_some() && voc_class.is_some();
            d.designation = match (d.rated_a, voc_class) {
                (Some(a), Some(v)) => format!("gPV fuse {}, {v:.0} V DC", amps(a)),
                _ => "gPV fuse (no standard rating fits)".into(),
            };
            if d.rated_a.is_none() { d.note = "No standard fuse rating lies between 1.5·Isc and 2.4·Isc within the module's maximum series fuse; check the module datasheet or reduce the parallel strings.".into(); }
            out.push(d);
        }
        let mut spd = blank(DeviceKind::SpdDc, &unit.id, &unit.name, "CLC/TS 50539-12: type 2 SPD with Ucpv ≥ 1.2 × maximum string Voc; recommended after a lightning-risk assessment");
        spd.mppt = Some(members[0]);
        let uc = next_rating(&DC_VOLTAGE_CLASSES_V, SPD_DC_UC_FACTOR * t.voc_v);
        spd.min_v = Some(SPD_DC_UC_FACTOR * t.voc_v);
        spd.rated_v = uc;
        spd.ok = uc.is_some();
        spd.designation = uc.map_or("SPD type 2 DC (no standard class fits)".into(), |v| format!("SPD type 2 DC, Ucpv {v:.0} V"));
        out.push(spd);
    }
    if used > 0 {
        let mut d = blank(DeviceKind::DcIsolator, &unit.id, &unit.name, "IEC 60364-7-712 / IEC 62548: PV array DC switch-disconnector, In ≥ 1.25·Isc and Un ≥ maximum string Voc");
        d.min_a = Some(ISOLATOR_CURRENT_FACTOR * unit_isc);
        d.min_v = Some(unit_voc);
        d.rated_a = next_rating(&ISOLATOR_RATINGS_A, ISOLATOR_CURRENT_FACTOR * unit_isc);
        d.rated_v = next_rating(&DC_VOLTAGE_CLASSES_V, unit_voc);
        d.poles = Some(unit_poles);
        d.ok = d.rated_a.is_some() && d.rated_v.is_some();
        d.designation = match (d.rated_a, d.rated_v) {
            (Some(a), Some(v)) => format!("DC switch-disconnector {}, {v:.0} V DC, {unit_poles}-pole", amps(a)),
            _ => "DC switch-disconnector (no standard class fits)".into(),
        };
        d.note = "Omit when the inverter integrates a DC disconnect with these ratings.".into();
        out.push(d);
    }
}

#[allow(clippy::too_many_arguments)]
fn ac_devices(key: &str, name: &str, current_a: f64, phases: u32, v_ln: f64, rcd: RcdType, transformerless: bool, micro: bool, out: &mut Vec<Device>) {
    let poles = if phases == 3 { 4 } else { 2 };
    let rating = ac_breaker_rating(current_a);
    let mut breaker = blank(DeviceKind::AcBreaker, key, name, "IEC 60364-7-712 / IEC 60364-4-43: AC breaker at the next standard size ≥ 1.25 × maximum inverter AC current");
    breaker.min_a = Some(AC_BREAKER_FACTOR * current_a);
    breaker.rated_a = rating;
    breaker.poles = Some(poles);
    breaker.ok = rating.is_some();
    breaker.designation = rating.map_or("AC circuit breaker (above the standard list)".into(), |a| format!("AC circuit breaker {}, {poles}-pole", amps(a)));
    if micro { breaker.note = "Sized for the whole group of microinverters; split it into branch circuits within the manufacturer's unit limit.".into(); }
    out.push(breaker);
    let mut r = blank(DeviceKind::Rcd, key, name, "IEC 60364-7-712 (712.531.3.101): type B unless the inverter excludes DC fault currents on the AC side; otherwise type A");
    r.rcd_type = Some(rcd);
    r.residual_ma = Some(RCD_RESIDUAL_MA);
    r.rated_a = rating;
    r.poles = Some(poles);
    r.ok = rating.is_some();
    let class = match rcd { RcdType::TypeA => "A", RcdType::TypeB => "B" };
    r.designation = format!("RCD type {class}, {RCD_RESIDUAL_MA:.0} mA, {}, {poles}-pole", rating.map_or("above the standard list".into(), amps));
    if rcd == RcdType::TypeA && transformerless {
        r.note = "Transformerless inverter with type A selected: confirm the inverter excludes DC fault currents (residual-current monitoring to IEC 62109-2) or set the inverter's RCD type to type B.".into();
    }
    out.push(r);
    let mut spd = blank(DeviceKind::SpdAc, key, name, "IEC 60364-5-53: type 2 SPD with Uc ≥ 1.1 × U0; recommended after a lightning-risk assessment");
    let need = SPD_AC_UC_FACTOR * v_ln;
    spd.min_v = Some(need);
    spd.rated_v = next_rating(&AC_SPD_UC_V, need);
    spd.poles = Some(poles);
    spd.ok = spd.rated_v.is_some();
    spd.designation = spd.rated_v.map_or("SPD type 2 AC (no standard class fits)".into(), |v| format!("SPD type 2 AC, Uc {v:.0} V, {poles}-pole"));
    out.push(spd);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuse_is_required_from_three_strings() {
        assert!(!fuse_required(1) && !fuse_required(2));
        assert!(fuse_required(3) && fuse_required(10));
    }

    #[test]
    fn fuse_rating_boundaries() {
        // Isc 10 A: range 15..24 A, smallest standard value is 15 A (lower bound inclusive).
        assert_eq!(string_fuse_rating(10.0, None), Some(15.0));
        // Isc 9.99 A: 14.985..23.976 -> 15 A; Isc 10.01 A: 15.015.. -> 16 A.
        assert_eq!(string_fuse_rating(9.99, None), Some(15.0));
        assert_eq!(string_fuse_rating(10.01, None), Some(16.0));
        // Isc 10 A upper bound 24 A: a 25 A fuse is never chosen when 15 A fits.
        assert_eq!(string_fuse_rating(13.33, None), Some(20.0));
        // Isc 10.6 A (generic 400 W module): 15.9..25.44 -> 16 A.
        assert_eq!(string_fuse_rating(10.6, None), Some(16.0));
        // Module maximum series fuse limits the choice, and may exclude every standard rating.
        assert_eq!(string_fuse_rating(10.6, Some(20.0)), Some(16.0));
        assert_eq!(string_fuse_rating(10.6, Some(15.0)), None);
        // 32 A is the largest standard rating: Isc 21.4 A needs >= 32.1 A.
        assert_eq!(string_fuse_rating(21.3, None), Some(32.0));
        assert_eq!(string_fuse_rating(21.4, None), None);
        // 2.4·Isc must still cover the smallest standard value: Isc 3 A needs 4.5..7.2 A.
        assert_eq!(string_fuse_rating(3.0, None), None);
        assert_eq!(string_fuse_rating(4.2, None), Some(10.0));
    }

    #[test]
    fn ac_breaker_rating_boundaries() {
        assert_eq!(ac_breaker_rating(8.0), Some(10.0)); // 10.0 exactly
        assert_eq!(ac_breaker_rating(8.01), Some(13.0));
        assert_eq!(ac_breaker_rating(10.4), Some(13.0)); // 13.0 exactly
        assert_eq!(ac_breaker_rating(10.41), Some(16.0));
        assert_eq!(ac_breaker_rating(100.0), Some(125.0));
        assert_eq!(ac_breaker_rating(100.01), Some(160.0));
        assert_eq!(ac_breaker_rating(1000.0), None);
    }

    #[test]
    fn ac_current_per_phase_count() {
        assert!((ac_current(5000.0, 1, 230.0) - 21.739).abs() < 1e-3);
        assert!((ac_current(10_000.0, 3, 230.0) - 14.493).abs() < 1e-3);
        // A three-phase inverter rated 400 V line-to-line is 230.94 V to neutral.
        assert!((line_to_neutral(Some(400.0), 3, 230.0) - 230.94).abs() < 1e-2);
        assert_eq!(line_to_neutral(Some(230.0), 3, 230.0), 230.0);
        assert_eq!(line_to_neutral(None, 1, 240.0), 240.0);
    }

    #[test]
    fn standard_classes_round_up() {
        assert_eq!(next_rating(&ISOLATOR_RATINGS_A, 25.0), Some(25.0));
        assert_eq!(next_rating(&ISOLATOR_RATINGS_A, 25.01), Some(32.0));
        assert_eq!(next_rating(&DC_VOLTAGE_CLASSES_V, 1000.0), Some(1000.0));
        assert_eq!(next_rating(&DC_VOLTAGE_CLASSES_V, 1000.1), Some(1100.0));
        assert_eq!(next_rating(&DC_VOLTAGE_CLASSES_V, 1500.1), None);
    }

    #[test]
    fn plant_selection_follows_the_rules() {
        let mut p = Project::new("p", "p", 48.0, 11.0);
        p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(8.0)).unwrap();
        // Three parallel strings on one MPPT need fuses; each string gets one fuse per pole.
        let unit = crate::derive::electrical(&p).inverters[0].clone();
        let mut manual = crate::plant::Electrical { manual: true, inverters: vec![unit] };
        manual.inverters[0].mppts = vec![vec![StringGroup { array_id: "array-1".into(), modules_per_string: 8, strings: 3, series_chain: None, optimizer: None }]];
        p.electrical = manual;
        let devices = select(&p);
        let fuse = devices.iter().find(|d| d.kind == DeviceKind::StringFuse).unwrap();
        assert_eq!((fuse.quantity, fuse.rated_a), (6, Some(16.0)));
        let iso = devices.iter().find(|d| d.kind == DeviceKind::DcIsolator).unwrap();
        // 3 × 10.6 A × 1.25 = 39.75 A -> 40 A; Voc cold of 8 modules is below 600 V.
        assert_eq!(iso.rated_a, Some(40.0));
        assert!(iso.rated_v.is_some_and(|v| v >= iso.min_v.unwrap()));
        // Two strings: no fuses.
        p.electrical.inverters[0].mppts[0][0].strings = 2;
        assert!(select(&p).iter().all(|d| d.kind != DeviceKind::StringFuse));
        // The default RCD is type A; the inverter's explicit field selects type B.
        assert!(select(&p).iter().any(|d| d.kind == DeviceKind::Rcd && d.rcd_type == Some(RcdType::TypeA)));
        let id = p.electrical.inverters[0].inverter_id.clone();
        p.library.inverters.iter_mut().find(|i| i.id == id).unwrap().rcd_type = RcdType::TypeB;
        assert!(select(&p).iter().any(|d| d.kind == DeviceKind::Rcd && d.rcd_type == Some(RcdType::TypeB)));
    }
}
