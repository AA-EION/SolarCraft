// SPDX-License-Identifier: GPL-3.0-or-later
//! Editable single-line diagram (ELEC-009): a node and edge model generated from
//! the electrical plant, the protection devices and the cable plan, with
//! positions and labels the user can edit. A saved diagram lives in
//! `Project::single_line`; without one the diagram is generated on demand.
//!
//! Node ids are stable (`pv:<unit>:<mppt>`, `inv:<unit>`, `brk:<unit>`, …), so
//! regenerating after a plant change keeps the positions and labels of the
//! elements that still exist and every node or edge the user added.
use crate::cable::{self, Binding};
use crate::devices::{self, DeviceKind};
use crate::phases::storage_key;
use crate::plant::Coupling;
use crate::Project;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeKind { PvArray, Combiner, Inverter, Fuse, DcIsolator, SpdDc, Breaker, Rcd, SpdAc, Meter, Transformer, GridPoint, Battery }

impl NodeKind {
    pub fn is_dc(self) -> bool { matches!(self, Self::PvArray | Self::Combiner | Self::Fuse | Self::DcIsolator | Self::SpdDc | Self::Battery) }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    pub id: String,
    pub kind: NodeKind,
    /// Name printed with the symbol; empty prints the symbol's standard name in the report language.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// Ratings or data printed under the label.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
    pub x: f64,
    pub y: f64,
    /// Added by the user, kept when the diagram is regenerated.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub user: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Edge {
    pub from: String,
    pub to: String,
    /// Conductor data (cross-section, length, voltage drop) and device rating.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub dc: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub user: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SingleLine {
    #[serde(default)]
    pub nodes: Vec<Node>,
    #[serde(default)]
    pub edges: Vec<Edge>,
}

const MAX_NODES: usize = 2000;

impl SingleLine {
    pub fn is_empty(&self) -> bool { self.nodes.is_empty() }

    /// Unique ids, edges between existing nodes, finite positions, bounded text.
    pub fn validate(&self) -> Result<(), String> {
        if self.nodes.len() > MAX_NODES || self.edges.len() > 4 * MAX_NODES { return Err("The diagram has too many elements.".into()); }
        let mut ids = HashSet::new();
        for n in &self.nodes {
            if n.id.is_empty() || n.id.len() > 120 || !ids.insert(n.id.as_str()) { return Err(format!("Diagram element id '{}' is empty, too long or repeated.", n.id)); }
            if !(n.x.is_finite() && n.y.is_finite() && n.x.abs() <= 1e5 && n.y.abs() <= 1e5) { return Err(format!("Diagram element '{}' has an invalid position.", n.id)); }
            if n.label.len() > 200 || n.detail.len() > 400 { return Err(format!("Diagram element '{}' has text over the length limit.", n.id)); }
        }
        for e in &self.edges {
            if !ids.contains(e.from.as_str()) || !ids.contains(e.to.as_str()) || e.from == e.to { return Err(format!("Diagram connection {} → {} joins missing or identical elements.", e.from, e.to)); }
            if e.label.len() > 400 { return Err("A diagram connection label is over the length limit.".into()); }
        }
        Ok(())
    }

    /// Size of the drawing area around the nodes (symbols are 44 × 44, labels below).
    pub fn bounds(&self) -> ([f64; 2], [f64; 2]) {
        let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
        for n in &self.nodes { lo[0] = lo[0].min(n.x); lo[1] = lo[1].min(n.y); hi[0] = hi[0].max(n.x); hi[1] = hi[1].max(n.y); }
        if self.nodes.is_empty() { ([0.0; 2], [0.0; 2]) } else { (lo, hi) }
    }
}

fn node(id: String, kind: NodeKind, label: &str, detail: String, x: f64, y: f64) -> Node { Node { id, kind, label: label.into(), detail, x, y, user: false } }
fn edge(from: &str, to: &str, dc: bool) -> Edge { Edge { from: from.into(), to: to.into(), label: String::new(), dc, user: false } }

const COL: [f64; 12] = [0.0, 150.0, 270.0, 390.0, 510.0, 640.0, 760.0, 860.0, 960.0, 1090.0, 1220.0, 1350.0];
const ROW: f64 = 110.0;

