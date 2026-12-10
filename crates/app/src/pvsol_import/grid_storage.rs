// SPDX-License-Identifier: GPL-3.0-or-later
//! Grid-connected integrated AC and generator-side DC battery systems.
//!
//! PV*SOL saves the system under `Batteriesystem/BatSys`: the battery-system
//! record (`BatteryDBId` in `DB.json` `BatterySystems`, with its cells
//! embedded), the inverter it is wired to (`ConnectedWrOrMppIndex`) and the
//! coupling flags. The embedded catalog class distinguishes an AC converter
//! from a DC/DC stage on the PV inverter's battery port.
use super::{children, flag, number, path_node, value};
use crate::{e, Result};
use roxmltree::Node;
use serde_json::{json, Value};
use solarcraft_model::{
    equipment::{BatteryCells, BatteryPort, BatterySpec, Chemistry, Converter, Provenance},
    plant::{BatteryModel, CatalogRef, Coupling, EnergyUse, GridService, InverterUnit, Storage, TimedBatteryOperation},
    Project,
};

fn rating(record: &Value, key: &str, low: f64, high: f64) -> Result<f64> {
    record[key].as_f64().filter(|v| v.is_finite() && (low..=high).contains(v))
        .ok_or_else(|| e("PVSOL_IMPORT", format!("Invalid saved battery value {key}.")))
}

// The serializer saves target SOC as a 0–1 fraction, power in watts and
// daily interval boundaries in seconds (simulation samples them hourly).
fn timed(node: Node<'_, '_>, direction: &str, min_soc: f64, warnings: &mut Vec<String>) -> Option<TimedBatteryOperation> {
    let enabled = format!("Timed{direction}Enabled");
    if !flag(node, &[&enabled]) { return None; }
    let parse = || -> Option<TimedBatteryOperation> {
        let target_key = format!("Timed{direction}SocTarget");
        let power_key = format!("Timed{direction}Power");
        let count_key = format!("Timed{direction}NrOfPeriods");
        let target = number::<f64>(node, &[&target_key])? * 100.0;
        let power = number::<f64>(node, &[&power_key])? / 1000.0;
        let count = number::<usize>(node, &[&count_key])?;
        if !(min_soc..=100.0).contains(&target) || !power.is_finite() || !(0.0..=100000.0).contains(&power) || power == 0.0 || !(1..=3).contains(&count) { return None; }
        let mut periods = Vec::new();
        for i in 1..=count {
            let start = format!("Timed{direction}StartTime{i}");
            let end = format!("Timed{direction}EndTime{i}");
            let a = number::<u32>(node, &[&start])?;
            let b = number::<u32>(node, &[&end])?;
            if a >= 86400 || b > 86400 { return None; }
            periods.push([a,b]);
        }
        Some(TimedBatteryOperation { target_soc_pct: target, power_kw: power, periods })
    };
    let result = parse();
    if result.is_none() { warnings.push(format!("The enabled timed battery {direction} settings are invalid or incomplete; self-consumption dispatch is used.")); }
    result
}

