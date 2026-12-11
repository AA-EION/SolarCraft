// SPDX-License-Identifier: GPL-3.0-or-later
//! Additional equipment categories of the user library (CAT-013): trackers, mounting systems,
//! protection devices (fuses, circuit breakers, surge protective devices), cables and thermal
//! equipment (heat pump, boiler, hot-water tank).
//!
//! Each category has a schema (`schemas`), a validator that returns the canonical record
//! (`canonical`) and structured search over the library (`search`). Records live in the same user
//! library as modules and inverters, so the existing exchange formats (`solarcraft-library/1`
//! JSON and CSV, `library_export` / `library_import_data`) carry them unchanged.
//!
//! A category record can be pinned into a project (`pin`): an embedded copy with its provenance
//! in `library.pinned_categories`, used by the bill of materials, the protection-rating check and
//! `apply_tracker` (see `solarcraft_model::pinned`). `library_pin` still refuses them
//! (`NOT_PINNABLE`; use `category_pin`). Pinned records never reach the hourly simulation; a
//! tracker's geometry reaches it only when `apply_tracker` copies it into an array's tracker settings. Standard ratings of protection devices reuse the lists of
//! `solarcraft_model::devices` and are offered as `standard` hints, not enforced: manufacturers make
//! other ratings too.
use crate::userlib::Item;
use crate::{e, Result};
use serde_json::{json, Map, Value};
use solarcraft_model::devices::{AC_BREAKER_LARGE_A, AC_BREAKER_RATINGS_A, AC_SPD_UC_V, DC_VOLTAGE_CLASSES_V, FUSE_RATINGS_A};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ty { Text, Number, Integer, Bool, Choice(&'static [&'static str]), Curve }

pub struct Field {
    pub name: &'static str,
    pub ty: Ty,
    pub unit: &'static str,
    pub required: bool,
    pub min: Option<f64>,
    pub max: Option<f64>,
    /// Common standard values (hint for pickers and the editor).
    pub standard: &'static [f64],
}

