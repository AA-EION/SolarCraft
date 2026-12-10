// SPDX-License-Identifier: GPL-3.0-or-later
//! Derivation rules that fill non-user fields (Easy mode and defaults).
use crate::equipment::{InverterSpec, GENERIC_INVERTER_SIZES_KW};
use crate::Project;
use solarcraft_pv::diode;

/// Rule-of-thumb fixed tilt: about 0.87·|latitude| (bounded 5–60°).
/// Low-latitude sites keep ≥ 5–10° for rain self-cleaning.
pub fn default_tilt(latitude: f64) -> f64 { (0.87 * latitude.abs()).clamp(5.0, 60.0).round() }

/// Design temperatures for string sizing, °C (cell temperature).
pub const T_CELL_MIN: f64 = -10.0;
pub const T_CELL_MAX: f64 = 70.0;
/// Target DC/AC ratio for derived inverter sizing.
pub const TARGET_DC_AC: f64 = 1.2;

/// Module Voc and Vmp at a cell temperature, from the fitted model.
pub fn module_voltages(m: &crate::equipment::ModuleSpec, t_cell: f64) -> (f64, f64) {
    match m.desoto() {
        Some(p) => { let d = diode::calcparams_desoto(1000.0, t_cell, &p); (d.voc(), d.mpp().0) }
        None => (m.v_oc + m.beta_voc * (t_cell - 25.0), m.v_mp * (1.0 + m.gamma_pmp / 100.0 * (t_cell - 25.0))),
    }
}

/// Sizing at an explicit datasheet test point uses the published Voc slope.
/// With no such test point, use the normal native design assumption.
pub fn cold_open_circuit_voltage(m: &crate::equipment::ModuleSpec, temperature_c: Option<f64>) -> f64 {
    let voc = temperature_c.map_or_else(
        || module_voltages(m, T_CELL_MIN).0,
        |temperature| m.v_oc + m.beta_voc * (temperature - 25.0),
    );
    voc * (1.0 + m.voc_initial_increase.unwrap_or(0.0))
}