/// Resolve the topology and all required ratings before changing the project.
pub(super) fn apply(project: &mut Project, root: Node<'_, '_>, db: &Value, sha: &str, warnings: &mut Vec<String>) -> Result<()> {
    let Some(group) = path_node(root, &["Batteriesystem"]) else {
        return Err(e("PVSOL_IMPORT", "The selected storage design has no saved battery system."));
    };
    let systems: Vec<_> = children(group, "BatSys").collect();
    if !(1..=32).contains(&systems.len()) {
        return Err(e("PVSOL_IMPORT", "The archive must contain between 1 and 32 battery configurations."));
    }
    let mut staged_warnings = Vec::new();
    let prepared = systems.into_iter().map(|node| prepare(project, root, node, db, sha, &mut staged_warnings))
        .collect::<Result<Vec<_>>>()?;
    let mut bindings = std::collections::HashSet::new();
    for (unit, _) in prepared.iter().filter_map(|bank| bank.hybrid_port.as_ref()) {
        if !bindings.insert(unit.clone()) {
            return Err(e("PVSOL_IMPORT", format!("Several DC battery configurations bind the same inverter '{unit}'.")));
        }
    }
    let hybrids = bindings.len();
    project.storage = None;
    project.additional_storage.clear();
    let mut configured = std::collections::HashSet::new();
    for bank in prepared {
        if let Some((id, port)) = bank.hybrid_port {
            let unit = project.electrical.inverters.iter_mut().find(|unit| unit.id == id)
                .expect("physical hybrid inverter verified before import");
            let record = project.library.inverters.iter().position(|inverter| inverter.id == unit.inverter_id)
                .expect("hybrid equipment verified before import");
            if configured.insert(unit.inverter_id.clone()) {
                project.library.inverters[record].battery_port = Some(port);
            } else if project.library.inverters[record].battery_port.as_ref() != Some(&port) {
                // Two identical inverter models can have distinct saved battery-side converters.
                let mut inverter = project.library.inverters[record].clone();
                let alias = format!("{}-dc-{}", inverter.id, unit.id);
                inverter.id = alias.clone();
                let mut suffix = 2;
                while project.library.inverter(&inverter.id).is_some() {
                    inverter.id = format!("{alias}-{suffix}");
                    suffix += 1;
                }
                inverter.battery_port = Some(port);
                unit.inverter_id.clone_from(&inverter.id);
                project.library.inverters.push(inverter);
            }
        }
        project.library.batteries.retain(|battery| battery.id != bank.spec.id);
        project.library.batteries.push(bank.spec);
        if project.storage.is_none() { project.storage = Some(bank.storage); }
        else { project.additional_storage.push(bank.storage); }
    }
    warnings.extend(staged_warnings);
    if hybrids > 1 {
        warnings.push(format!("SolarCraft restored {hybrids} independent hybrid ports. They use their own DC input and battery limits, share the grid export limit, and respond to the bus in the saved battery order before any AC banks."));
    } else if !project.additional_storage.is_empty() && hybrids == 1 {
        warnings.push("The DC bank uses its bound hybrid inverter. It charges from that inverter's PV surplus and serves demand before the AC battery groups respond to the remaining bus balance. SolarCraft prevents opposing bank transfers within the same hour.".into());
    } else if !project.additional_storage.is_empty() {
        warnings.push("The shared AC bus allocates PV surplus and demand in proportion to each battery group's nominal converter rating. Each group keeps its own limits, SOC, and timed controls.".into());
    }
    warnings.push("The detailed batteries use embedded cell ratings and converter curves, start fully charged, and otherwise use self-consumption dispatch. Boost, float and equalisation charging stages require separate migration.".into());
    Ok(())
}

struct PreparedBank {
    spec: BatterySpec,
    storage: Storage,
    hybrid_port: Option<(String, BatteryPort)>,
}

/// Connection indices count saved inverter configurations or occupied trackers, depending on topology.
/// The imported design expands quantity into individual units in the same configuration order.
fn bound_hybrid<'a>(project: &'a Project, root: Node<'_, '_>, mut index: usize, generator_side: bool) -> Result<&'a InverterUnit> {
    let missing = || e("PVSOL_IMPORT", "The battery points to an inverter configuration or tracker that was not imported.");
    let mut first = 0;
    let rows = children(root, "Wechselrichter").flat_map(|node| children(node, "Verschaltung"))
        .flat_map(|node| children(node, "WRObj"));
    for row in rows {
        let units = number::<usize>(row, &["Haeufigkeit"]).filter(|n| (1..=128).contains(n)).ok_or_else(missing)?;
        let unit = project.electrical.inverters.get(first).ok_or_else(missing)?;
        let trackers = unit.mppts.iter().filter(|tracker| !tracker.is_empty()).count();
        let connections = if generator_side { trackers } else { 1 };
        if index < connections {
            if units != 1 {
                return Err(e("PVSOL_IMPORT", "The DC battery targets a repeated inverter configuration. Its individual physical inverter assignment requires separate migration."));
            }
            if generator_side && trackers > 1 {
                return Err(e("PVSOL_IMPORT", "The DC battery targets one occupied tracker on a multi-tracker inverter. SolarCraft's hybrid definition covers the whole inverter."));
            }
            return Ok(unit);
        }
        index -= connections;
        first += units;
    }
    Err(missing())
}