const fn f(name: &'static str, ty: Ty, unit: &'static str, required: bool, min: Option<f64>, max: Option<f64>) -> Field { Field { name, ty, unit, required, min, max, standard: &[] } }
const fn std_f(name: &'static str, unit: &'static str, required: bool, standard: &'static [f64]) -> Field { Field { name, ty: Ty::Number, unit, required, min: Some(0.0), max: None, standard } }

pub struct Category { pub kind: &'static str, pub group: &'static str, pub label: &'static str, pub fields: &'static [Field] }

const AC_BREAKER_ALL_A: [f64; 21] = {
    let mut out = [0.0; 21];
    let mut i = 0;
    while i < AC_BREAKER_RATINGS_A.len() { out[i] = AC_BREAKER_RATINGS_A[i]; i += 1; }
    let mut j = 0;
    while j < AC_BREAKER_LARGE_A.len() { out[i + j] = AC_BREAKER_LARGE_A[j]; j += 1; }
    out
};

use Ty::*;
const POS: Option<f64> = Some(0.0);

pub static CATEGORIES: &[Category] = &[
    Category { kind: "tracker", group: "mounting", label: "Tracker", fields: &[
        f("tracker_type", Choice(&["single_axis_horizontal", "single_axis_tilted", "dual_axis"]), "", true, None, None),
        f("rotation_min_deg", Number, "deg", true, Some(-180.0), Some(0.0)),
        f("rotation_max_deg", Number, "deg", true, Some(0.0), Some(180.0)),
        f("axis_tilt_deg", Number, "deg", false, Some(0.0), Some(45.0)),
        f("backtracking", Bool, "", false, None, None),
        f("max_wind_stow_ms", Number, "m/s", false, Some(1.0), Some(100.0)),
        f("power_consumption_w", Number, "W", false, POS, None),
        f("pitch_min_m", Number, "m", false, POS, None),
    ] },
    Category { kind: "mounting_system", group: "mounting", label: "Mounting system", fields: &[
        f("mount_type", Choice(&["flat_roof_ballasted", "flat_roof_tilted", "pitched_roof", "facade", "ground_fixed", "carport", "pole"]), "", true, None, None),
        f("tilt_min_deg", Number, "deg", false, Some(0.0), Some(90.0)),
        f("tilt_max_deg", Number, "deg", false, Some(0.0), Some(90.0)),
        f("module_orientation", Choice(&["portrait", "landscape", "both"]), "", false, None, None),
        f("max_wind_speed_ms", Number, "m/s", false, Some(1.0), Some(100.0)),
        f("max_snow_load_kn_m2", Number, "kN/m²", false, POS, Some(20.0)),
        f("weight_kg_per_kwp", Number, "kg/kWp", false, POS, None),
        f("material", Text, "", false, None, None),
    ] },
    Category { kind: "fuse", group: "protection", label: "Fuse", fields: &[
        std_f("rated_current_a", "A", true, &FUSE_RATINGS_A),
        std_f("rated_voltage_v", "V", true, &DC_VOLTAGE_CLASSES_V),
        f("current_type", Choice(&["dc", "ac"]), "", false, None, None),
        f("fuse_class", Choice(&["gPV", "gG", "gL", "aR", "aM"]), "", false, None, None),
        f("breaking_capacity_ka", Number, "kA", false, POS, Some(300.0)),
        f("size", Text, "", false, None, None),
    ] },
    Category { kind: "circuit_breaker", group: "protection", label: "Circuit breaker", fields: &[
        std_f("rated_current_a", "A", true, &AC_BREAKER_ALL_A),
        f("rated_voltage_v", Number, "V", true, Some(1.0), Some(5000.0)),
        f("poles", Integer, "", true, Some(1.0), Some(4.0)),
        f("current_type", Choice(&["ac", "dc"]), "", false, None, None),
        f("curve", Choice(&["B", "C", "D", "K", "Z"]), "", false, None, None),
        f("breaking_capacity_ka", Number, "kA", false, POS, Some(300.0)),
        f("residual_ma", Number, "mA", false, POS, Some(1000.0)),
    ] },
    Category { kind: "spd", group: "protection", label: "Surge protective device", fields: &[
        f("spd_type", Choice(&["type1", "type2", "type1_2", "type3"]), "", true, None, None),
        f("current_type", Choice(&["ac", "dc"]), "", true, None, None),
        std_f("uc_v", "V", true, &AC_SPD_UC_V),
        f("up_kv", Number, "kV", false, POS, Some(20.0)),
        f("in_ka", Number, "kA", false, POS, Some(200.0)),
        f("imax_ka", Number, "kA", false, POS, Some(400.0)),
        f("iimp_ka", Number, "kA", false, POS, Some(100.0)),
    ] },
    Category { kind: "cable", group: "cable", label: "Cable", fields: &[
        f("conductor", Choice(&["copper", "aluminium"]), "", true, None, None),
        f("cross_section_mm2", Number, "mm²", true, Some(0.1), Some(2000.0)),
        f("cores", Integer, "", false, Some(1.0), Some(61.0)),
        f("insulation", Choice(&["xlpe", "pvc", "epr", "rubber", "halogen_free"]), "", false, None, None),
        f("use", Choice(&["dc_string", "dc_main", "ac", "communication"]), "", false, None, None),
        f("rated_voltage_v", Number, "V", false, Some(1.0), Some(50000.0)),
        f("max_conductor_temp_c", Number, "°C", false, Some(40.0), Some(300.0)),
        f("resistance_ohm_per_km", Number, "Ω/km", false, POS, None),
        f("ampacity_a", Number, "A", false, POS, None),
        f("outer_diameter_mm", Number, "mm", false, POS, None),
    ] },
    Category { kind: "ev_vehicle", group: "mobility", label: "Electric vehicle", fields: &[
        f("vehicle_class", Choice(&["compact", "family", "suv", "van", "truck", "bus"]), "", false, None, None),
        f("battery_kwh", Number, "kWh", true, Some(1.0), Some(1000.0)),
        f("ac_charge_kw", Number, "kW", true, Some(0.1), Some(500.0)),
        f("dc_charge_kw", Number, "kW", false, POS, Some(1500.0)),
        f("consumption_kwh_per_100km", Number, "kWh/100 km", true, Some(1.0), Some(500.0)),
        f("v2g_capable", Bool, "", false, None, None),
        f("v2g_discharge_kw", Number, "kW", false, POS, Some(500.0)),
    ] },
    Category { kind: "heat_pump", group: "thermal", label: "Heat pump", fields: &[
        f("hp_type", Choice(&["air_water", "brine_water", "water_water", "air_air"]), "", true, None, None),
        f("rated_heating_kw", Number, "kW", true, Some(0.1), Some(5000.0)),
        f("cop_a7w35", Number, "", true, Some(1.0), Some(10.0)),
        f("cop_curve", Curve, "°C → COP", false, None, None),
        f("max_flow_temp_c", Number, "°C", false, Some(20.0), Some(95.0)),
        f("min_ambient_c", Number, "°C", false, Some(-60.0), Some(30.0)),
        f("refrigerant", Text, "", false, None, None),
        f("electric_backup_kw", Number, "kW", false, POS, None),
    ] },
    Category { kind: "boiler", group: "thermal", label: "Boiler", fields: &[
        f("fuel", Choice(&["gas", "oil", "pellets", "electric", "other"]), "", true, None, None),
        f("rated_kw", Number, "kW", true, Some(0.1), Some(10000.0)),
        f("efficiency", Number, "", true, Some(0.3), Some(1.2)),
        f("min_modulation_pct", Number, "%", false, Some(0.0), Some(100.0)),
        f("max_flow_temp_c", Number, "°C", false, Some(20.0), Some(120.0)),
    ] },
    Category { kind: "hot_water_tank", group: "thermal", label: "Hot water tank", fields: &[
        f("volume_l", Number, "l", true, Some(1.0), Some(100000.0)),
        f("height_mm", Number, "mm", false, Some(100.0), Some(10000.0)),
        f("standing_loss_kwh_per_day", Number, "kWh/day", false, POS, Some(100.0)),
        f("max_temp_c", Number, "°C", false, Some(30.0), Some(110.0)),
        f("heating_coil_kw", Number, "kW", false, POS, None),
        f("insulation_mm", Number, "mm", false, POS, None),
    ] },
];

pub fn is_category(kind: &str) -> bool { CATEGORIES.iter().any(|c| c.kind == kind) }
pub fn category(kind: &str) -> Option<&'static Category> { CATEGORIES.iter().find(|c| c.kind == kind) }
pub fn kinds() -> Vec<&'static str> { CATEGORIES.iter().map(|c| c.kind).collect() }

/// Every field name of every category (CSV header recognition).
pub fn field_names() -> impl Iterator<Item = &'static str> { CATEGORIES.iter().flat_map(|c| c.fields.iter().map(|x| x.name)) }
/// Whether `path` is a text field of some category (CSV cells keep their text).
pub fn is_text_field(path: &str) -> bool {
    CATEGORIES.iter().flat_map(|c| c.fields.iter()).any(|x| x.name == path && matches!(x.ty, Text | Choice(_)))
}

fn ty_name(t: &Ty) -> &'static str {
    match t { Text => "text", Number => "number", Integer => "integer", Bool => "boolean", Choice(_) => "choice", Curve => "curve" }
}