pub fn derive(p: &mut Project) {
    // Mounting default: rooftop for small systems, open rack for large ones.
    let total_kwp: f64 = p.arrays.iter().map(|a| a.target_kwp.value).sum();
    if !p.simulation.mounting.is_user() {
        p.simulation.mounting.derive(if total_kwp > 100.0 { crate::Mounting::OpenRack } else { crate::Mounting::RoofMounted });
    }
    let (u0, u1) = p.simulation.mounting.value.faiman();
    p.simulation.faiman_u0.derive(u0);
    p.simulation.faiman_u1.derive(u1);
    if !p.site.elevation.is_user() && p.site.elevation.value == 0.0 { /* filled by weather import */ }
    for i in 0..p.arrays.len() {
        let lat = p.site.latitude.value;
        let a = &mut p.arrays[i];
        a.tilt.derive(if a.tilt.is_user() { a.tilt.value } else { default_tilt(lat) });
        if !a.azimuth.is_user() { a.azimuth.derive(if lat >= 0.0 { 180.0 } else { 0.0 }); }
        let Some(module) = p.library.module(&a.module_id.value).cloned() else { continue };
        // Roof layout: module size comes from the selected module; recompute only when inputs change.
        if let Some(roof) = a.roof.as_mut() {
            roof.params.module_length = module.length_m.max(module.width_m);
            roof.params.module_width = module.length_m.min(module.width_m);
            let key = serde_json::to_string(&(&roof.face, &roof.params)).unwrap_or_default();
            if key != roof.inputs_key {
                let l = solarcraft_geometry::layout::fill(&roof.face, &roof.params);
                roof.modules = l.modules;
                roof.orientation = l.orientation;
                roof.inputs_key = key;
            }
            let count = roof.modules.len() as f64;
            if !a.target_kwp.is_user() { a.target_kwp.derive((count * module.pmp_stc() / 1000.0 * 1000.0).round() / 1000.0); }
        }
        // Inverter: generic size nearest TARGET_DC_AC unless user-chosen.
        let target_kw = if a.modules_per_string.is_user() && a.strings.is_user() {
            a.modules_per_string.value as f64 * a.strings.value as f64 * module.pmp_stc() / 1000.0
        } else { a.target_kwp.value };
        // Large arrays: split across several equal inverters (≤ 100 kW each).
        if !a.inverter_count.is_user() && !a.inverter_id.is_user() {
            a.inverter_count.derive(((target_kw / TARGET_DC_AC) / 100.0).ceil().max(1.0) as u32);
        }
        let n_inv = a.inverter_count.value.max(1) as f64;
        if !a.inverter_id.is_user() {
            let want = target_kw / TARGET_DC_AC / n_inv;
            let size = GENERIC_INVERTER_SIZES_KW.iter().copied().min_by(|x, y| (x - want).abs().partial_cmp(&(y - want).abs()).unwrap()).unwrap();
            let id = p.library.ensure_inverter(InverterSpec::generic(size));
            p.arrays[i].inverter_id.derive(id);
        }
        let a = &mut p.arrays[i];
        let Some(inv) = p.library.inverter(&a.inverter_id.value).cloned() else { continue };
        // Modules per string: largest count with cold Voc ≤ Vdc,max and hot Vmp ≥ MPPT min.
        // A roof layout caps the module count: strings never use more modules than fit.
        let roof_cap = a.roof.as_ref().map(|r| r.modules.len() as u32);
        let wanted = (a.target_kwp.value * 1000.0 / module.pmp_stc()).round().max(1.0) as u32;
        let modules_total = roof_cap.map_or(wanted, |c| wanted.min(c)).max(1);
        // Strings per length: round to the target without a roof; never exceed the roof with one.
        let strings_for = |n: u32| -> u32 { if roof_cap.is_some() { (modules_total / n).max(1) } else { ((modules_total as f64 / n as f64).round() as u32).max(1) } };
        if !a.modules_per_string.is_user() {
            let voc_cold = cold_open_circuit_voltage(&module, p.simulation.cold_voltage_temperature_c);
            let (_, vmp_hot) = module_voltages(&module, T_CELL_MAX);
            // Limit: the inverter's DC maximum and the module's maximum system voltage, with the
            // module's initial (pre-stabilisation) Voc increase.
            let v_lim = module.max_system_voltage_v.map_or(inv.v_dc_max, |m| m.min(inv.v_dc_max));
            let n_max = (v_lim / voc_cold).floor().max(1.0) as u32;
            let n_min = (inv.mppt_v_min / vmp_hot).ceil().max(1.0) as u32;
            // String capacity of the inverter(s): MPPTs × parallel strings per MPPT.
            let per_mppt = (inv.i_max_per_mppt / module.i_sc).floor().max(1.0) as u32;
            let capacity = inv.mppt_count * per_mppt * a.inverter_count.value.max(1);
            // Among lengths in [n_min, n_max] whose string count fits, minimise unused
            // modules, then prefer longer strings (fewer strings, lower current).
            let n = (n_min..=n_max.max(n_min))
                .filter(|&n| modules_total.div_ceil(n) <= capacity || n == n_max)
                .min_by_key(|&n| { let s = strings_for(n); ((s * n).abs_diff(modules_total), u32::MAX - n) })
                .unwrap_or(n_max)
                .min(modules_total.max(1));
            a.modules_per_string.derive(n);
        }
        if !a.strings.is_user() {
            a.strings.derive(strings_for(a.modules_per_string.value.max(1)));
        }
        // In Detailed mode the actual kWp follows the counts.
        if !a.target_kwp.is_user() || (a.modules_per_string.is_user() && a.strings.is_user()) {
            let kwp = a.modules_per_string.value as f64 * a.strings.value as f64 * module.pmp_stc() / 1000.0;
            if a.modules_per_string.is_user() && a.strings.is_user() { a.target_kwp.origin = crate::Origin::Derived; }
            a.target_kwp.derive((kwp * 1000.0).round() / 1000.0);
        }
    }
}