fn prepare(project: &Project, root: Node<'_, '_>, node: Node<'_, '_>, db: &Value, sha: &str, warnings: &mut Vec<String>) -> Result<PreparedBank> {
    let count = number::<u32>(node, &["AnzahlBatterieSysteme"]).filter(|count| (1..=128).contains(count))
        .ok_or_else(|| e("PVSOL_IMPORT", "The saved battery quantity must be between 1 and 128."))?;
    let id = value(node, &["BatteryDBId"]).filter(|v| !v.is_empty() && v.len() <= 80)
        .ok_or_else(|| e("PVSOL_IMPORT", "The saved battery system has no database ID."))?;
    let revisions: Vec<_> = db["BatterySystems"].as_array().into_iter().flatten()
        .filter(|r| r["Id"].as_str().is_some_and(|x| x.eq_ignore_ascii_case(id))).collect();
    let [system] = revisions.as_slice() else {
        return Err(e("PVSOL_IMPORT", "The saved battery system must have one identifiable embedded revision."));
    };
    let xml_ac = flag(node, &["IsAcKopplung"]);
    let xml_dc = flag(node, &["IsDcKopplungGenerator"]);
    let xml_link = flag(node, &["IsDcKopplungZwischenkreis"]);
    let ac = match (system["Coupling"].as_i64(), xml_ac, xml_dc, xml_link) {
        // The shipped AC system still carries the DC generator-side template flag.
        (Some(1), _, _, _) | (None | Some(0), true, false, false) => true,
        (None | Some(0 | 2), false, true, false) => false,
        // Catalog coupling 3 is the DC-link connection (PV*SOL's report: "DC intermediate
        // circuit"); hybrid systems saved this way may still carry the generator-side flag.
        (Some(3), false, _, _) => false,
        _ => return Err(e("PVSOL_IMPORT", "The saved battery coupling is unsupported or conflicts with the embedded equipment.")),
    };
    let version = system["Version"].as_i64().unwrap_or(0);
    let battery = &system["Battery"];
    let chemistry_code = battery["BatteryType"].as_u64().and_then(|code| u32::try_from(code).ok());
    let chemistry = match chemistry_code {
        Some(101..=199) => Chemistry::LeadAcid, Some(201) => Chemistry::Lfp,
        Some(202..=206) => Chemistry::Nmc, _ => Chemistry::Other,
    };
    let per_string = system["NumberOfBatteriesPerString"].as_u64().filter(|v| (1..=1000).contains(v)).unwrap_or(1) as u32;
    let strings = system["NumberOfBatteryStrings"].as_u64().filter(|v| (1..=1000).contains(v)).unwrap_or(1) as u32;
    let series_cells = battery["NumberOfCellsSerie"].as_u64().and_then(|v| u32::try_from(v).ok())
        .and_then(|v| v.checked_mul(per_string)).filter(|v| (1..=10_000).contains(v))
        .ok_or_else(|| e("PVSOL_IMPORT", "Invalid series cell count in the saved battery system."))?;
    let parallel = battery["NumberOfCellsParallel"].as_u64().and_then(|v| u32::try_from(v).ok()).filter(|v| (1..=1000).contains(v)).unwrap_or(1);
    let cells = BatteryCells {
        chemistry_code, cell_voltage_v: rating(battery, "RatedVoltage", 0.1, 100.0)?, series: series_cells,
        // Published Ah is per catalog cell; parallel cells multiply it.
        parallel, strings,
        // InternalResistance is per catalog battery (block); convert it to one cell.
        internal_resistance_ohm: rating(battery, "InternalResistance", 0.0, 100.0)? * f64::from(parallel)
            / battery["NumberOfCellsSerie"].as_f64().filter(|v| *v >= 1.0).unwrap_or(1.0),
        capacity_ah_by_hours: [(0.167, "CapacityAt0167"), (0.5, "CapacityAt05"), (1.0, "CapacityAt1"),
            (5.0, "CapacityAt5"), (10.0, "CapacityAt10"), (100.0, "CapacityAt100")].into_iter()
            .filter_map(|(h, key)| battery[key].as_f64().filter(|x| (0.001..=1e8).contains(x)).map(|x| [h, x]))
            .collect(),
        cycles_by_dod: [(20.0, "LifeCycles20"), (40.0, "LifeCycles40"), (60.0, "LifeCycles60"), (80.0, "LifeCycles80")]
            .into_iter().filter_map(|(depth, key)| battery[key].as_f64().filter(|x| (1.0..=1e8).contains(x)).map(|x| [depth, x])).collect(),
    };
    rating(battery, "CapacityAt10", 0.001, 1e8)?;
    let nominal_w = rating(system, "NominalPower", 1.0, 1e8)?;
    let charge_w = rating(system, "MaxCharge", 1.0, 1e8)?;
    let discharge_w = rating(system, "MaxDischarge", 1.0, 1e8)?;
    let soc_min = rating(system, "SocMin", 0.0, 0.99)? * 100.0;
    let curve = [(0.0, "E0"), (0.05, "E5"), (0.10, "E10"), (0.20, "E20"), (0.30, "E30"), (0.50, "E50"), (0.75, "E75"), (1.0, "E100")]
        .into_iter().map(|(x, key)| rating(system, key, 0.01, 1.0).map(|eta| [x, eta])).collect::<Result<Vec<_>>>()?;
    let pack_v = cells.pack_voltage();
    let lead = chemistry == Chemistry::LeadAcid;
    let battery_id = format!("pvsol-battery-system-{id}");
    let catalog_ref = CatalogRef { family: "batterysystem".into(), id: id.to_owned(), version, source_sha256: sha.to_owned(), dataset: "BatterySystems".into() };
    let mut spec = BatterySpec {
        catalog_ref: Some(catalog_ref), id: battery_id.clone(), provenance: Provenance::Imported, chemistry,
        manufacturer: system.pointer("/Company/Name").and_then(Value::as_str).unwrap_or_default().to_owned(),
        model: system["Name"].as_str().unwrap_or("Battery system").to_owned(),
        capacity_kwh: cells.energy_kwh(), nominal_voltage_v: pack_v, soc_min_pct: soc_min, soc_max_pct: 100.0,
        p_charge_max_kw: charge_w / 1000.0, p_discharge_max_kw: discharge_w / 1000.0,
        roundtrip_efficiency: if lead { 0.85 } else { 0.95 },
        self_discharge_pct_per_month: rating(battery, "Selfdischarge", 0.0, 1.0)? * 100.0,
        cycle_life: cells.cycles_at(80.0).unwrap_or(if lead { 1500.0 } else { 6000.0 }),
        cells: Some(cells), converter: None,
        unverified: json!({"boost_soc": [system["SocBoostStart"], system["SocBoostEnd"]], "float_soc_start": system["SocFloatStart"]})
            .as_object().unwrap().clone(),
        datasheet_ref: String::new(), cell_model: None,
    };
    let (coupling, hybrid_port) = if ac {
        if xml_dc || xml_link {
            warnings.push("The embedded battery system specifies AC coupling. SolarCraft uses its integrated AC converter despite the conflicting saved DC flag.".into());
        }
        spec.converter = Some(Converter {
            p_rated_w: nominal_w, p_charge_max_w: charge_w, p_discharge_max_w: discharge_w,
            efficiency_curve: curve, standby_w: 0.0,
        });
        (Coupling::Integrated, None)
    } else {
        if count != 1 {
            return Err(e("PVSOL_IMPORT", "Multiple DC units on a single hybrid inverter port need separate migration."));
        }
        let index = number::<usize>(node, &["ConnectedWrOrMppIndex"])
            .ok_or_else(|| e("PVSOL_IMPORT", "The archive is missing the DC battery's inverter or tracker index."))?;
        // The serializer may leave the generator flag set on a catalog DC-link system.
        let generator_side = system["Coupling"].as_i64() != Some(3) && xml_dc;
        let unit = bound_hybrid(project, root, index, generator_side)?;
        project.library.inverter(&unit.inverter_id)
            .ok_or_else(|| e("PVSOL_IMPORT", "The battery inverter record is missing from the project library."))?;
        spec.unverified.insert("pack_voltage_window".into(), json!("±20 % of nominal (the archive stores no converter voltage window)"));
        if system["Coupling"].as_i64() == Some(3) {
            warnings.push("The battery system is connected to the inverter's DC link; SolarCraft models it on the hybrid inverter's DC battery port.".into());
        }
        let port = BatteryPort {
            v_min: pack_v * 0.8, v_max: pack_v * 1.2, p_charge_max_w: charge_w, p_discharge_max_w: discharge_w,
            dc_dc_efficiency: curve.iter().find(|k| k[0] == 0.5).map_or(0.95, |k| k[1]),
            efficiency_curve: curve, p_rated_w: Some(nominal_w),
        };
        (Coupling::DcHybrid { unit_id: unit.id.clone() }, Some((unit.id.clone(), port)))
    };
    let scale = |mut control: TimedBatteryOperation| {
        // The archive saves this power per unit. The native timer limits the whole group.
        control.power_kw *= f64::from(count);
        control
    };
    let timed_charge = timed(node, "Charge", soc_min, warnings).map(scale);
    let timed_discharge = timed(node, "Discharge", soc_min, warnings).map(scale);
    if !ac && timed_charge.is_some() {
        warnings.push("For timed charging on a hybrid inverter, SolarCraft uses available PV surplus and grid charging when the shared inverter is not delivering AC; simultaneous AC output and reverse grid charging are not modeled.".into());
    }
    let storage = Storage {
        battery_id, units: count, coupling,
        model: BatteryModel::Detailed, soc_min_pct: soc_min, soc_max_pct: 100.0, initial_soc_pct: 100.0,
        backup_reserve_pct: 0.0, grid_services_pct: 0.0,
        charge_priority: vec![EnergyUse::Backup, EnergyUse::SelfConsumption, EnergyUse::GridServices],
        grid_charge_backup: false, grid_service: GridService::None, outages: vec![], generator_id: None, timed_charge, timed_discharge, strategy: Default::default(),
    };
    Ok(PreparedBank { spec, storage, hybrid_port })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imports_timed_settings_from_archive_units_and_rejects_invalid_periods() {
        let xml = r#"<BatSys><TimedChargeEnabled>true</TimedChargeEnabled>
            <TimedChargeSocTarget><Value>0.8</Value></TimedChargeSocTarget><TimedChargePower><Value>2000</Value></TimedChargePower>
            <TimedChargeNrOfPeriods><Value>1</Value></TimedChargeNrOfPeriods><TimedChargeStartTime1><Value>79200</Value></TimedChargeStartTime1>
            <TimedChargeEndTime1><Value>7200</Value></TimedChargeEndTime1></BatSys>"#;
        let doc = roxmltree::Document::parse(xml).unwrap();
        let mut warnings = vec![];
        let t = timed(doc.root_element(), "Charge", 5.0, &mut warnings).unwrap();
        assert_eq!(t.target_soc_pct, 80.0);
        assert_eq!(t.power_kw, 2.0);
        assert_eq!(t.periods, vec![[79200, 7200]]);
        assert!(warnings.is_empty());
        let bad = xml.replace("79200", "99999");
        let doc = roxmltree::Document::parse(&bad).unwrap();
        assert!(timed(doc.root_element(), "Charge", 5.0, &mut warnings).is_none());
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn dc_binding_counts_saved_configurations_and_uses_the_selected_inverter() {
        use solarcraft_model::plant::StringGroup;

        let source = r#"<Project><Wechselrichter><Verschaltung>
            <WRObj><Haeufigkeit>2</Haeufigkeit></WRObj>
            <WRObj><Haeufigkeit>1</Haeufigkeit></WRObj>
            </Verschaltung></Wechselrichter></Project>"#;
        let doc = roxmltree::Document::parse(source).unwrap();
        let mut p = Project::new("test", "Connection", 0.0, 0.0);
        let array = p.arrays[0].id.clone();
        let strings = vec![StringGroup {
            array_id: array, modules_per_string: 8, strings: 1, series_chain: None, optimizer: None,
        }];
        for id in ["first-1", "first-2", "second"] {
            let mut mppts = vec![strings.clone(), vec![]];
            if id != "second" { mppts[1] = strings.clone(); }
            p.electrical.inverters.push(InverterUnit {
                id: id.into(), name: id.into(), inverter_id: "model".into(),
                mppts, interconnected: vec![],
            });
        }
        let root = doc.root_element();
        assert_eq!(bound_hybrid(&p, root, 1, false).unwrap().id, "second");
        assert_eq!(bound_hybrid(&p, root, 2, true).unwrap().id, "second");
        assert!(bound_hybrid(&p, root, 0, false).is_err());
        assert!(bound_hybrid(&p, root, 1, true).is_err());
        p.electrical.inverters[2].mppts[1] = strings;
        assert!(bound_hybrid(&p, root, 2, true).is_err());
    }
}