/// Schemas of every category for editors and API clients.
pub fn schemas() -> Value {
    let common = json!([
        {"name": "id", "type": "text", "required": true},
        {"name": "manufacturer", "type": "text", "required": true},
        {"name": "model", "type": "text", "required": true},
        {"name": "description", "type": "text", "required": false},
        {"name": "datasheet_ref", "type": "text", "required": false},
    ]);
    let cats: Vec<Value> = CATEGORIES.iter().map(|c| json!({
        "kind": c.kind, "group": c.group, "label": c.label,
        "fields": c.fields.iter().map(|x| {
            let mut o = json!({"name": x.name, "type": ty_name(&x.ty), "unit": x.unit, "required": x.required});
            if let Choice(v) = x.ty { o["values"] = json!(v); }
            if let Some(m) = x.min { o["min"] = json!(m); }
            if let Some(m) = x.max { o["max"] = json!(m); }
            if !x.standard.is_empty() { o["standard"] = json!(x.standard); }
            o
        }).collect::<Vec<_>>(),
    })).collect();
    json!({"schema": "solarcraft-categories/1", "common_fields": common, "categories": cats, "pinnable": true, "pin_method": "category_pin"})
}

fn bad(m: String) -> crate::AppError { e("EQUIPMENT_INVALID", m) }

fn number(kind: &str, name: &str, v: &Value) -> Result<f64> {
    let n = v.as_f64().ok_or_else(|| bad(format!("{kind}: {name} must be a number")))?;
    if !n.is_finite() { return Err(bad(format!("{kind}: {name} must be finite"))); }
    Ok(n)
}

/// Validate a record of a category and return it in canonical form (trimmed text, `provenance`
/// defaulting to `user`, unknown fields kept as they are).
pub fn canonical(kind: &str, record: &Value) -> Result<Value> {
    let cat = category(kind).ok_or_else(|| e("INVALID_ARGUMENT", format!("'{kind}' is not a catalog category")))?;
    let mut rec = record.as_object().cloned().ok_or_else(|| bad(format!("{kind}: a record must be an object")))?;
    for key in ["id", "manufacturer", "model"] {
        match rec.get(key) {
            Some(Value::String(s)) => { let t = s.trim().to_string(); rec.insert(key.into(), json!(t)); }
            None if key == "manufacturer" => { rec.insert(key.into(), json!("")); }
            Some(Value::Null) | None => return Err(bad(format!("{kind}: {key} is required"))),
            Some(_) => return Err(bad(format!("{kind}: {key} must be text"))),
        }
    }
    for key in ["id", "model"] { if rec[key].as_str().is_some_and(str::is_empty) { return Err(bad(format!("{kind}: {key} is required"))); } }
    if !rec.contains_key("provenance") { rec.insert("provenance".into(), json!("user")); }
    for x in cat.fields {
        let v = rec.get(x.name).filter(|v| !v.is_null()).cloned();
        let Some(v) = v else {
            if x.required { return Err(bad(format!("{kind}: {} is required", x.name))); }
            rec.remove(x.name);
            continue;
        };
        match &x.ty {
            Text => { let s = v.as_str().ok_or_else(|| bad(format!("{kind}: {} must be text", x.name)))?.trim().to_string(); rec.insert(x.name.into(), json!(s)); }
            Bool => { v.as_bool().ok_or_else(|| bad(format!("{kind}: {} must be true or false", x.name)))?; }
            Choice(values) => {
                let s = v.as_str().ok_or_else(|| bad(format!("{kind}: {} must be one of {}", x.name, values.join(", "))))?;
                let found = values.iter().find(|c| c.eq_ignore_ascii_case(s.trim())).ok_or_else(|| bad(format!("{kind}: {} must be one of {}", x.name, values.join(", "))))?;
                rec.insert(x.name.into(), json!(found));
            }
            Number | Integer => {
                let n = number(kind, x.name, &v)?;
                if matches!(x.ty, Integer) && n.fract() != 0.0 { return Err(bad(format!("{kind}: {} must be a whole number", x.name))); }
                if x.min == Some(0.0) && n <= 0.0 && x.required { return Err(bad(format!("{kind}: {} must be positive", x.name))); }
                if let Some(m) = x.min { if n < m { return Err(bad(format!("{kind}: {} must be at least {m} {}", x.name, x.unit))); } }
                if let Some(m) = x.max { if n > m { return Err(bad(format!("{kind}: {} must be at most {m} {}", x.name, x.unit))); } }
                if matches!(x.ty, Integer) { rec.insert(x.name.into(), json!(n as i64)); }
            }
            Curve => {
                let pts = v.as_array().ok_or_else(|| bad(format!("{kind}: {} must be a list of [ambient °C, COP] pairs", x.name)))?;
                let mut last = f64::NEG_INFINITY;
                for p in pts {
                    let pair = p.as_array().filter(|a| a.len() == 2).ok_or_else(|| bad(format!("{kind}: {} needs [temperature, value] pairs", x.name)))?;
                    let (t, c) = (number(kind, x.name, &pair[0])?, number(kind, x.name, &pair[1])?);
                    if t <= last { return Err(bad(format!("{kind}: {} temperatures must ascend", x.name))); }
                    if !(1.0..=10.0).contains(&c) { return Err(bad(format!("{kind}: {} values must be between 1 and 10", x.name))); }
                    last = t;
                }
            }
        }
    }
    // Cross-field rules.
    let num = |k: &str| rec.get(k).and_then(Value::as_f64);
    match kind {
        "tracker" => if num("rotation_min_deg") >= num("rotation_max_deg") { return Err(bad("tracker: rotation_min_deg must be below rotation_max_deg".into())); },
        "mounting_system" => if let (Some(a), Some(b)) = (num("tilt_min_deg"), num("tilt_max_deg")) { if a > b { return Err(bad("mounting_system: tilt_min_deg must not exceed tilt_max_deg".into())); } },
        "ev_vehicle" => {
            if num("v2g_discharge_kw").is_some_and(|x| x > 0.0) && rec.get("v2g_capable").and_then(Value::as_bool) != Some(true) { return Err(bad("ev_vehicle: v2g_discharge_kw needs v2g_capable".into())); }
            if rec.get("v2g_capable").and_then(Value::as_bool) == Some(true) && !num("v2g_discharge_kw").is_some_and(|x| x > 0.0) { return Err(bad("ev_vehicle: a V2G-capable vehicle needs v2g_discharge_kw".into())); }
        }
        "spd" => {
            if rec["current_type"] == "ac" && !(num("uc_v").is_some_and(|u| u > 0.0)) { return Err(bad("spd: uc_v is required".into())); }
            if rec["spd_type"] == "type1" && num("iimp_ka").is_none() { return Err(bad("spd: a type 1 device needs iimp_ka".into())); }
        }
        "fuse" if rec.get("current_type").and_then(Value::as_str) == Some("ac") && num("rated_voltage_v").is_some_and(|v| v > 1000.0) => return Err(bad("fuse: an AC fuse is rated up to 1000 V here".into())),
        _ => {}
    }
    Ok(Value::Object(rec))
}

