// SPDX-License-Identifier: GPL-3.0-or-later
//! Bill of materials (ELEC-011): grouped line items with quantities derived from the design.
//!
//! Module and inverter counts come from the electrical stringing (derived or manual); cable
//! lengths come from the cable plan, or from the 3D scene's string routes when the plan has no DC
//! circuits; mounting counts the modules placed in the scene; protection devices come from
//! [`crate::devices`]. Items the design cannot know (combiner boxes, monitoring, labour) are not
//! invented.
use crate::cable::Kind;
use crate::derive::{electrical, module_level_unit_count, modules_by_array};
use crate::devices::{select, DeviceKind};
use crate::plant::{physical_strings, Coupling};
use crate::Project;
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BomLine {
    pub category: &'static str,
    pub manufacturer: String,
    pub model: String,
    pub quantity: f64,
    pub unit: &'static str,
    /// The part of the design the quantity was derived from.
    pub source: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct Bom {
    pub lines: Vec<BomLine>,
    /// PV modules assigned to strings (the sum of the module lines).
    pub module_count: u32,
    /// Modules placed in the 3D scene on fields bound to an array; None without a scene.
    pub scene_modules: Option<u32>,
}

const ORDER: [&str; 18] = ["module", "inverter", "microinverter", "optimizer", "battery", "battery_inverter", "generator",
    "dc_cable", "ac_cable", "cable_tray", "string_connector", "mounting", "string_fuse", "dc_isolator", "spd_dc", "ac_breaker", "rcd", "spd_ac"];

#[derive(Default)]
struct Grouped(BTreeMap<GroupKey, (f64, Vec<String>)>);
type GroupKey = (usize, String, String, &'static str);

impl Grouped {
    fn add(&mut self, category: &'static str, manufacturer: &str, model: &str, quantity: f64, unit: &'static str, source: &str) {
        if quantity <= 0.0 { return; }
        let rank = ORDER.iter().position(|c| *c == category).unwrap_or(ORDER.len());
        let row = self.0.entry((rank, manufacturer.to_string(), model.to_string(), unit)).or_insert((0.0, vec![]));
        row.0 += quantity;
        if !row.1.iter().any(|s| s == source) { row.1.push(source.to_string()); }
    }
}

fn length(m: f64) -> f64 { (m * 10.0).round() / 10.0 }

pub fn bill_of_materials(p: &Project) -> Bom {
    let e = electrical(p);
    let assigned = modules_by_array(&e);
    let mut g = Grouped::default();
    let mut module_count = 0;
    for a in &p.arrays {
        if let (Some(&n), Some(m)) = (assigned.get(&a.id), p.library.module(&a.module_id.value)) {
            module_count += n;
            g.add("module", &m.manufacturer, &m.model, f64::from(n), "pcs", &format!("electrical stringing: {}", a.name.value));
        }
    }
    let mut strings = 0u32;
    for unit in &e.inverters {
        let Some(inv) = p.library.inverter(&unit.inverter_id) else { continue };
        let source = format!("electrical stringing: {}", unit.name);
        match module_level_unit_count(inv, unit) {
            Some(n) => g.add("microinverter", &inv.manufacturer, &inv.model, f64::from(n), "pcs", &source),
            None => {
                g.add("inverter", &inv.manufacturer, &inv.model, 1.0, "pcs", &source);
                strings += unit.mppts.iter().map(|groups| physical_strings(groups).iter().map(|c| groups[c[0]].strings).sum::<u32>()).sum::<u32>();
            }
        }
        for group in unit.mppts.iter().flatten().filter(|group| group.optimizer.is_some()) {
            let o = group.optimizer.as_ref().expect("filtered");
            g.add("optimizer", "", &o.model, f64::from(group.strings * group.modules_per_string), "pcs", &source);
        }
    }
    g.add("string_connector", "", "PV string connector (plug or socket)", f64::from(2 * strings), "pcs", "electrical stringing: two per string");
    for (i, bank) in p.storage_banks().enumerate() {
        let source = if i == 0 { "storage".to_string() } else { format!("additional storage {i}") };
        if let Some(b) = p.library.battery(&bank.battery_id) { g.add("battery", &b.manufacturer, &b.model, f64::from(bank.units), "pcs", &source); }
        if let Coupling::AcCoupled { battery_inverter_id } = &bank.coupling {
            if let Some(b) = p.library.battery_inverter(battery_inverter_id) { g.add("battery_inverter", &b.manufacturer, &b.model, 1.0, "pcs", &source); }
        }
        if let Some(d) = bank.generator_id.as_deref().and_then(|id| p.library.generator(id)) { g.add("generator", &d.manufacturer, &d.model, 1.0, "pcs", &source); }
    }
    // Cables: the cable plan first, string routes from the scene for DC circuits it does not cover.
    let mut dc_planned = false;
    for c in &p.cable_plan {
        let dc = c.is_dc();
        dc_planned |= dc;
        let loop_m = 2.0 * c.length_m + c.extra_m;
        let per_circuit = if c.kind == Kind::AcThree { 3.0 * c.length_m } else { loop_m };
        let metal = match c.metal { crate::cable::Metal::Copper => "Cu", crate::cable::Metal::Aluminium => "Al" };
        let kind = match c.kind { Kind::AcThree => "3-phase ", Kind::AcSingle => "1-phase ", _ => "" };
        let model = format!("{}{metal} cable {} mm²", if dc { "" } else { kind }, c.area_mm2);
        let category = if dc { "dc_cable" } else { "ac_cable" };
        match crate::pinned::pinned_cable(p, c) {
            Some(r) => g.add(category, r.manufacturer(), &format!("{} ({}{metal} {} mm²)", r.model(), if dc { "" } else { kind }, c.area_mm2), per_circuit * f64::from(c.circuits), "m", &format!("cable plan: {}; pinned cable {}", c.label, r.id)),
            None => g.add(category, "", &model, per_circuit * f64::from(c.circuits), "m", &format!("cable plan: {}", c.label)),
        }
    }
    let scene = p.scene.as_ref();
    if !dc_planned {
        let routed: f64 = scene.into_iter().flat_map(|s| &s.fields).flat_map(|f| &f.strings).map(|r| r.jumper_m + r.home_run_m).sum();
        g.add("dc_cable", "", "PV string cable (cross-section not specified)", routed, "m", "3D scene string routes");
    }
    for t in scene.into_iter().flat_map(|s| &s.cables).filter(|c| c.kind == solarcraft_scene::cables::CableKind::Tray) {
        let width = t.width_m.map_or(String::new(), |w| format!(" {:.0} mm", w * 1000.0));
        g.add("cable_tray", "", &format!("Cable tray{width}"), t.length_m() * f64::from(t.circuits), "m", &format!("3D scene: {}", t.id));
    }
    let mut scene_modules = None;
    if let Some(scene) = scene {
        let mut placed = 0;
        for f in scene.fields.iter().filter(|f| f.array_id.is_some() && !f.modules.is_empty()) {
            placed += f.modules.len() as u32;
            let (kind, model) = match f.mount { solarcraft_scene::place::Mount::Roof { .. } => ("roof", "Roof mounting set (per module)"), solarcraft_scene::place::Mount::RoofRack { .. } => ("roof_rack", "Elevated flat-roof rack set (per module)"), _ => ("ground", "Ground rack mounting set (per module)") };
            match crate::pinned::pinned_mounting(p, kind) {
                Some(r) => g.add("mounting", r.manufacturer(), &format!("{} (per module)", r.model()), f.modules.len() as f64, "pcs", &format!("3D scene: {}; pinned mounting system {}", f.name, r.id)),
                None => g.add("mounting", "", model, f.modules.len() as f64, "pcs", &format!("3D scene: {}", f.name)),
            }
        }
        scene_modules = Some(placed);
    }
    for d in select(p) {
        let category = match d.kind {
            DeviceKind::StringFuse => "string_fuse", DeviceKind::DcIsolator => "dc_isolator", DeviceKind::SpdDc => "spd_dc",
            DeviceKind::AcBreaker => "ac_breaker", DeviceKind::Rcd => "rcd", DeviceKind::SpdAc => "spd_ac",
        };
        match crate::pinned::pinned_protection(p, &d) {
            Some(r) => g.add(category, r.manufacturer(), &format!("{} ({})", r.model(), d.designation), f64::from(d.quantity), "pcs", &format!("protection devices: {}; pinned {} {}", d.unit_name, r.kind, r.id)),
            None => g.add(category, "", &d.designation, f64::from(d.quantity), "pcs", &format!("protection devices: {}", d.unit_name)),
        }
    }
    let lines = g.0.into_iter().map(|((rank, manufacturer, model, unit), (quantity, sources))| BomLine {
        category: ORDER.get(rank).copied().unwrap_or("other"), manufacturer, model,
        quantity: if unit == "m" { length(quantity) } else { quantity }, unit, source: sources.join("; "),
    }).collect();
    Bom { lines, module_count, scene_modules }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn qty(bom: &Bom, category: &str) -> f64 { bom.lines.iter().filter(|l| l.category == category).map(|l| l.quantity).sum() }

    #[test]
    fn default_project_counts_follow_the_stringing() {
        let mut p = Project::new("p", "p", 48.0, 11.0);
        p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(8.0)).unwrap();
        let e = electrical(&p);
        let modules: u32 = modules_by_array(&e).values().sum();
        let bom = bill_of_materials(&p);
        assert_eq!(bom.module_count, modules);
        assert_eq!(qty(&bom, "module") as u32, modules);
        assert_eq!(qty(&bom, "inverter") as usize, e.inverters.len());
        let strings: u32 = e.inverters.iter().flat_map(|u| &u.mppts).flatten().map(|g| g.strings).sum();
        assert_eq!(qty(&bom, "string_connector") as u32, 2 * strings);
        assert!(qty(&bom, "ac_breaker") >= 1.0 && qty(&bom, "rcd") >= 1.0 && qty(&bom, "dc_isolator") >= 1.0);
        assert_eq!(bom.scene_modules, None);
    }

    #[test]
    fn cable_lengths_group_by_cross_section() {
        let mut p = Project::new("p", "p", 48.0, 11.0);
        let row = |label: &str, kind: &str, area: f64, circuits: u32| serde_json::from_value(serde_json::json!({
            "label": label, "kind": kind, "metal": "copper", "length_m": 20, "area_mm2": area, "temperature_c": 30,
            "voltage_v": 400, "current_a": 10, "circuits": circuits, "target_drop_pct": 2 })).unwrap();
        p.cable_plan = vec![row("a", "dc_string", 6.0, 2), row("b", "dc_string", 6.0, 1), row("c", "dc_main", 10.0, 1), row("d", "ac_three", 6.0, 1)];
        let bom = bill_of_materials(&p);
        let dc: Vec<_> = bom.lines.iter().filter(|l| l.category == "dc_cable").map(|l| (l.model.as_str(), l.quantity)).collect();
        assert_eq!(dc, vec![("Cu cable 10 mm²", 40.0), ("Cu cable 6 mm²", 120.0)]);
        assert_eq!(qty(&bom, "ac_cable"), 60.0);
    }

    #[test]
    fn pinned_mounting_cable_and_protection_name_the_parts() {
        use crate::pinned::{PinSource, PinnedRecord};
        let mut p = Project::new("p", "p", 48.0, 11.0);
        p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(8.0)).unwrap();
        let row: crate::cable::Circuit = serde_json::from_value(serde_json::json!({"label": "a", "kind": "dc_string", "metal": "copper", "length_m": 20, "area_mm2": 6.0,
            "temperature_c": 30, "voltage_v": 400, "current_a": 10, "circuits": 1, "target_drop_pct": 2})).unwrap();
        p.cable_plan = vec![row];
        let before = bill_of_materials(&p);
        let pin = |kind: &str, id: &str, mut body: serde_json::Value| { body["id"] = id.into(); body["manufacturer"] = "Acme".into(); body["model"] = id.into(); PinnedRecord { kind: kind.into(), id: id.into(), record: body, source: PinSource::default(), used_by: vec![] } };
        p.library.pinned_categories.push(pin("cable", "Solar6", serde_json::json!({"conductor": "copper", "cross_section_mm2": 6.0, "use": "dc_string"})));
        p.library.pinned_categories.push(pin("circuit_breaker", "CB125", serde_json::json!({"rated_current_a": 125, "rated_voltage_v": 400, "poles": 4})));
        let after = bill_of_materials(&p);
        assert!(after.lines.iter().any(|l| l.category == "dc_cable" && l.manufacturer == "Acme" && l.model.starts_with("Solar6")));
        assert!(after.lines.iter().any(|l| l.category == "ac_breaker" && l.model.starts_with("CB125")));
        assert_eq!(qty(&before, "dc_cable"), qty(&after, "dc_cable"));
    }

    #[test]
    fn microinverters_count_units_and_skip_dc_devices() {
        let mut p = Project::new("p", "p", 48.0, 11.0);
        p.set_by_pointer("/arrays/0/target_kwp", serde_json::json!(4.0)).unwrap();
        let id = electrical(&p).inverters[0].inverter_id.clone();
        let modules: u32 = modules_by_array(&electrical(&p)).values().sum();
        p.library.inverters.iter_mut().find(|i| i.id == id).unwrap().modules_per_unit = Some(2);
        let bom = bill_of_materials(&p);
        let expected: u32 = electrical(&p).inverters.iter().flat_map(|u| &u.mppts).flatten().map(|g| g.strings * g.modules_per_string.div_ceil(2)).sum();
        assert!(expected >= modules / 2);
        assert_eq!(qty(&bom, "microinverter") as u32, expected);
        assert_eq!(qty(&bom, "inverter"), 0.0);
        assert_eq!(qty(&bom, "string_connector"), 0.0);
        assert_eq!(qty(&bom, "dc_isolator"), 0.0);
    }
}
