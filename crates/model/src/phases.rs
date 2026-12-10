// SPDX-License-Identifier: GPL-3.0-or-later
//! AC phase assignment of single-phase inverters and the phase unbalance check.
//!
//! Grid codes such as the German VDE-AR-N 4105 limit the difference between the apparent power
//! fed in on any two phases (4.6 kVA). Unassigned inverters are not counted, so a project without
//! assignments behaves as before.
use crate::Project;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Default limit on the apparent-power difference between phases, VA (VDE-AR-N 4105).
pub const DEFAULT_UNBALANCE_LIMIT_VA: f64 = 4600.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PhaseConnection {
    /// Not assigned: a three-phase inverter feeds all phases evenly; a single-phase one is not counted.
    #[default]
    Auto,
    L1,
    L2,
    L3,
    /// Balanced three-phase connection.
    ThreePhase,
}

impl PhaseConnection {
    pub fn single_phase(self) -> Option<usize> {
        match self { Self::L1 => Some(0), Self::L2 => Some(1), Self::L3 => Some(2), _ => None }
    }
}

/// Phase assignments by inverter unit id (`electrical` unit) or `storage:<n>` for the AC battery
/// inverter of the n-th battery group (primary battery first).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AcPhases {
    /// Allowed apparent-power difference between phases, VA; None uses [`DEFAULT_UNBALANCE_LIMIT_VA`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unbalance_limit_va: Option<f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub assignments: BTreeMap<String, PhaseConnection>,
}

impl AcPhases {
    pub fn is_default(&self) -> bool { self.unbalance_limit_va.is_none() && self.assignments.is_empty() }
    pub fn limit_va(&self) -> f64 { self.unbalance_limit_va.unwrap_or(DEFAULT_UNBALANCE_LIMIT_VA) }
    pub fn connection(&self, key: &str) -> PhaseConnection { self.assignments.get(key).copied().unwrap_or_default() }
}

pub fn storage_key(index: usize) -> String { format!("storage:{index}") }

/// One AC source and how it loads the phases.
#[derive(Debug, Clone, Serialize)]
pub struct PhaseSource {
    pub key: String,
    pub name: String,
    pub apparent_va: f64,
    pub connection: PhaseConnection,
    /// Whether the source is part of the per-phase sum.
    pub counted: bool,
    pub per_phase_va: [f64; 3],
}

#[derive(Debug, Clone, Serialize)]
pub struct PhaseReport {
    pub sources: Vec<PhaseSource>,
    pub per_phase_va: [f64; 3],
    pub unbalance_va: f64,
    pub limit_va: f64,
    /// False on a single-phase connection, where unbalance does not apply.
    pub applicable: bool,
    pub exceeded: bool,
}