/// Search the library files for category records. `filters` maps a field to an exact value (text or
/// number) or `{min, max}`. Text filters compare case-insensitively.
pub fn search(libs: &[(String, std::path::PathBuf)], category_kind: Option<&str>, query: &str, filters: &Value, limit: usize) -> Result<Vec<Value>> {
    if let Some(k) = category_kind { if !is_category(k) { return Err(e("INVALID_ARGUMENT", format!("'{k}' is not a catalog category; use {}", kinds().join(", ")))); } }
    let want: Vec<&str> = match category_kind { Some(k) => vec![k], None => kinds() };
    let fobj: Map<String, Value> = match filters { Value::Null => Map::new(), Value::Object(m) => m.clone(), _ => return Err(e("INVALID_ARGUMENT", "filters must be an object")) };
    let mut out = vec![];
    for (tag, lib) in libs {
        for kind in &want {
            let items: Vec<Item> = crate::shared_library::list_readonly(lib, Some(kind), Some(query), 10_000)?;
            for it in items {
                if fobj.iter().all(|(k, cond)| matches_filter(&it.record[k], cond)) {
                    let mut v = serde_json::to_value(&it).unwrap_or_default();
                    v["library"] = json!(tag);
                    out.push(v);
                }
            }
        }
    }
    out.sort_by(|a, b| (a["kind"].as_str(), a["record"]["manufacturer"].as_str(), a["record"]["model"].as_str()).cmp(&(b["kind"].as_str(), b["record"]["manufacturer"].as_str(), b["record"]["model"].as_str())));
    out.truncate(limit.clamp(1, 1000));
    Ok(out)
}

fn matches_filter(value: &Value, cond: &Value) -> bool {
    match cond {
        Value::Object(m) => {
            let Some(x) = value.as_f64() else { return false };
            m.get("min").and_then(Value::as_f64).is_none_or(|lo| x >= lo) && m.get("max").and_then(Value::as_f64).is_none_or(|hi| x <= hi)
        }
        Value::String(s) => value.as_str().is_some_and(|v| v.eq_ignore_ascii_case(s)),
        Value::Number(n) => value.as_f64().zip(n.as_f64()).is_some_and(|(a, b)| (a - b).abs() < 1e-9),
        Value::Bool(b) => value.as_bool() == Some(*b),
        _ => false,
    }
}

/// Library paths a category search reads: the personal library plus the configured folders and shared library.
pub fn default_libraries(personal: &Path) -> Vec<(String, std::path::PathBuf)> {
    let mut libs = vec![("local".to_string(), personal.to_path_buf())];
    libs.extend(crate::shared_library::configured_libraries().into_iter().map(|l| (l.tag, l.path)));
    libs
}

fn pinned_of(p: &solarcraft_model::Project, kind: &str, id: &str) -> Result<solarcraft_model::pinned::PinnedRecord> {
    p.library.pinned_categories.iter().find(|r| r.kind == kind && r.id == id).cloned().ok_or_else(|| e("NOT_FOUND", format!("{kind} '{id}' is not pinned in this project")))
}

/// Pin a library record into the project (replacing an earlier pin of the same kind and id).
/// `library_tag` names the library the record was read from (provenance).
pub fn pin(lib: &Path, library_tag: &str, project: &Path, kind: &str, id: &str) -> Result<Value> {
    if !is_category(kind) { return Err(e("INVALID_ARGUMENT", format!("'{kind}' is not a catalog category; use {}", kinds().join(", ")))); }
    let it = crate::userlib::get(lib, kind, id)?;
    let record = canonical(kind, &it.record)?;
    let pinned = solarcraft_model::pinned::PinnedRecord { kind: kind.into(), id: id.into(), record, source: solarcraft_model::pinned::PinSource { library: library_tag.into(), rev: it.rev, updated_unix: it.updated_unix }, used_by: vec![] };
    let (mut s, mut p) = crate::open(project)?;
    let list = &mut p.library.pinned_categories;
    match list.iter_mut().find(|r| r.kind == kind && r.id == id) { Some(r) => *r = pinned.clone(), None => list.push(pinned.clone()) }
    crate::save(&mut s, &p, &format!("pin {kind} {id} rev {}", it.rev))?;
    Ok(json!({"pinned": pinned, "issues": solarcraft_model::validate::validate(&p).into_iter().filter(|i| i.code.starts_with("PINNED_")).collect::<Vec<_>>()}))
}