/// The diagram implied by the plant: every inverter unit with its tracker inputs, DC and AC
/// devices, the AC meter and grid point (through the plant transformer when one is set), and the
/// battery banks. Cable-plan circuits bound to a tracker or inverter label the matching connection.
pub fn generate(p: &Project) -> SingleLine {
    let electrical = crate::derive::electrical(p);
    let devs = devices::select(p);
    let mut sl = SingleLine::default();
    let mut y0 = 0.0;
    let mut ac_tails: Vec<String> = vec![];
    for unit in &electrical.inverters {
        let inv = p.library.inverter(&unit.inverter_id);
        let used: Vec<usize> = (0..unit.mppts.len()).filter(|i| unit.mppts[*i].iter().any(|g| g.strings > 0)).collect();
        let rows = used.len().max(1);
        let yc = y0 + (rows as f64 - 1.0) * ROW / 2.0;
        let iso = devs.iter().find(|d| d.unit_id == unit.id && d.kind == DeviceKind::DcIsolator);
        let iso_id = format!("iso:{}", unit.id);
        let inv_id = format!("inv:{}", unit.id);
        for (k, &m) in used.iter().enumerate() {
            let y = y0 + k as f64 * ROW;
            let groups = &unit.mppts[m];
            let strings: u32 = groups.iter().map(|g| g.strings).sum();
            let modules: u64 = groups.iter().map(|g| u64::from(g.strings) * u64::from(g.modules_per_string)).sum();
            let kwp: f64 = groups.iter().filter_map(|g| {
                let module = p.arrays.iter().find(|a| a.id == g.array_id).and_then(|a| p.library.module(&a.module_id.value))?;
                Some(f64::from(g.strings) * f64::from(g.modules_per_string) * module.pmp_stc() / 1000.0)
            }).sum();
            let names: Vec<&str> = groups.iter().filter_map(|g| p.arrays.iter().find(|a| a.id == g.array_id).map(|a| a.name.value.as_str())).collect::<Vec<_>>();
            let mut label = names.first().copied().unwrap_or("").to_string();
            if label.is_empty() { label = format!("MPPT {}", m + 1); } else { label = format!("{label} · MPPT {}", m + 1); }
            let pv_id = format!("pv:{}:{m}", unit.id);
            sl.nodes.push(node(pv_id.clone(), NodeKind::PvArray, &label, format!("{strings} × {} · {modules} · {kwp:.2} kWp", groups.first().map_or(0, |g| g.modules_per_string)), COL[0], y));
            let mut tail = pv_id.clone();
            let chain = |sl: &mut SingleLine, tail: &mut String, n: Node| { let id = n.id.clone(); sl.edges.push(edge(tail, &id, true)); sl.nodes.push(n); *tail = id; };
            if strings >= 2 { chain(&mut sl, &mut tail, node(format!("cmb:{}:{m}", unit.id), NodeKind::Combiner, "", format!("{strings} strings"), COL[1], y)); }
            if let Some(d) = devs.iter().find(|d| d.unit_id == unit.id && d.kind == DeviceKind::StringFuse && d.mppt == Some(m)) {
                chain(&mut sl, &mut tail, node(format!("fuse:{}:{m}", unit.id), NodeKind::Fuse, "", format!("{} × {}", d.quantity, d.designation), COL[2], y));
            }
            if let Some(d) = devs.iter().find(|d| d.unit_id == unit.id && d.kind == DeviceKind::SpdDc && d.mppt == Some(m)) {
                chain(&mut sl, &mut tail, node(format!("spd:{}:{m}", unit.id), NodeKind::SpdDc, "", d.designation.clone(), COL[3], y));
            }
            sl.edges.push(edge(&tail, if iso.is_some() { &iso_id } else { &inv_id }, true));
        }
        if let Some(d) = iso {
            sl.nodes.push(node(iso_id.clone(), NodeKind::DcIsolator, "", d.designation.clone(), COL[4], yc));
            sl.edges.push(edge(&iso_id, &inv_id, true));
        }
        let detail = inv.map_or(String::new(), |i| format!("{:.1} kW", i.pac_max_w / 1000.0));
        let name = if unit.name.is_empty() { unit.id.clone() } else { unit.name.clone() };
        sl.nodes.push(node(inv_id.clone(), NodeKind::Inverter, &name, detail, COL[5], yc));
        let mut tail = inv_id.clone();
        for (kind, nk, col, prefix) in [(DeviceKind::AcBreaker, NodeKind::Breaker, COL[6], "brk"), (DeviceKind::Rcd, NodeKind::Rcd, COL[7], "rcd"), (DeviceKind::SpdAc, NodeKind::SpdAc, COL[8], "spdac")] {
            if let Some(d) = devs.iter().find(|d| d.unit_id == unit.id && d.kind == kind) {
                let id = format!("{prefix}:{}", unit.id);
                sl.nodes.push(node(id.clone(), nk, "", d.designation.clone(), col, yc));
                sl.edges.push(edge(&tail, &id, false));
                tail = id;
            }
        }
        ac_tails.push(tail);
        y0 += rows as f64 * ROW;
    }
    // Battery banks.
    let mut bat_row = y0;
    for (i, bank) in p.storage_banks().enumerate() {
        let b = p.library.battery(&bank.battery_id);
        let bid = format!("bat:{i}");
        let detail = b.map_or(String::new(), |b| format!("{} × {:.1} kWh · {:.0} V", bank.units, b.capacity_kwh, b.nominal_voltage_v));
        let label = b.map_or(String::new(), |b| format!("{} {}", b.manufacturer, b.model));
        match &bank.coupling {
            Coupling::AcCoupled { battery_inverter_id } => {
                let bi = p.library.battery_inverter(battery_inverter_id);
                sl.nodes.push(node(bid.clone(), NodeKind::Battery, &label, detail, COL[0], bat_row));
                let binv = format!("binv:{i}");
                sl.nodes.push(node(binv.clone(), NodeKind::Inverter, bi.map_or("", |b| b.model.as_str()), bi.map_or(String::new(), |b| format!("{:.1} kW", b.p_ac_max_w / 1000.0)), COL[5], bat_row));
                sl.edges.push(edge(&bid, &binv, true));
                let mut tail = binv;
                if let Some(d) = devs.iter().find(|d| d.unit_id == storage_key(i) && d.kind == DeviceKind::AcBreaker) {
                    let id = format!("bbrk:{i}");
                    sl.nodes.push(node(id.clone(), NodeKind::Breaker, "", d.designation.clone(), COL[6], bat_row));
                    sl.edges.push(edge(&tail, &id, false));
                    tail = id;
                }
                ac_tails.push(tail);
            }
            _ => {
                // DC-side coupling: the battery hangs on the first inverter's DC side.
                sl.nodes.push(node(bid.clone(), NodeKind::Battery, &label, detail, COL[4], bat_row));
                if let Some(first) = electrical.inverters.first() { sl.edges.push(edge(&bid, &format!("inv:{}", first.id), true)); }
            }
        }
        bat_row += ROW;
    }
    // Metering, transformer and grid connection point.
    let ymid = if sl.nodes.is_empty() { 0.0 } else { (bat_row.max(y0) - ROW) / 2.0 };
    let has_trf = p.plant_extras.transformer.is_some();
    sl.nodes.push(node("meter".into(), NodeKind::Meter, "", String::new(), COL[9], ymid));
    for t in &ac_tails { sl.edges.push(edge(t, "meter", false)); }
    let mut last = "meter".to_string();
    if let Some(t) = &p.plant_extras.transformer {
        sl.nodes.push(node("trf".into(), NodeKind::Transformer, "", format!("{:.0} kVA", t.rated_kva), COL[10], ymid));
        sl.edges.push(edge(&last, "trf", false));
        last = "trf".into();
    }
    let export = p.grid.export_limit_kw.map_or(String::new(), |k| format!(" · ≤ {k:.1} kW"));
    sl.nodes.push(node("grid".into(), NodeKind::GridPoint, "", format!("{:.0} V · {}~{export}", p.grid.voltage_v, p.grid.phases), if has_trf { COL[11] } else { COL[10] }, ymid));
    sl.edges.push(edge(&last, "grid", false));
    label_edges(p, &electrical, &mut sl);
    sl
}