/// Per-phase apparent power of the generating sources (unity power factor: S = P_ac,max) and the
/// largest difference between two phases.
pub fn analyse(p: &Project) -> PhaseReport {
    let electrical = crate::derive::electrical(p);
    let mut sources = vec![];
    let mut add = |key: String, name: String, apparent_va: f64, three_phase_inverter: bool| {
        let connection = p.ac_phases.connection(&key);
        let (counted, per) = match connection {
            PhaseConnection::ThreePhase => (true, [apparent_va / 3.0; 3]),
            PhaseConnection::Auto if three_phase_inverter => (true, [apparent_va / 3.0; 3]),
            PhaseConnection::Auto => (false, [0.0; 3]),
            single => { let mut a = [0.0; 3]; if let Some(i) = single.single_phase() { a[i] = apparent_va; } (true, a) }
        };
        sources.push(PhaseSource { key, name, apparent_va, connection, counted, per_phase_va: per });
    };
    for unit in &electrical.inverters {
        let Some(inv) = p.library.inverter(&unit.inverter_id) else { continue };
        let count = crate::derive::module_level_unit_count(inv, unit).map_or(1.0, f64::from);
        add(unit.id.clone(), unit.name.clone(), inv.pac_max_w * count, inv.phases == Some(3));
    }
    for (i, bank) in p.storage_banks().enumerate() {
        if let crate::plant::Coupling::AcCoupled { battery_inverter_id } = &bank.coupling {
            if let Some(b) = p.library.battery_inverter(battery_inverter_id) {
                add(storage_key(i), format!("{} {}", b.manufacturer, b.model), b.p_ac_max_w, false);
            }
        }
    }
    let mut per_phase_va = [0.0; 3];
    for s in sources.iter().filter(|s| s.counted) { for (t, v) in per_phase_va.iter_mut().zip(s.per_phase_va) { *t += v; } }
    let hi = per_phase_va.iter().copied().fold(f64::MIN, f64::max);
    let lo = per_phase_va.iter().copied().fold(f64::MAX, f64::min);
    let unbalance_va = hi - lo;
    let limit_va = p.ac_phases.limit_va();
    let applicable = p.grid.phases == 3;
    PhaseReport { sources, per_phase_va, unbalance_va, limit_va, applicable, exceeded: applicable && unbalance_va > limit_va }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::equipment::InverterSpec;

    /// Three-phase grid, two single-phase inverters of different sizes on L1 and L2.
    fn project(pac_l1: f64, pac_l2: f64) -> Project {
        let mut p = Project::new("p", "p", 48.0, 11.0);
        p.grid.phases = 3;
        for (id, w) in [("a", pac_l1), ("b", pac_l2)] {
            let mut inv = InverterSpec::generic(5.0);
            inv.id = format!("inv-{id}");
            inv.pac_max_w = w;
            p.library.inverters.push(inv);
        }
        let group = |inv: &str| crate::plant::InverterUnit {
            id: format!("u-{inv}"), name: format!("Unit {inv}"), inverter_id: format!("inv-{inv}"), interconnected: vec![],
            mppts: vec![vec![crate::plant::StringGroup { array_id: "array-1".into(), modules_per_string: 10, strings: 1, series_chain: None, optimizer: None }]],
        };
        p.electrical = crate::plant::Electrical { manual: true, inverters: vec![group("a"), group("b")] };
        p.ac_phases.assignments.insert("u-a".into(), PhaseConnection::L1);
        p.ac_phases.assignments.insert("u-b".into(), PhaseConnection::L2);
        p
    }

    fn set_pac(p: &mut Project, id: &str, w: f64) {
        p.library.inverters.iter_mut().find(|i| i.id == id).unwrap().pac_max_w = w;
    }

    #[test]
    fn unbalance_warns_one_volt_ampere_above_the_limit_only() {
        // 4600 VA on L1, nothing on L3: the spread is exactly the limit.
        let mut p = project(4600.0, 4600.0);
        p.ac_phases.assignments.insert("u-b".into(), PhaseConnection::L3);
        let r = analyse(&p);
        assert_eq!(r.per_phase_va, [4600.0, 0.0, 4600.0]);
        assert_eq!(r.unbalance_va, 4600.0);
        assert!(!r.exceeded);
        set_pac(&mut p, "inv-b", 4601.0);
        assert!(analyse(&p).exceeded);
    }

    #[test]
    fn single_phase_grid_and_unassigned_projects_never_warn() {
        let mut p = project(9000.0, 100.0);
        p.grid.phases = 1;
        assert!(!analyse(&p).exceeded);
        p.grid.phases = 3;
        p.ac_phases = AcPhases::default();
        let r = analyse(&p);
        assert_eq!(r.per_phase_va, [0.0; 3]);
        assert!(!r.exceeded);
    }

    #[test]
    fn project_override_replaces_the_default_limit() {
        let mut p = project(3000.0, 1000.0);
        assert_eq!(analyse(&p).unbalance_va, 3000.0);
        assert!(!analyse(&p).exceeded);
        p.ac_phases.unbalance_limit_va = Some(2999.0);
        assert!(analyse(&p).exceeded);
    }

    #[test]
    fn three_phase_and_micro_units_count_evenly() {
        let mut p = project(6000.0, 3000.0);
        p.ac_phases.assignments.insert("u-a".into(), PhaseConnection::ThreePhase);
        assert_eq!(analyse(&p).per_phase_va, [2000.0, 3000.0 + 2000.0, 2000.0]);
        set_pac(&mut p, "inv-b", 300.0);
        p.library.inverters.iter_mut().find(|i| i.id == "inv-b").unwrap().modules_per_unit = Some(2);
        // ten modules per string in units of two: five microinverters of 300 VA on L2.
        assert_eq!(analyse(&p).per_phase_va[1], 2000.0 + 1500.0);
    }
}