/// Generic, illustrative vehicle classes (round numbers, not any manufacturer's data).
pub fn generic_ev_vehicles() -> Vec<Value> {
    let v = |id: &str, model: &str, class: &str, kwh: f64, ac: f64, dc: f64, cons: f64, v2g: Option<f64>| {
        let mut r = json!({"id": id, "manufacturer": "Generic", "model": model, "provenance": "generic", "vehicle_class": class, "battery_kwh": kwh, "ac_charge_kw": ac, "dc_charge_kw": dc, "consumption_kwh_per_100km": cons,
            "description": "Illustrative generic vehicle class; replace with the datasheet values of the real vehicle."});
        if let Some(kw) = v2g { r["v2g_capable"] = json!(true); r["v2g_discharge_kw"] = json!(kw); }
        r
    };
    vec![
        v("generic-ev-compact-40", "Compact EV 40 kWh", "compact", 40.0, 7.4, 50.0, 15.0, None),
        v("generic-ev-family-60", "Family EV 60 kWh", "family", 60.0, 11.0, 120.0, 17.0, None),
        v("generic-ev-suv-80-v2g", "SUV EV 80 kWh, V2G", "suv", 80.0, 11.0, 150.0, 20.0, Some(10.0)),
        v("generic-ev-van-75", "Delivery van 75 kWh", "van", 75.0, 11.0, 100.0, 26.0, None),
    ]
}

/// Save the generic vehicles into a library (new revisions; existing ids are not changed unless they differ).
pub fn save_generic_ev_vehicles(lib: &Path) -> Result<Value> {
    let mut saved = vec![];
    for r in generic_ev_vehicles() {
        let rec = canonical("ev_vehicle", &r)?;
        let id = rec["id"].as_str().unwrap_or("").to_string();
        if crate::userlib::get(lib, "ev_vehicle", &id).is_ok_and(|it| it.record == rec) { continue; }
        crate::userlib::put(lib, "ev_vehicle", &rec, "generic")?;
        saved.push(id);
    }
    Ok(json!({"saved": saved}))
}

/// Largest charge power treated as on-board AC charging (kW); faster catalog values are DC fast charging.
const AC_CHARGE_MAX_KW: f64 = 22.0;
/// AC charge power assumed when the catalog lists only a DC fast-charge power (kW).
const ASSUMED_AC_CHARGE_KW: f64 = 11.0;

/// An `ev_vehicle` record from a vehicle in the imported reference catalog (`ev` family):
/// battery, consumption, charge power (up to 22 kW as AC charging, above as DC fast charging with
/// an assumed 11 kW AC charger) and, for vehicles that can discharge, the discharge power as V2G
/// power. Returns the record and what was assumed.
pub fn ev_vehicle_from_catalog(catalog: &Path, id: &str, version: Option<i64>) -> Result<(Value, Vec<String>)> {
    let d = solarcraft_catalog::details(catalog, "ev", id, version).map_err(|x| e("NOT_FOUND", x))?;
    let raw = &d["raw"];
    let num = |k: &str| raw.get(k).and_then(Value::as_f64).filter(|v| v.is_finite() && *v > 0.0);
    let battery = num("akkuKapazitaet").ok_or_else(|| e("INVALID_ARGUMENT", format!("catalog ev {id} has no battery capacity (not a vehicle)")))?;
    let consumption = num("verbrauchInKwhPro100km").ok_or_else(|| e("INVALID_ARGUMENT", format!("catalog ev {id} has no consumption")))?;
    let mut warnings = vec![];
    let charge_kw = num("ladeLeistung").map(|w| w / 1000.0);
    let (ac, dc) = match charge_kw {
        Some(kw) if kw <= AC_CHARGE_MAX_KW => (kw, None),
        Some(kw) => { warnings.push(format!("the catalog charge power {kw} kW is DC fast charging; {ASSUMED_AC_CHARGE_KW} kW AC charging is assumed")); (ASSUMED_AC_CHARGE_KW, Some(kw)) }
        None => { warnings.push(format!("no charge power in the catalog; {ASSUMED_AC_CHARGE_KW} kW AC charging is assumed")); (ASSUMED_AC_CHARGE_KW, None) }
    };
    let name = raw.get("name").and_then(Value::as_str).unwrap_or(id);
    let manufacturer = raw.pointer("/company/name").and_then(Value::as_str).unwrap_or("");
    let mut rec = json!({"id": format!("catalog-ev-{id}"), "manufacturer": manufacturer, "model": name, "provenance": "catalog",
        "battery_kwh": battery, "ac_charge_kw": ac, "consumption_kwh_per_100km": consumption,
        "description": format!("From the imported reference catalog, ev {id} version {}.", d["version"])});
    if let Some(kw) = dc { rec["dc_charge_kw"] = json!(kw); }
    if raw.get("canDischarge").and_then(Value::as_bool) == Some(true) {
        match num("entLadeLeistung") {
            Some(w) => { rec["v2g_capable"] = json!(true); rec["v2g_discharge_kw"] = json!(w / 1000.0); }
            None => warnings.push("the vehicle can discharge but the catalog gives no discharge power; V2G is left off".into()),
        }
    }
    Ok((canonical("ev_vehicle", &rec)?, warnings))
}