/// The stringing used for simulation: the user's manual assignment, or one
/// derived from each array's strings and inverter selection (strings spread
/// evenly over the inverters and their MPPT inputs).
pub fn electrical(p: &Project) -> crate::plant::Electrical {
    use crate::plant::{Electrical, InverterUnit, StringGroup};
    if p.electrical.manual && !p.electrical.inverters.is_empty() { return p.electrical.clone(); }
    let mut units = vec![];
    for a in &p.arrays {
        let Some(inv) = p.library.inverter(&a.inverter_id.value) else { continue };
        let n_inv = a.inverter_count.value.max(1);
        let total = a.strings.value;
        for u in 0..n_inv {
            let s_u = total / n_inv + u32::from(u < total % n_inv);
            let mppts = inv.mppt_count.max(1);
            let mut groups: Vec<Vec<StringGroup>> = vec![vec![]; mppts as usize];
            for m in 0..mppts {
                let s_m = s_u / mppts + u32::from(m < s_u % mppts);
                if s_m > 0 { groups[m as usize].push(StringGroup { array_id: a.id.clone(), modules_per_string: a.modules_per_string.value,
                    strings: s_m, series_chain: None, optimizer: None }); }
            }
            let id = if n_inv == 1 { format!("{}-inv", a.id) } else { format!("{}-inv{}", a.id, u + 1) };
            units.push(InverterUnit { id, name: format!("{} · {} {}", a.name.value, inv.manufacturer, inv.model), inverter_id: inv.id.clone(), mppts: groups, interconnected: vec![] });
        }
    }
    Electrical { manual: false, inverters: units }
}

/// Modules assigned to strings per array id.
pub fn modules_by_array(e: &crate::plant::Electrical) -> std::collections::BTreeMap<String, u32> {
    let mut m = std::collections::BTreeMap::new();
    for u in &e.inverters { for g in u.mppts.iter().flatten() { *m.entry(g.array_id.clone()).or_insert(0) += g.modules_per_string * g.strings; } }
    m
}


/// Equipment attached to the design. Routing, mounting and protection materials
/// require their own specifications and are not inferred here.
#[derive(Debug, Clone, serde::Serialize)]
pub struct EquipmentCount {
    pub kind: &'static str,
    pub model: String,
    pub quantity: u32,
}

pub fn equipment_counts(project: &Project) -> Vec<EquipmentCount> {
    let electrical = electrical(project);
    let assigned = modules_by_array(&electrical);
    let mut counts = std::collections::BTreeMap::new();
    let mut add = |kind, id: &str, make: &str, model: &str, quantity| {
        let row = counts.entry((kind, id.to_string())).or_insert_with(|| EquipmentCount {
            kind, model: format!("{make} {model}"), quantity: 0,
        });
        row.quantity += quantity;
    };
    for array in &project.arrays {
        if let (Some(&quantity), Some(device)) = (assigned.get(&array.id), project.library.module(&array.module_id.value)) {
            add("module", &device.id, &device.manufacturer, &device.model, quantity);
        }
    }
    for unit in &electrical.inverters {
        if let Some(device) = project.library.inverter(&unit.inverter_id) {
            add("inverter", &device.id, &device.manufacturer, &device.model, 1);
        }
    }
    for storage in project.storage_banks() {
        if let Some(device) = project.library.battery(&storage.battery_id) {
            add("battery", &device.id, &device.manufacturer, &device.model, storage.units);
        }
        if let crate::plant::Coupling::AcCoupled { battery_inverter_id } = &storage.coupling {
            if let Some(device) = project.library.battery_inverter(battery_inverter_id) {
                add("battery_inverter", &device.id, &device.manufacturer, &device.model, 1);
            }
        }
        if let Some(device) = storage.generator_id.as_deref().and_then(|id| project.library.generator(id)) {
            add("generator", &device.id, &device.manufacturer, &device.model, 1);
        }
    }
    counts.into_values().collect()
}

/// Physical microinverter units in an inverter unit that serves modules individually (or in
/// groups of 2 or 4): every string of `n` modules needs `ceil(n / modules_per_unit)` units, and a
/// unit never spans two strings. `None` for a string inverter.
pub fn module_level_unit_count(inv: &InverterSpec, unit: &crate::plant::InverterUnit) -> Option<u32> {
    let per_unit = inv.module_level()?;
    Some(unit.mppts.iter().flatten().map(|g| g.strings * g.modules_per_string.div_ceil(per_unit)).sum())
}