/// Conductor data of bound cable-plan circuits on the first connection leaving the tracker or inverter.
fn label_edges(p: &Project, electrical: &crate::plant::Electrical, sl: &mut SingleLine) {
    let mut labels: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for row in &p.cable_plan {
        let Some(binding) = &row.binding else { continue };
        let Ok(c) = cable::resolve(p, electrical, row) else { continue };
        let Ok(est) = c.estimate() else { continue };
        let node_id = match binding { Binding::Mppt { unit_id, input } => format!("pv:{unit_id}:{input}"), Binding::InverterAc { unit_id } => format!("inv:{unit_id}") };
        let mut text = format!("{} mm² · {:.0} m · {:.2} %", trim(c.area_mm2), c.length_m, est.drop_pct);
        if let Some(a) = c.protection_a { text.push_str(&format!(" · {} A", trim(a))); }
        labels.entry(node_id).or_default().push(text);
    }
    let mut applied: HashMap<&str, ()> = HashMap::new();
    for e in &mut sl.edges {
        if let Some(l) = labels.get(&e.from) { if applied.insert(e.from.as_str(), ()).is_none() && e.label.is_empty() { e.label = l.join(" ; "); } }
    }
}

fn trim(x: f64) -> String { if x.fract() == 0.0 { format!("{x:.0}") } else { format!("{x}") } }

/// The generated diagram with the saved one's positions and labels carried over, and the saved
/// diagram's user-added elements kept. Generated elements missing from the new plant are dropped.
pub fn merge(saved: &SingleLine, fresh: SingleLine) -> SingleLine {
    let old: HashMap<&str, &Node> = saved.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
    let mut out = SingleLine::default();
    for mut n in fresh.nodes {
        if let Some(o) = old.get(n.id.as_str()) { n.x = o.x; n.y = o.y; if !o.label.is_empty() { n.label = o.label.clone(); } }
        out.nodes.push(n);
    }
    let known: HashSet<String> = out.nodes.iter().map(|n| n.id.clone()).collect();
    out.nodes.extend(saved.nodes.iter().filter(|n| n.user && !known.contains(&n.id)).cloned());
    let ids: HashSet<String> = out.nodes.iter().map(|n| n.id.clone()).collect();
    out.edges = fresh.edges;
    out.edges.extend(saved.edges.iter().filter(|e| e.user && ids.contains(&e.from) && ids.contains(&e.to)).cloned());
    out
}

/// The saved diagram, or the generated one when none was saved.
pub fn effective(p: &Project) -> SingleLine { p.single_line.clone().unwrap_or_else(|| generate(p)) }