/// Save a catalog vehicle into the user library as an `ev_vehicle` (unchanged records are not re-saved).
pub fn import_catalog_vehicle(catalog: &Path, lib: &Path, id: &str, version: Option<i64>) -> Result<Value> {
    let (rec, warnings) = ev_vehicle_from_catalog(catalog, id, version)?;
    let vid = rec["id"].as_str().unwrap_or("").to_string();
    if !crate::userlib::get(lib, "ev_vehicle", &vid).is_ok_and(|it| it.record == rec) { crate::userlib::put(lib, "ev_vehicle", &rec, "catalog")?; }
    Ok(json!({"vehicle": rec, "warnings": warnings}))
}

/// Fill a fleet group from a pinned vehicle (pinning it from the library first when needed):
/// battery capacity, AC charge power, V2G discharge power (only for V2G-capable vehicles) and, with
/// `daily_km`, the energy per trip (`consumption x km`, at most the battery capacity). Everything
/// else in the group stays as the user set it.
pub fn apply_vehicle(lib: &Path, project: &Path, group: usize, vehicle_id: &str, daily_km: Option<f64>) -> Result<Value> {
    if !solarcraft_model::pinned::of_kind(&crate::open(project)?.1, "ev_vehicle").any(|r| r.id == vehicle_id) { pin(lib, "local", project, "ev_vehicle", vehicle_id)?; }
    let (mut s, mut p) = crate::open(project)?;
    let r = pinned_of(&p, "ev_vehicle", vehicle_id)?;
    let fleet = p.fleet.as_mut().ok_or_else(|| e("INVALID_ARGUMENT", "the project has no fleet; configure the fleet first"))?;
    let g = fleet.groups.get_mut(group).ok_or_else(|| e("INVALID_ARGUMENT", format!("fleet group {group} does not exist")))?;
    let (kwh, ac) = (r.num("battery_kwh").unwrap_or(g.battery_kwh), r.num("ac_charge_kw").unwrap_or(g.charge_kw));
    g.battery_kwh = kwh;
    g.charge_kw = ac;
    g.discharge_kw = if r.record.get("v2g_capable").and_then(Value::as_bool) == Some(true) { r.num("v2g_discharge_kw").unwrap_or(0.0) } else { 0.0 };
    if let (Some(km), Some(c)) = (daily_km, r.num("consumption_kwh_per_100km")) {
        if !(0.0..=3000.0).contains(&km) { return Err(e("INVALID_ARGUMENT", "daily_km must be between 0 and 3000")); }
        g.trip_kwh = (c * km / 100.0).min(kwh);
    }
    g.trip_kwh = g.trip_kwh.min(kwh);
    if !g.valid() { return Err(e("INVALID_ARGUMENT", format!("the vehicle values do not fit fleet group {group} (check the charge power and any surplus-charging start)"))); }
    let pointer = format!("/fleet/groups/{group}");
    let used = &mut p.library.pinned_categories.iter_mut().find(|x| x.kind == "ev_vehicle" && x.id == vehicle_id).expect("pinned above").used_by;
    if !used.contains(&pointer) { used.push(pointer); }
    let result = json!({"group": p.fleet.as_ref().map(|f| &f.groups[group]), "vehicle": vehicle_id});
    crate::save(&mut s, &p, &format!("apply vehicle {vehicle_id} to fleet group {group}"))?;
    Ok(result)
}

pub fn unpin(project: &Path, kind: &str, id: &str) -> Result<Value> {
    let (mut s, mut p) = crate::open(project)?;
    let before = p.library.pinned_categories.len();
    p.library.pinned_categories.retain(|r| !(r.kind == kind && r.id == id));
    if p.library.pinned_categories.len() == before { return Err(e("NOT_FOUND", format!("{kind} '{id}' is not pinned in this project"))); }
    crate::save(&mut s, &p, &format!("unpin {kind} {id}"))?;
    Ok(json!({"unpinned": true}))
}

pub fn pinned(project: &Path) -> Result<Value> {
    let (_, p) = crate::open(project)?;
    Ok(json!({"pinned": p.library.pinned_categories, "protection_findings": solarcraft_model::pinned::check_protection(&p).into_iter().map(|f| json!({"code": f.code, "pointer": f.pointer, "message": f.message})).collect::<Vec<_>>()}))
}

/// Copy a pinned tracker's geometry into an array's tracker settings. Single-axis trackers take the
/// axis tilt and the smaller rotation limit (the model rotates symmetrically); backtracking is
/// enabled when the record says so and `gcr` is given. Dual-axis trackers use `center_azimuth_deg`
/// (default 180) and a maximum tilt of `max_tilt_deg` (default 90), travel from the rotation range.
/// With `set_motor_power` the record's `power_consumption_w` becomes the plant's tracker motor load.
pub fn apply_tracker(project: &Path, array: usize, tracker_id: &str, params: &Value) -> Result<Value> {
    let (mut s, mut p) = crate::open(project)?;
    let r = pinned_of(&p, "tracker", tracker_id)?;
    if array >= p.arrays.len() { return Err(e("INVALID_ARGUMENT", format!("array {array} does not exist"))); }
    let num = |k: &str| params.get(k).and_then(Value::as_f64);
    let (lo, hi) = (r.num("rotation_min_deg").unwrap_or(-60.0), r.num("rotation_max_deg").unwrap_or(60.0));
    let tracker = match r.text("tracker_type") {
        "dual_axis" => solarcraft_model::tracking::Tracker::DualAxis { center_azimuth_deg: num("center_azimuth_deg").unwrap_or(180.0), max_tilt_deg: num("max_tilt_deg").unwrap_or(90.0), azimuth_travel_deg: (hi - lo).min(360.0) },
        kind => solarcraft_model::tracking::Tracker::SingleAxis {
            axis_azimuth_deg: num("axis_azimuth_deg").unwrap_or(0.0),
            axis_tilt_deg: if kind == "single_axis_tilted" { r.num("axis_tilt_deg").unwrap_or(0.0) } else { 0.0 },
            max_rotation_deg: (-lo).min(hi),
            backtracking_gcr: if r.record.get("backtracking").and_then(Value::as_bool) == Some(true) { num("gcr") } else { None },
        },
    };
    if !tracker.valid() { return Err(e("INVALID_ARGUMENT", "the tracker settings derived from the record are out of range; check the axis azimuth and ground cover ratio")); }
    p.arrays[array].tracking = Some(tracker);
    let pointer = format!("/arrays/{array}/tracking");
    if let Some(x) = p.library.pinned_categories.iter_mut().find(|x| x.kind == "tracker" && x.id == tracker_id) { if !x.used_by.contains(&pointer) { x.used_by.push(pointer); } }
    let mut motor = None;
    if params.get("set_motor_power").and_then(Value::as_bool) == Some(true) {
        if let Some(w) = r.num("power_consumption_w") {
            let mut x = p.plant_extras.clone();
            x.consumption.get_or_insert(solarcraft_model::sysext::SystemConsumption { monitoring_w: 0.0, tracker_motor_w: 0.0, tracker_count: None }).tracker_motor_w = w;
            p.plant_extras = x;
            motor = Some(w);
        }
    }
    solarcraft_model::derive::derive(&mut p);
    crate::save(&mut s, &p, &format!("apply pinned tracker {tracker_id} to array {array}"))?;
    Ok(json!({"array": array, "tracking": p.arrays[array].tracking, "tracker": tracker_id, "motor_w": motor, "issues": solarcraft_model::validate::validate(&p)}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(kind: &str) -> Value {
        match kind {
            "tracker" => json!({"id": "trk-1", "manufacturer": "Acme", "model": "HSAT 1P", "tracker_type": "single_axis_horizontal", "rotation_min_deg": -55, "rotation_max_deg": 55, "backtracking": true}),
            "mounting_system" => json!({"id": "mnt-1", "manufacturer": "Acme", "model": "Ballast East-West", "mount_type": "flat_roof_ballasted", "tilt_min_deg": 10, "tilt_max_deg": 10}),
            "fuse" => json!({"id": "fus-1", "manufacturer": "Acme", "model": "PV 15A", "rated_current_a": 15, "rated_voltage_v": 1500, "fuse_class": "gPV", "size": "10x38"}),
            "circuit_breaker" => json!({"id": "cb-1", "manufacturer": "Acme", "model": "C32", "rated_current_a": 32, "rated_voltage_v": 400, "poles": 3, "curve": "C"}),
            "spd" => json!({"id": "spd-1", "manufacturer": "Acme", "model": "T2 DC", "spd_type": "type2", "current_type": "dc", "uc_v": 1000, "up_kv": 3.8}),
            "cable" => json!({"id": "cab-1", "manufacturer": "Acme", "model": "Solar 6", "conductor": "copper", "cross_section_mm2": 6, "insulation": "xlpe", "use": "dc_string"}),
            "heat_pump" => json!({"id": "hp-1", "manufacturer": "Acme", "model": "AW 8", "hp_type": "air_water", "rated_heating_kw": 8, "cop_a7w35": 4.2, "cop_curve": [[-7, 2.9], [2, 3.5], [7, 4.2]]}),
            "boiler" => json!({"id": "bo-1", "manufacturer": "Acme", "model": "Gas 20", "fuel": "gas", "rated_kw": 20, "efficiency": 0.98}),
            "hot_water_tank" => json!({"id": "tank-1", "manufacturer": "Acme", "model": "DHW 300", "volume_l": 300, "standing_loss_kwh_per_day": 1.6}),
            "ev_vehicle" => json!({"id": "ev-1", "manufacturer": "Generic", "model": "EV 60", "battery_kwh": 60, "ac_charge_kw": 11, "consumption_kwh_per_100km": 17}),
            _ => unreachable!(),
        }
    }

    #[test]
    fn every_category_has_a_valid_sample_and_rejects_bad_values() {
        for c in CATEGORIES {
            let ok = canonical(c.kind, &sample(c.kind)).unwrap_or_else(|x| panic!("{}: {x}", c.kind));
            assert_eq!(ok["provenance"], "user");
            // Required fields are enforced.
            for x in c.fields.iter().filter(|x| x.required) {
                let mut r = sample(c.kind);
                r.as_object_mut().unwrap().remove(x.name);
                assert!(canonical(c.kind, &r).is_err(), "{}.{} should be required", c.kind, x.name);
            }
            let mut r = sample(c.kind);
            r["id"] = json!("  ");
            assert!(canonical(c.kind, &r).is_err());
        }
        let mut hp = sample("heat_pump");
        hp["cop_a7w35"] = json!(0.5);
        assert!(canonical("heat_pump", &hp).unwrap_err().message.contains("cop_a7w35"));
        hp = sample("heat_pump");
        hp["cop_curve"] = json!([[7, 4.0], [2, 3.0]]);
        assert!(canonical("heat_pump", &hp).unwrap_err().message.contains("ascend"));
        let mut t = sample("tracker");
        t["rotation_min_deg"] = json!(60.0);
        assert!(canonical("tracker", &t).is_err());
        let mut cb = sample("circuit_breaker");
        cb["poles"] = json!(2.5);
        assert!(canonical("circuit_breaker", &cb).is_err());
        let mut sp = sample("spd");
        sp["spd_type"] = json!("type1");
        assert!(canonical("spd", &sp).unwrap_err().message.contains("iimp_ka"));
        let mut fu = sample("fuse");
        fu["fuse_class"] = json!("GPV");
        assert_eq!(canonical("fuse", &fu).unwrap()["fuse_class"], "gPV", "choices are matched without regard to case");
    }

    #[test]
    fn pinning_records_provenance_applies_trackers_and_leaves_unpinned_projects_alone() {
        let dir = std::env::temp_dir().join(format!("sc-pin-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (lib, file) = (dir.join("lib.sqlite"), dir.join("p.solarcraft"));
        crate::create_project(&file, "p", 48.0, 11.0, Some(8.0)).unwrap();
        let hash_of = |f: &Path| { let p = crate::get_project(f).unwrap(); solarcraft_engine::inputs_hash(&p, "w") };
        let before = hash_of(&file);
        let mut t = sample("tracker");
        t["power_consumption_w"] = json!(12.0);
        crate::userlib::put(&lib, "tracker", &canonical("tracker", &t).unwrap(), "user").unwrap();
        crate::userlib::put(&lib, "fuse", &canonical("fuse", &sample("fuse")).unwrap(), "user").unwrap();
        assert_eq!(crate::userlib::pin(&lib, &file, "tracker", "trk-1").unwrap_err().code, "NOT_PINNABLE");
        let r = pin(&lib, "local", &file, "tracker", "trk-1").unwrap();
        assert_eq!(r["pinned"]["source"]["rev"], 1);
        pin(&lib, "local", &file, "fuse", "fus-1").unwrap();
        pin(&lib, "local", &file, "tracker", "trk-1").unwrap();
        let listed = pinned(&file).unwrap();
        assert_eq!(listed["pinned"].as_array().unwrap().len(), 2, "re-pinning replaces");
        assert_eq!(hash_of(&file), before, "pinned records alone do not change the simulation inputs");
        let a = apply_tracker(&file, 0, "trk-1", &json!({"axis_azimuth_deg": 0, "gcr": 0.4, "set_motor_power": true})).unwrap();
        assert_eq!(a["tracking"]["kind"], "single_axis");
        assert_eq!(a["tracking"]["max_rotation_deg"], 55.0);
        assert_eq!(a["tracking"]["backtracking_gcr"], 0.4);
        assert_eq!(a["motor_w"], 12.0);
        assert_ne!(hash_of(&file), before);
        assert_eq!(apply_tracker(&file, 0, "nope", &json!({})).unwrap_err().code, "NOT_FOUND");
        unpin(&file, "fuse", "fus-1").unwrap();
        assert!(unpin(&file, "fuse", "fus-1").is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn generic_vehicles_are_valid_and_fill_a_fleet_group() {
        let dir = std::env::temp_dir().join(format!("sc-ev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (lib, file) = (dir.join("lib.sqlite"), dir.join("p.solarcraft"));
        for r in generic_ev_vehicles() { canonical("ev_vehicle", &r).unwrap(); }
        assert_eq!(save_generic_ev_vehicles(&lib).unwrap()["saved"].as_array().unwrap().len(), 4);
        assert!(save_generic_ev_vehicles(&lib).unwrap()["saved"].as_array().unwrap().is_empty(), "idempotent");
        let mut bad = generic_ev_vehicles()[2].clone();
        bad["v2g_discharge_kw"] = json!(0.0);
        assert!(canonical("ev_vehicle", &bad).is_err());
        crate::create_project(&file, "p", 48.0, 11.0, Some(8.0)).unwrap();
        let fleet = json!({"groups": [{"name": "Staff", "vehicles": 3, "battery_kwh": 50.0, "initial_soc_pct": 50.0, "departure_soc_pct": 80.0, "trip_kwh": 10.0, "weekdays": [0, 1, 2, 3, 4],
            "arrival_hour": 17, "departure_hour": 7, "charge_kw": 3.7, "charge_efficiency": 0.9}], "site_charge_kw": 30.0, "site_discharge_kw": 10.0});
        crate::set_fields(&file, &[("/fleet".to_string(), fleet)]).unwrap();
        let r = apply_vehicle(&lib, &file, 0, "generic-ev-suv-80-v2g", Some(40.0)).unwrap();
        assert_eq!(r["group"]["battery_kwh"], 80.0);
        assert_eq!(r["group"]["charge_kw"], 11.0);
        assert_eq!(r["group"]["discharge_kw"], 10.0);
        assert_eq!(r["group"]["trip_kwh"], 8.0);
        let p = crate::get_project(&file).unwrap();
        assert_eq!(p.library.pinned_categories[0].used_by, vec!["/fleet/groups/0".to_string()]);
        assert!(apply_vehicle(&lib, &file, 3, "generic-ev-suv-80-v2g", None).is_err());
        let r = apply_vehicle(&lib, &file, 0, "generic-ev-compact-40", None).unwrap();
        assert_eq!(r["group"]["discharge_kw"], 0.0, "a vehicle without V2G cannot discharge");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn schemas_list_every_category_with_standard_ratings_from_the_device_rules() {
        let s = schemas();
        assert_eq!(s["categories"].as_array().unwrap().len(), CATEGORIES.len());
        let fuse = s["categories"].as_array().unwrap().iter().find(|c| c["kind"] == "fuse").unwrap();
        let rating = fuse["fields"].as_array().unwrap().iter().find(|f| f["name"] == "rated_current_a").unwrap();
        assert_eq!(rating["standard"].as_array().unwrap().len(), FUSE_RATINGS_A.len());
    }
}
