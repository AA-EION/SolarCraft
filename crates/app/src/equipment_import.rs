// SPDX-License-Identifier: GPL-3.0-or-later
//! Import of PVsyst-format equipment files (SIM-008): `.PAN` (PV module) and `.OND` (inverter).
//!
//! The files are text in a `Key=Value` layout with nested blocks. A block opens with
//! `PVObject_<name>=<type>` (or `<Key>=<BlockType>` for profiles) and closes with
//! `End of PVObject <type>` / `End of <BlockType>`; indentation is not significant.
//! Files are read as UTF-8 (with or without BOM), UTF-16 (BOM) or Windows-1252, and numbers
//! may use a decimal comma. Records come out as ordinary [`ModuleSpec`] / [`InverterSpec`]
//! JSON with provenance `imported`, so they behave like any other equipment.
//!
//! # Mapping
//! Module (`pvModule`): `Manufacturer`, `Model`, `Width`/`Height` (m; values above 10 are mm),
//! `Depth`, `Weight`, `Technol`, `NCelS`, `NDiode`, `BypassDiodeVoltage`, `PNom`, `Voc`, `Isc`,
//! `Vmp`, `Imp`, `muISC` (mA/K), `muVocSpec` (mV/K), `muPmpReq` (%/K), `VMaxIEC`/`VMaxUL`,
//! `BifacialityFactor`. The electrical model is fitted from these datasheet values (the file's
//! own `RSerie`, `RShunt`, `Gamma` are kept verbatim, not used).
//!
//! Inverter (`pvGInverter`): `Manufacturer`, `Model`, `PNomConv` (kW; the AC clip power) and
//! `PMaxOUT` (kW; kept as `pan_p_max_out_w`), `EfficEuro`/`EfficMax` (%), `VMppMin`, `VMppMax`,
//! `VAbsMax`, `NbMPPT`/`NbInputs`, `IMaxDC` (A, divided over the MPP trackers), `PNomDC`,
//! `PMaxDC` (kW), `PSeuil` (W, start power), `Night_Loss` (W), `VOutConv`, `MonoTri`, `Transfo`,
//! and the efficiency profile `ProfilPIO1..3` (points `Pin_kW,Pout_kW`; the middle voltage, or
//! the only one, becomes `efficiency_curve` as `(Pin / PNomDC, Pout / Pin)`; all profiles are
//! kept in `unverified`).
//!
//! # Not supported (reported as `ignored_keys`, never silently dropped)
//! Module: `RelEffic*` (relative efficiency at 200..800 W/m2; kept verbatim in `unverified`
//! because the file carries no low-light voltages, so no `low_light` point is invented),
//! IAM (a user profile or ASHRAE `b0` becomes the module's incidence angle model; the raw block stays in `unverified.iam`), shading
//! factors, `Rp_*`/`RSerie`/`Gamma`/`muGamma` model parameters, price and stock data, thermal
//! `Absorption`, UL/IEC test dates, remarks. Inverter: `TPNom`/`TPMax` (also kept verbatim; with
//! `TPLim1`/`PLim1` and `TPLimAbs`/`PLimAbs` they become `temperature_derating`), auxiliary losses `Aux_Loss`, stand-alone and battery keys, threshold
//! voltage tables, price and remarks. Everything the file holds that is not mapped appears in
//! `ignored_keys` of the result.
use crate::plant_ops::canonical_equipment;
use crate::{e, open, save, Result};
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Debug, Default)]
struct Block { kind: String, fields: Vec<(String, String)>, children: Vec<Block> }

impl Block {
    fn find(&self, key: &str) -> Option<&str> {
        self.fields.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v.as_str())
            .or_else(|| self.children.iter().find_map(|c| c.find(key)))
    }
    fn child(&self, kind: &str) -> Option<&Block> {
        self.children.iter().find(|c| c.kind.eq_ignore_ascii_case(kind)).or_else(|| self.children.iter().find_map(|c| c.child(kind)))
    }
    fn walk<'a>(&'a self, out: &mut Vec<&'a str>) {
        out.extend(self.fields.iter().map(|(k, _)| k.as_str()));
        for c in &self.children { c.walk(out); }
    }
}

/// Decode text from the encodings PVsyst files come in.
pub fn decode_text(bytes: &[u8]) -> (String, &'static str) {
    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) { return (String::from_utf8_lossy(rest).into_owned(), "utf-8"); }
    if bytes.len() >= 2 && (bytes[..2] == [0xFF, 0xFE] || bytes[..2] == [0xFE, 0xFF]) {
        let le = bytes[0] == 0xFF;
        let units: Vec<u16> = bytes[2..].as_chunks::<2>().0.iter().map(|c| if le { u16::from_le_bytes(*c) } else { u16::from_be_bytes(*c) }).collect();
        return (String::from_utf16_lossy(&units), "utf-16");
    }
    if let Ok(s) = std::str::from_utf8(bytes) { return (s.to_string(), "utf-8"); }
    const CP1252: [char; 32] = ['€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8D}', 'Ž', '\u{8F}',
        '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9D}', 'ž', 'Ÿ'];
    (bytes.iter().map(|&b| match b { 0x80..=0x9F => CP1252[(b - 0x80) as usize], _ => b as char }).collect(), "windows-1252")
}

fn parse_blocks(text: &str) -> Block {
    let mut ends: BTreeSet<String> = BTreeSet::new();
    for l in text.lines() {
        if let Some(rest) = l.trim().strip_prefix("End of ") { ends.insert(rest.trim().trim_start_matches("PVObject ").trim().to_ascii_lowercase()); }
    }
    let mut stack: Vec<Block> = vec![Block { kind: "root".into(), ..Default::default() }];
    for raw in text.lines() {
        let l = raw.trim().trim_start_matches('\u{feff}');
        if l.is_empty() { continue; }
        if let Some(rest) = l.strip_prefix("End of ") {
            let name = rest.trim().trim_start_matches("PVObject ").trim().to_ascii_lowercase();
            if let Some(i) = stack.iter().rposition(|b| b.kind.to_ascii_lowercase() == name) {
                while stack.len() > i && stack.len() > 1 { let done = stack.pop().unwrap(); stack.last_mut().unwrap().children.push(done); }
            }
            continue;
        }
        let Some((k, v)) = l.split_once('=') else { continue };
        let (k, v) = (k.trim(), v.trim());
        if k.starts_with("PVObject_") || ends.contains(&v.to_ascii_lowercase()) {
            stack.push(Block { kind: v.to_string(), fields: vec![("@name".into(), k.to_string())], children: vec![] });
        } else {
            stack.last_mut().unwrap().fields.push((k.to_string(), v.to_string()));
        }
    }
    while stack.len() > 1 { let done = stack.pop().unwrap(); stack.last_mut().unwrap().children.push(done); }
    stack.pop().unwrap()
}

/// Number with `.` or `,` as the decimal mark (a lone comma is a decimal comma); `$hex` is not a number here.
fn num(s: &str) -> Option<f64> {
    let t = s.trim();
    let t = if t.contains('.') { t.replace(',', "") } else if t.matches(',').count() == 1 { t.replace(',', ".") } else { t.to_string() };
    t.parse::<f64>().ok().filter(|x| x.is_finite())
}

fn pairs(block: &Block) -> Vec<[f64; 2]> {
    let mut pts: Vec<(usize, [f64; 2])> = vec![];
    for (k, v) in &block.fields {
        let Some(i) = k.strip_prefix("Point_").and_then(|n| n.parse::<usize>().ok()) else { continue };
        let parts: Vec<&str> = v.split([',', ';', ' ', '\t']).filter(|x| !x.is_empty()).collect();
        if parts.len() == 2 { if let (Some(a), Some(b)) = (num(parts[0]), num(parts[1])) { pts.push((i, [a, b])); } }
    }
    pts.sort_by_key(|p| p.0);
    pts.into_iter().map(|p| p.1).collect()
}

fn slug(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    t.split('-').filter(|x| !x.is_empty()).collect::<Vec<_>>().join("-")
}

/// One imported record with what the importer noticed.
#[derive(Debug, Clone, serde::Serialize)]
pub struct Imported {
    pub kind: &'static str,
    pub record: Value,
    pub file: String,
    pub encoding: &'static str,
    pub decimal_comma: bool,
    pub warnings: Vec<String>,
    pub ignored_keys: Vec<String>,
}

struct Reader<'a> { root: &'a Block, used: std::cell::RefCell<BTreeSet<String>>, warnings: std::cell::RefCell<Vec<String>> }
impl<'a> Reader<'a> {
    fn s(&self, key: &str) -> Option<String> {
        self.used.borrow_mut().insert(key.to_ascii_lowercase());
        self.root.find(key).map(|v| v.trim_matches('"').to_string()).filter(|v| !v.is_empty())
    }
    fn f(&self, key: &str) -> Option<f64> { self.s(key).and_then(|v| num(&v)) }
    fn warn(&self, m: impl Into<String>) { self.warnings.borrow_mut().push(m.into()); }
    fn need(&self, key: &str) -> Result<f64> { self.f(key).ok_or_else(|| e("EQUIPMENT_IMPORT", format!("required key {key} is missing or not a number"))) }
}

fn ignored(r: &Reader, extra_used: &[&str]) -> Vec<String> {
    let mut keys = vec![];
    r.root.walk(&mut keys);
    let used = r.used.borrow();
    const NOISE: [&str; 9] = ["@name", "flags", "version", "npts", "nptsmax", "nptseff", "lastcompile", "mode", "pvobject_"];
    let mut out: BTreeSet<String> = BTreeSet::new();
    for k in keys {
        let l = k.to_ascii_lowercase();
        if used.contains(&l) || extra_used.iter().any(|x| x.eq_ignore_ascii_case(k)) || l.starts_with("point_") || NOISE.contains(&l.as_str()) { continue; }
        out.insert(k.to_string());
    }
    out.into_iter().collect()
}

fn technology(code: &str) -> String {
    match code.trim().to_ascii_lowercase().as_str() {
        "mtsimono" => "mono-c-Si", "mtsipoly" => "multi-c-Si", "mtcdte" => "CdTe", "mtcis" => "CIS", "mtasi" | "mtasitandem" => "a-Si", "mtucsi" => "uc-Si",
        other => return other.trim_start_matches("mt").to_string(),
    }.to_string()
}

fn dim(v: f64) -> f64 { if v > 10.0 { v / 1000.0 } else { v } }

/// Parse a `.PAN` file's text into a module record (before fitting).
fn module_json<'a>(root: &'a Block, file: &str) -> Result<(Value, Reader<'a>)> {
    let r = Reader { root, used: Default::default(), warnings: Default::default() };
    let manufacturer = r.s("Manufacturer").unwrap_or_default();
    let model = r.s("Model").ok_or_else(|| e("EQUIPMENT_IMPORT", "required key Model is missing"))?;
    let (voc, isc, vmp, imp) = (r.need("Voc")?, r.need("Isc")?, r.need("Vmp")?, r.need("Imp")?);
    let cells = r.need("NCelS")?.round() as u32;
    let (w, h) = (dim(r.need("Width")?), dim(r.need("Height")?));
    let ncelp = r.f("NCelP").unwrap_or(1.0);
    let gamma = r.f("muPmpReq").unwrap_or_else(|| { r.warn("muPmpReq (power temperature coefficient) missing; -0.40 %/K assumed"); -0.40 });
    let alpha = r.f("muISC").unwrap_or_else(|| { r.warn("muISC missing; 0.05 %/K of Isc assumed"); isc * 0.5 }) / 1000.0;
    let beta = r.f("muVocSpec").unwrap_or_else(|| { r.warn("muVocSpec missing; -0.30 %/K of Voc assumed"); -voc * 3.0 }) / 1000.0;
    for k in ["GRef", "TRef"] { let _ = r.f(k); }
    if let Some(g) = r.f("GRef") { if (g - 1000.0).abs() > 1.0 { r.warn(format!("reference irradiance {g} W/m2 is not STC (1000)")); } }
    if let Some(t) = r.f("TRef") { if (t - 25.0).abs() > 0.5 { r.warn(format!("reference temperature {t} C is not STC (25)")); } }
    let mut rec = json!({
        "id": format!("pan-{}", slug(&format!("{manufacturer} {model}"))), "manufacturer": manufacturer, "model": model, "provenance": "imported",
        "technology": r.s("Technol").map(|t| technology(&t)).unwrap_or_else(|| "unknown".into()),
        "cells_in_series": cells, "length_m": h.max(w), "width_m": h.min(w), "v_oc": voc, "i_sc": isc, "v_mp": vmp, "i_mp": imp,
        "alpha_sc": alpha, "beta_voc": beta, "gamma_pmp": gamma,
        "datasheet_ref": format!("PVsyst PAN file {file}{}", r.s("DataSource").map(|d| format!(" (source: {d})")).unwrap_or_default()),
    });
    let o = rec.as_object_mut().unwrap();
    if let Some(p) = r.f("PNom") { o.insert("nameplate_w".into(), json!(p)); if (p - vmp * imp).abs() / p > 0.05 { r.warn(format!("PNom {p} W differs from Vmp x Imp {:.1} W by more than 5 %", vmp * imp)); } }
    if let Some(n) = r.f("NDiode") { o.insert("bypass_diodes".into(), json!(n.round() as u32)); }
    if let Some(v) = r.f("BypassDiodeVoltage") { o.insert("bypass_diode_voltage_v".into(), json!(v)); }
    if let Some(v) = r.f("VMaxIEC").or_else(|| r.f("VMaxUL")) { o.insert("max_system_voltage_v".into(), json!(v)); }
    let _ = r.f("VMaxUL");
    if let Some(b) = r.f("BifacialityFactor") { o.insert("bifaciality".into(), json!(b)); }
    if let Some(d) = r.f("Depth") { o.insert("thickness_m".into(), json!(dim(d))); }
    if let Some(m) = r.f("Weight") { o.insert("weight_kg".into(), json!(m)); }
    if ncelp > 1.0 { r.warn(format!("NCelP = {ncelp}: cells in series per module is NCelS; parallel cell groups are not modelled")); }
    if cells.is_multiple_of(2) && ncelp >= 2.0 { o.insert("half_cell".into(), json!(true)); }
    // Verbatim extras: not used in calculations.
    let mut un = Map::new();
    let rel: Map<String, Value> = [200, 400, 600, 800].iter().filter_map(|g| { r.used.borrow_mut().insert(format!("releffic{g}")); r.root.find(&format!("RelEffic{g}")).and_then(num).map(|v| (g.to_string(), json!(v))) }).collect();
    if !rel.is_empty() { un.insert("pan_relative_efficiency_pct".into(), Value::Object(rel)); }
    for k in ["RShunt", "Rp_0", "Rp_Exp", "RSerie", "Gamma", "muGamma"] { r.used.borrow_mut().insert(k.to_ascii_lowercase()); if let Some(v) = r.root.find(k).and_then(num) { un.insert(format!("pan_{}", k.to_ascii_lowercase()), json!(v)); } }
    if let Some(iam) = root.child("pvIAM") {
        let mode = iam.find("IAMMode").unwrap_or("").to_string();
        let mut m = Map::new();
        m.insert("mode".into(), json!(mode));
        if let Some(profile) = iam.children.iter().find(|c| c.kind.to_ascii_lowercase().contains("profile")) { m.insert("points_deg_iam".into(), json!(pairs(profile))); }
        for k in ["bo", "b0", "Param"] { if let Some(v) = iam.find(k).and_then(num) { m.insert("ashrae_b0".into(), json!(v)); } }
        match pan_iam_model(&m) {
            Ok(Some(model)) => { o.insert("iam".into(), serde_json::to_value(model).map_err(|error| e("EQUIPMENT_IMPORT", error))?); }
            Ok(None) => {}
            Err(reason) => r.warn(format!("IAM {mode}: {reason}; the simulation uses the project's incidence angle model")),
        }
        un.insert("iam".into(), Value::Object(m));
        for k in ["IAMMode", "IAMProfile", "bo", "b0", "Param"] { r.used.borrow_mut().insert(k.to_ascii_lowercase()); }
    }
    if !un.is_empty() { o.insert("unverified".into(), Value::Object(un)); }
    Ok((rec, r))
}

/// The module's incidence angle model from a PAN `pvIAM` block: a user profile
/// becomes a table (points at 90° and beyond are dropped, since the table falls
/// linearly to zero there) and an ASHRAE mode its `b0`. Other modes keep the
/// project's model.
fn pan_iam_model(iam: &Map<String, Value>) -> std::result::Result<Option<solarcraft_model::IamModel>, String> {
    let mode = iam.get("mode").and_then(Value::as_str).unwrap_or("").to_ascii_lowercase();
    let model = if let Some(points) = iam.get("points_deg_iam").and_then(Value::as_array).filter(|_| mode.contains("profile")) {
        let mut points: Vec<(f64, f64)> = points.iter().filter_map(|p| Some((p.get(0)?.as_f64()?, p.get(1)?.as_f64()?)))
            .filter(|(angle, _)| *angle < 90.0).collect();
        if points.first().is_some_and(|(angle, _)| *angle > 0.0) { points.insert(0, (0.0, points[0].1)); }
        solarcraft_model::IamModel::Table { angles: points.iter().map(|p| p.0).collect(), values: points.iter().map(|p| p.1).collect() }
    } else if let Some(b0) = iam.get("ashrae_b0").and_then(Value::as_f64).filter(|_| mode.contains("ashrae")) {
        solarcraft_model::IamModel::Ashrae { b0 }
    } else {
        return Ok(None);
    };
    model.validate().map(|()| Some(model))
}

fn inverter_json<'a>(root: &'a Block, file: &str) -> Result<(Value, Reader<'a>)> {
    let r = Reader { root, used: Default::default(), warnings: Default::default() };
    let manufacturer = r.s("Manufacturer").unwrap_or_default();
    let model = r.s("Model").ok_or_else(|| e("EQUIPMENT_IMPORT", "required key Model is missing"))?;
    let p_nom_ac = r.f("PNomConv").or_else(|| r.f("PMaxOUT")).ok_or_else(|| e("EQUIPMENT_IMPORT", "required key PNomConv (or PMaxOUT) is missing"))? * 1000.0;
    let p_max_out = r.f("PMaxOUT").map(|v| v * 1000.0);
    let eta = r.f("EfficEuro").or_else(|| r.f("EfficMax")).ok_or_else(|| e("EQUIPMENT_IMPORT", "required key EfficEuro (or EfficMax) is missing"))? / 100.0;
    let _ = r.f("EfficMax");
    let (vmin, vmax) = (r.need("VMppMin")?, r.need("VMppMax")?);
    let vabs = r.f("VAbsMax").unwrap_or_else(|| { r.warn("VAbsMax missing; the MPP window maximum is used"); vmax });
    let mppt = r.f("NbMPPT").or_else(|| r.f("NbInputs")).map(|v| v.round().max(1.0) as u32).unwrap_or_else(|| { r.warn("NbMPPT missing; 1 MPP tracker assumed"); 1 });
    let _ = r.f("NbInputs");
    let p_nom_dc = r.f("PNomDC").map(|v| v * 1000.0);
    let i_max = match r.f("IMaxDC") {
        Some(i) => i / f64::from(mppt),
        None => { let pdc = p_nom_dc.unwrap_or(p_nom_ac / eta); r.warn("IMaxDC missing; the per-tracker current is estimated from the nominal DC power and the lower MPP voltage"); pdc / vmin / f64::from(mppt) }
    };
    let mut rec = json!({
        "id": format!("ond-{}", slug(&format!("{manufacturer} {model}"))), "manufacturer": manufacturer, "model": model, "provenance": "imported",
        "pac_max_w": p_nom_ac, "eta_nominal": eta, "mppt_v_min": vmin, "mppt_v_max": vmax, "v_dc_max": vabs, "mppt_count": mppt, "i_max_per_mppt": i_max,
        "night_w": r.f("Night_Loss").unwrap_or(0.0),
        "datasheet_ref": format!("PVsyst OND file {file}{}", r.s("DataSource").map(|d| format!(" (source: {d})")).unwrap_or_default()),
    });
    let o = rec.as_object_mut().unwrap();
    if let Some(v) = p_nom_dc { o.insert("pdc_nominal_w".into(), json!(v)); }
    if let Some(v) = r.f("PMaxDC") { o.insert("pdc_max_w".into(), json!(v * 1000.0)); }
    if let Some(v) = r.f("IMaxDC") { o.insert("i_dc_max".into(), json!(v)); }
    if let Some(v) = r.f("PSeuil") { o.insert("start_power_w".into(), json!(v)); }
    if let Some(v) = r.f("VOutConv") { o.insert("v_ac".into(), json!(v)); }
    if let Some(v) = r.f("VMppNom") { o.insert("v_dc_nominal".into(), json!(v)); }
    if let Some(m) = r.s("MonoTri") { o.insert("phases".into(), json!(if m.to_ascii_lowercase().starts_with("tri") { 3 } else { 1 })); }
    if let Some(t) = r.s("Transfo") { o.insert("transformer".into(), json!(!t.to_ascii_lowercase().starts_with("without") && !t.to_ascii_lowercase().starts_with("no"))); }
    // Efficiency profiles: points (Pin kW, Pout kW) at up to three DC voltages.
    let mut profiles: Vec<(usize, Vec<[f64; 2]>)> = vec![];
    fn collect<'a>(b: &'a Block, out: &mut Vec<(&'a str, &'a Block)>) { for c in &b.children { if let Some((_, n)) = c.fields.iter().find(|(k, _)| k == "@name") { out.push((n.as_str(), c)); } collect(c, out); } }
    let mut named = vec![];
    collect(root, &mut named);
    for (name, b) in named {
        if let Some(i) = name.to_ascii_lowercase().strip_prefix("profilpio").and_then(|n| n.parse::<usize>().ok()) { profiles.push((i, pairs(b))); }
    }
    // Profile keys sit directly in the converter block as `ProfilPIOn=TCubicProfile`.
    profiles.sort_by_key(|p| p.0);
    r.used.borrow_mut().insert("profilpio1".into());
    r.used.borrow_mut().insert("profilpio2".into());
    r.used.borrow_mut().insert("profilpio3".into());
    let mut un = Map::new();
    if let Some(v) = p_max_out { un.insert("pan_p_max_out_w".into(), json!(v)); }
    for k in ["Aux_Loss", "TPNom", "TPMax", "TPLim1", "TPLim2", "EfficMax"] { r.used.borrow_mut().insert(k.to_ascii_lowercase()); if let Some(v) = r.root.find(k).and_then(num) { un.insert(format!("ond_{}", k.to_ascii_lowercase()), json!(v)); } }
    // Temperature derating: (TPMax, PMaxOUT), (TPNom, PNomConv), (TPLim1, PLim1), (TPLimAbs, PLimAbs),
    // linear between the points (powers in kW). Points without a temperature are left out.
    let mut derating: Vec<[f64; 2]> = [("TPMax", p_max_out.unwrap_or(p_nom_ac)), ("TPNom", p_nom_ac),
        ("TPLim1", r.f("PLim1").map_or(f64::NAN, |v| v * 1000.0)), ("TPLimAbs", r.f("PLimAbs").map_or(f64::NAN, |v| v * 1000.0))]
        .into_iter().filter_map(|(key, power)| r.f(key).filter(|_| power.is_finite()).map(|t| [t, power])).collect();
    derating.sort_by(|a, b| a[0].total_cmp(&b[0]));
    derating.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-9);
    if derating.len() >= 2 { o.insert("temperature_derating".into(), json!(derating)); }
    let usable: Vec<&(usize, Vec<[f64; 2]>)> = profiles.iter().filter(|p| p.1.len() >= 2).collect();
    if !usable.is_empty() {
        let main = usable[usable.len() / 2];
        let pdc = p_nom_dc.unwrap_or_else(|| main.1.iter().map(|p| p[0]).fold(0.0, f64::max) * 1000.0);
        if p_nom_dc.is_none() { r.warn("PNomDC missing; the largest profile input power is the efficiency curve's reference"); }
        let mut curve: Vec<[f64; 2]> = main.1.iter().filter(|p| p[0] > 0.0 && p[1] >= 0.0).map(|p| [p[0] * 1000.0 / pdc, (p[1] / p[0]).min(1.0)]).collect();
        curve.sort_by(|a, b| a[0].total_cmp(&b[0]));
        curve.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-9);
        if curve.len() >= 2 { o.insert("efficiency_curve".into(), json!(curve)); if p_nom_dc.is_none() { o.insert("pdc_nominal_w".into(), json!(pdc)); } }
        // Three-voltage curves (ELEC-007): one profile per DC voltage, mapped to `voltage_efficiency`.
        if usable.len() >= 2 && usable.len() == profiles.len() {
            let listed: Vec<f64> = r.s("VNomEff").map(|v| v.split([',', ';', ' ']).filter_map(num).collect()).unwrap_or_default();
            let window = [vmin, vmax];
            let (voltages, assumed) = if listed.len() == usable.len() { (Some(listed), false) }
                else if usable.len() == 3 { (Some(vec![vmin, r.f("VMppNom").unwrap_or(0.5 * (vmin + vmax)), vmax]), true) }
                else if usable.len() == 2 { (Some(window.to_vec()), true) } else { (None, false) };
            if let Some(volts) = voltages.filter(|v| v.windows(2).all(|w| w[1] > w[0])) {
                let curves: Vec<solarcraft_model::equipment::VoltageCurve> = usable.iter().zip(&volts).map(|(prof, &v_dc)| {
                    let mut c: Vec<[f64; 2]> = prof.1.iter().filter(|p| p[0] > 0.0 && p[1] >= 0.0).map(|p| [p[0] * 1000.0 / pdc, (p[1] / p[0]).min(1.0)]).collect();
                    c.sort_by(|a, b| a[0].total_cmp(&b[0]));
                    c.dedup_by(|a, b| (a[0] - b[0]).abs() < 1e-9);
                    solarcraft_model::equipment::VoltageCurve { v_dc, curve: c }
                }).collect();
                let ve = solarcraft_model::equipment::VoltageEfficiency { curves };
                if ve.valid() {
                    o.insert("voltage_efficiency".into(), json!(ve));
                    if assumed { r.warn("no VNomEff voltages in the file: the profiles were assigned to the MPP window minimum, nominal and maximum voltage"); }
                } else { r.warn("the per-voltage efficiency profiles are not valid curves; only the middle profile is used"); }
            }
        }
        un.insert("ond_efficiency_profiles_kw_in_out".into(), json!(usable.iter().map(|p| json!({"profile": p.0, "points": p.1})).collect::<Vec<_>>()));
        if usable.len() > 1 { r.warn(format!("{} efficiency profiles (one per DC voltage): profile {} is used, all are kept in unverified", usable.len(), main.0)); }
    } else { r.warn("no efficiency profile (ProfilPIO) in the file; the PVWatts curve with the European efficiency is used"); }
    if !un.is_empty() { o.insert("unverified".into(), Value::Object(un)); }
    Ok((rec, r))
}

/// Which equipment a file holds, from its first object type.
pub fn detect_kind(text: &str) -> Option<&'static str> {
    for l in text.lines().take(40) {
        let l = l.trim().to_ascii_lowercase();
        if l.starts_with("pvobject_=") {
            return if l.contains("pvmodule") { Some("module") } else if l.contains("inverter") { Some("inverter") } else { None };
        }
    }
    None
}

/// Parse one `.PAN`/`.OND` file's bytes. `kind` forces module or inverter; otherwise it is detected.
pub fn parse_equipment(bytes: &[u8], file: &str, kind: Option<&str>) -> Result<Imported> {
    let (text, encoding) = decode_text(bytes);
    let detected = detect_kind(&text);
    let kind = match (kind, detected) {
        (Some(k), Some(d)) if k != d => return Err(e("EQUIPMENT_IMPORT", format!("{file} holds a {d} file, not a {k}"))),
        (Some(k), _) => k.to_string(),
        (None, Some(d)) => d.to_string(),
        (None, None) => return Err(e("EQUIPMENT_IMPORT", format!("{file}: not a PVsyst PAN/OND file (no PVObject_ header)"))),
    };
    let root = parse_blocks(&text);
    let body = root.children.first().ok_or_else(|| e("EQUIPMENT_IMPORT", format!("{file}: no data")))?;
    let decimal_comma = text.lines().any(|l| { let l = l.trim(); !l.starts_with("Point_") && l.split_once('=').is_some_and(|(k, v)| matches!(k.trim(), "Voc" | "Isc" | "Vmp" | "Imp" | "VMppMin" | "PNomConv") && v.contains(',') && !v.contains('.')) });
    let (kind_name, (rec, reader)) = match kind.as_str() {
        "module" => ("module", module_json(body, file)?),
        "inverter" => ("inverter", inverter_json(body, file)?),
        other => return Err(e("INVALID_ARGUMENT", format!("kind must be module or inverter, not '{other}'"))),
    };
    let ignored_keys = ignored(&reader, &["Manufacturer", "Model"]);
    let mut warnings = reader.warnings.into_inner();
    let record = canonical_equipment(kind_name, &rec).map_err(|x| e("EQUIPMENT_IMPORT", format!("{file}: {}", x.message)))?;
    if kind_name == "module" {
        if let Some(mp) = record.get("model_params").filter(|m| !m.is_null()) {
            if mp["fit_acceptable"] == json!(false) { warnings.push("the fitted one-diode model does not reproduce the datasheet within tolerance".into()); }
        }
    }
    Ok(Imported { kind: kind_name, record, file: file.into(), encoding, decimal_comma, warnings, ignored_keys })
}

/// Import a file or a folder of `.pan`/`.ond` files, or a CEC/Sandia inverter table (`.csv`,
/// see [`crate::cec_import`]; `name_filter` keeps matching rows). Optionally add the records to
/// a project (`project`) and/or the user library (`library`). Errors per file are collected, not fatal.
pub fn import_files(source: &Path, kind: Option<&str>, project: Option<&Path>, library: Option<&Path>, name_filter: Option<&str>) -> Result<Value> {
    let files: Vec<std::path::PathBuf> = if source.is_dir() {
        let mut v: Vec<_> = std::fs::read_dir(source).map_err(|x| e("FILE_READ", format!("{}: {x}", source.display())))?
            .filter_map(|x| x.ok()).map(|x| x.path())
            .filter(|p| p.extension().and_then(|x| x.to_str()).is_some_and(|x| { let x = x.to_ascii_lowercase(); x == "pan" || x == "ond" || x == "csv" })).collect();
        v.sort();
        v
    } else { vec![source.to_path_buf()] };
    if files.is_empty() { return Err(e("NOT_FOUND", format!("no .pan, .ond or CEC .csv files in {}", source.display()))); }
    let (mut items, mut errors) = (vec![], vec![]);
    for f in &files {
        let name = f.file_name().and_then(|x| x.to_str()).unwrap_or("file").to_string();
        let bytes = match std::fs::read(f) { Ok(b) => b, Err(x) => { errors.push(json!({"file": name, "code": "FILE_READ", "message": x.to_string()})); continue; } };
        let ext = f.extension().and_then(|x| x.to_str()).unwrap_or("").to_ascii_lowercase();
        if ext == "csv" || crate::cec_import::looks_like_cec(&decode_text(&bytes[..bytes.len().min(4096)]).0) {
            if kind.is_some_and(|k| k != "inverter") { errors.push(json!({"file": name, "code": "EQUIPMENT_IMPORT", "message": "a CEC table holds inverters"})); continue; }
            match crate::cec_import::parse(&bytes, &name, name_filter) {
                Ok((found, row_errors)) => { items.extend(found); errors.extend(row_errors); }
                Err(x) => errors.push(json!({"file": name, "code": x.code, "message": x.message})),
            }
            continue;
        }
        let hint = kind.or(match ext.as_str() { "pan" => Some("module"), "ond" => Some("inverter"), _ => None });
        match parse_equipment(&bytes, &name, hint) {
            Ok(i) => items.push(i),
            Err(x) => errors.push(json!({"file": name, "code": x.code, "message": x.message})),
        }
    }
    if let Some(proj) = project {
        let (mut s, mut p) = open(proj)?;
        for i in &items { crate::plant_ops::insert(&mut p, i.kind, i.record.clone())?; }
        if !items.is_empty() { solarcraft_model::derive::derive(&mut p); save(&mut s, &p, &format!("import {} equipment record(s)", items.len()))?; }
    }
    if let Some(lib) = library {
        for i in &items { crate::userlib::put(lib, i.kind, &i.record, "imported")?; }
    }
    Ok(json!({"items": items, "errors": errors, "added_to_project": project.is_some() && !items.is_empty(), "saved_to_library": library.is_some() && !items.is_empty()}))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) const PAN: &str = "PVObject_=pvModule
  Version=7.2.8
  Flags=$00900243

  PVObject_Commercial=pvCommercial
    Comment=Synthetic test module, not a real product
    Flags=$00900243
    Manufacturer=Nordlicht Solar GmbH
    Model=NL-450M-72
    DataSource=Made-up datasheet 2025
    Width=1.134
    Height=1.762
    Depth=0.035
    Weight=22.5
    NPieces=0
    Remarks=Line one
    Remarks=Line two
  End of PVObject pvCommercial

  Technol=mtSiMono
  NCelS=72
  NCelP=1
  NDiode=3
  BypassDiodeVoltage=0.7
  GRef=1000
  TRef=25
  PNom=450
  Isc=11.6
  Voc=49.6
  Imp=10.87
  Vmp=41.4
  muISC=5.8
  muVocSpec=-134.0
  muPmpReq=-0.35
  RShunt=300
  Rp_0=2000
  Rp_Exp=5.5
  RSerie=0.30
  Gamma=0.98
  VMaxIEC=1000
  VMaxUL=1000
  RelEffic800=100.2
  RelEffic600=100.1
  RelEffic400=99.4
  RelEffic200=97.8
  Absorption=0.9
  PVObject_IAM=pvIAM
    Flags=$00
    IAMMode=UserProfile
    IAMProfile=TCubicProfile
      NPtsMax=9
      NPtsEff=5
      LastCompile=$B18D
      Mode=3
      Point_1=0,1.000
      Point_2=30,1.000
      Point_3=50,0.985
      Point_4=70,0.93
      Point_5=90,0.0
    End of TCubicProfile
  End of PVObject pvIAM
End of PVObject pvModule
";

    pub(crate) const OND: &str = "PVObject_=pvGInverter
  Version=6.81
  PVObject_Commercial=pvCommercial
    Manufacturer=Nordlicht Solar GmbH
    Model=NL-INV-5K
    DataSource=Made-up datasheet 2025
  End of PVObject pvCommercial
  PNomConv=5.000
  PMaxOUT=5.500
  VOutConv=230
  VMppMin=125
  VMppMax=500
  VMppNom=360
  VAbsMax=600
  PSeuil=40.0
  EfficEuro=96.5
  EfficMax=97.5
  PNomDC=5.15
  PMaxDC=7.5
  IMaxDC=52
  NbInputs=4
  NbMPPT=2
  Night_Loss=1.5
  Aux_Loss=3
  MonoTri=Mono
  Transfo=Without
  Converter=TConverter
    EfficEuroEta=96.5
    ProfilPIO1=TCubicProfile
      NPtsMax=8
      NPtsEff=4
      Point_1=0.26,0.23
      Point_2=1.03,0.98
      Point_3=2.58,2.48
      Point_4=5.15,4.98
    End of TCubicProfile
    ProfilPIO2=TCubicProfile
      NPtsMax=8
      NPtsEff=4
      Point_1=0.26,0.24
      Point_2=1.03,0.99
      Point_3=2.58,2.50
      Point_4=5.15,5.00
    End of TCubicProfile
    ProfilPIO3=TCubicProfile
      NPtsMax=8
      NPtsEff=4
      Point_1=0.26,0.23
      Point_2=1.03,0.98
      Point_3=2.58,2.47
      Point_4=5.15,4.95
    End of TCubicProfile
  End of TConverter
End of PVObject pvGInverter
";

    #[test]
    fn pan_maps_datasheet_values_iam_and_reports_unsupported_keys() {
        let i = parse_equipment(PAN.as_bytes(), "NL-450M-72.PAN", None).unwrap();
        assert_eq!(i.kind, "module");
        let r = &i.record;
        assert_eq!(r["id"], "pan-nordlicht-solar-gmbh-nl-450m-72");
        assert_eq!(r["provenance"], "imported");
        assert_eq!(r["manufacturer"], "Nordlicht Solar GmbH");
        for (k, v) in [("v_oc", 49.6), ("i_sc", 11.6), ("v_mp", 41.4), ("i_mp", 10.87), ("length_m", 1.762), ("width_m", 1.134), ("gamma_pmp", -0.35), ("nameplate_w", 450.0), ("max_system_voltage_v", 1000.0)] {
            assert!((r[k].as_f64().unwrap() - v).abs() < 1e-9, "{k}: {}", r[k]);
        }
        assert!((r["alpha_sc"].as_f64().unwrap() - 0.0058).abs() < 1e-12, "mA/K -> A/K");
        assert!((r["beta_voc"].as_f64().unwrap() + 0.134).abs() < 1e-12, "mV/K -> V/K");
        assert_eq!(r["cells_in_series"], 72);
        assert_eq!(r["bypass_diodes"], 3);
        assert_eq!(r["technology"], "mono-c-Si");
        assert!(r["model_params"]["fit_acceptable"].as_bool().unwrap(), "{}", r["model_params"]);
        assert_eq!(r["unverified"]["iam"]["points_deg_iam"].as_array().unwrap().len(), 5);
        assert_eq!(r["unverified"]["iam"]["points_deg_iam"][2], json!([50.0, 0.985]));
        assert_eq!(r["iam"], json!({"type": "table", "angles": [0.0, 30.0, 50.0, 70.0], "values": [1.0, 1.0, 0.985, 0.93]}));
        assert_eq!(r["unverified"]["pan_relative_efficiency_pct"]["200"], 97.8);
        assert!(r["low_light"].is_null(), "no low-light point is invented");
        assert_eq!(i.encoding, "utf-8");
        assert!(i.ignored_keys.contains(&"Absorption".to_string()) && i.ignored_keys.contains(&"Remarks".to_string()), "{:?}", i.ignored_keys);
        assert!(!i.ignored_keys.contains(&"Voc".to_string()) && !i.ignored_keys.contains(&"RelEffic200".to_string()));
        // The record is ordinary equipment: it deserialises as a ModuleSpec.
        let m: solarcraft_model::equipment::ModuleSpec = serde_json::from_value(r.clone()).unwrap();
        assert!((m.pmp_stc() - 450.0).abs() < 1.0);
    }

    #[test]
    fn pan_encodings_and_decimal_commas_give_the_same_record() {
        let base = parse_equipment(PAN.as_bytes(), "a.pan", None).unwrap().record;
        // Windows-1252 bytes with an umlaut in the manufacturer.
        let mut cp = PAN.replace("Nordlicht Solar GmbH", "Nordlicht M\u{fc}ller").into_bytes();
        let pos = cp.windows(2).position(|w| w == [0xC3, 0xBC]).unwrap();
        cp.splice(pos..pos + 2, [0xFC]);
        let i = parse_equipment(&cp, "b.pan", None).unwrap();
        assert_eq!(i.encoding, "windows-1252");
        assert_eq!(i.record["manufacturer"], "Nordlicht M\u{fc}ller");
        // UTF-8 with BOM.
        let mut bom = vec![0xEF, 0xBB, 0xBF];
        bom.extend_from_slice(PAN.as_bytes());
        assert_eq!(parse_equipment(&bom, "c.pan", None).unwrap().record["v_oc"], base["v_oc"]);
        // UTF-16 LE with BOM.
        let mut u16b = vec![0xFF, 0xFE];
        for c in PAN.encode_utf16() { u16b.extend_from_slice(&c.to_le_bytes()); }
        let i = parse_equipment(&u16b, "d.pan", None).unwrap();
        assert_eq!(i.encoding, "utf-16");
        assert_eq!(i.record["i_mp"], base["i_mp"]);
        // Decimal commas in the scalar values (IAM points keep their separator).
        let comma: String = PAN.lines().map(|l| if l.trim_start().starts_with("Point_") || !l.contains('=') { l.to_string() } else { l.replace('.', ",") }).collect::<Vec<_>>().join("\n");
        let i = parse_equipment(comma.as_bytes(), "e.pan", None).unwrap();
        assert!(i.decimal_comma);
        for k in ["v_oc", "i_sc", "v_mp", "i_mp", "length_m", "gamma_pmp", "alpha_sc", "beta_voc"] { assert!((i.record[k].as_f64().unwrap() - base[k].as_f64().unwrap()).abs() < 1e-12, "{k}"); }
    }

    #[test]
    fn ond_three_profiles_become_voltage_dependent_efficiency_curves() {
        use solarcraft_model::equipment::InverterSpec;
        // Without voltages in the file the profiles map to the MPP window minimum, nominal and maximum.
        let i = parse_equipment(OND.as_bytes(), "NL-INV-5K.OND", None).unwrap();
        let inv: InverterSpec = serde_json::from_value(i.record.clone()).unwrap();
        let ve = inv.voltage_efficiency.as_ref().expect("voltage curves");
        assert_eq!(ve.curves.iter().map(|c| c.v_dc).collect::<Vec<_>>(), [125.0, 360.0, 500.0]);
        assert!(ve.valid() && i.warnings.iter().any(|w| w.contains("MPP window")));
        // Profile 1 at 5.15 kW input: 4.98 kW out; profile 3: 4.95 kW out.
        assert!((ve.curves[0].curve.last().unwrap()[1] - 4.98 / 5.15).abs() < 1e-9 && (ve.curves[2].curve.last().unwrap()[1] - 4.95 / 5.15).abs() < 1e-9);
        assert!((inv.efficiency_v(5150.0, Some(500.0)) - 4.95 / 5.15).abs() < 1e-9);
        // Voltages listed in the file win and no assumption is reported.
        let listed = OND.replace("VMppNom=360", "VMppNom=360\n  VNomEff=150,380,520");
        let i = parse_equipment(listed.as_bytes(), "NL-INV-5K.OND", None).unwrap();
        let inv: InverterSpec = serde_json::from_value(i.record).unwrap();
        assert_eq!(inv.voltage_efficiency.unwrap().curves.iter().map(|c| c.v_dc).collect::<Vec<_>>(), [150.0, 380.0, 520.0]);
        assert!(!i.warnings.iter().any(|w| w.contains("MPP window")));
    }

    #[test]
    fn cec_test_efficiencies_become_voltage_curves() {
        use solarcraft_model::equipment::VoltageEfficiency;
        let eff = [[0.90, 0.94, 0.955, 0.965, 0.968, 0.966], [0.92, 0.95, 0.96, 0.97, 0.972, 0.97], [0.91, 0.94, 0.955, 0.965, 0.967, 0.964]];
        let ve = VoltageEfficiency::from_cec_test([220.0, 400.0, 600.0], eff, 0.95).expect("valid curves");
        assert_eq!(ve.curves.len(), 3);
        // 100 % of the AC rating needs P_ac / eta of DC: 0.95 / 0.97 of the DC nominal power at the nominal voltage.
        let last = ve.curves[1].curve.last().unwrap();
        assert!((last[0] - 0.95 / 0.97).abs() < 1e-12 && (last[1] - 0.97).abs() < 1e-12);
        assert!(VoltageEfficiency::from_cec_test([400.0, 400.0, 600.0], eff, 0.95).is_none());
    }

    #[test]
    fn ond_temperature_keys_become_a_derating_curve() {
        let text = OND.replace("  Night_Loss=1.5\n", "  Night_Loss=1.5\n  TPMax=25\n  TPNom=40\n  TPLim1=50\n  PLim1=4.0\n  TPLimAbs=60\n  PLimAbs=2.0\n");
        let i = parse_equipment(text.as_bytes(), "NL-INV-5K.OND", None).unwrap();
        let curve: Vec<[f64; 2]> = serde_json::from_value(i.record["temperature_derating"].clone()).unwrap();
        assert_eq!(curve, vec![[25.0, 5500.0], [40.0, 5000.0], [50.0, 4000.0], [60.0, 2000.0]]);
        let spec: solarcraft_model::equipment::InverterSpec = serde_json::from_value(i.record.clone()).unwrap();
        assert!(spec.temperature_derating_valid());
        for (t, w) in [(10.0, 5500.0), (25.0, 5500.0), (32.5, 5250.0), (45.0, 4500.0), (55.0, 3000.0), (60.0, 2000.0), (61.0, 0.0)] {
            assert!((spec.ac_limit_at(t) - w).abs() < 1e-9, "{t}: {}", spec.ac_limit_at(t));
        }
        // Without temperature keys there is no curve.
        assert!(parse_equipment(OND.as_bytes(), "NL-INV-5K.OND", None).unwrap().record.get("temperature_derating").is_none());
    }

    #[test]
    fn ond_maps_limits_and_efficiency_profile() {
        let i = parse_equipment(OND.as_bytes(), "NL-INV-5K.OND", None).unwrap();
        assert_eq!(i.kind, "inverter");
        let r = &i.record;
        assert_eq!(r["id"], "ond-nordlicht-solar-gmbh-nl-inv-5k");
        for (k, v) in [("pac_max_w", 5000.0), ("eta_nominal", 0.965), ("mppt_v_min", 125.0), ("mppt_v_max", 500.0), ("v_dc_max", 600.0), ("i_max_per_mppt", 26.0), ("night_w", 1.5), ("pdc_nominal_w", 5150.0), ("pdc_max_w", 7500.0), ("start_power_w", 40.0), ("v_ac", 230.0)] {
            assert!((r[k].as_f64().unwrap() - v).abs() < 1e-9, "{k}: {}", r[k]);
        }
        assert_eq!(r["mppt_count"], 2);
        assert_eq!(r["phases"], 1);
        assert_eq!(r["transformer"], false);
        let c = r["efficiency_curve"].as_array().unwrap();
        assert_eq!(c.len(), 4);
        // Middle profile: 5.00 / 5.15 kW in/out at full DC power -> (1.0, 0.9709).
        assert!((c[3][0].as_f64().unwrap() - 1.0).abs() < 1e-9 && (c[3][1].as_f64().unwrap() - 5.00 / 5.15).abs() < 1e-9, "{c:?}");
        assert!((c[0][0].as_f64().unwrap() - 0.26 / 5.15).abs() < 1e-9);
        assert_eq!(r["unverified"]["ond_efficiency_profiles_kw_in_out"].as_array().unwrap().len(), 3);
        assert_eq!(r["unverified"]["pan_p_max_out_w"], 5500.0);
        assert!(i.ignored_keys.contains(&"EfficEuroEta".to_string()), "{:?}", i.ignored_keys);
        assert!(i.warnings.iter().any(|w| w.contains("3 efficiency profiles")));
        let inv: solarcraft_model::equipment::InverterSpec = serde_json::from_value(r.clone()).unwrap();
        assert_eq!(inv.provenance, solarcraft_model::equipment::Provenance::Imported);
    }

    #[test]
    fn broken_files_are_reported_with_the_missing_key() {
        let no_voc = PAN.replace("  Voc=49.6\n", "");
        let x = parse_equipment(no_voc.as_bytes(), "x.pan", None).unwrap_err();
        assert_eq!(x.code, "EQUIPMENT_IMPORT");
        assert!(x.message.contains("Voc"), "{}", x.message);
        assert!(parse_equipment(b"hello", "x.pan", None).is_err());
        assert!(parse_equipment(PAN.as_bytes(), "x.pan", Some("inverter")).is_err());
        let bad_window = OND.replace("VMppMax=500", "VMppMax=100");
        assert!(parse_equipment(bad_window.as_bytes(), "x.ond", None).is_err());
    }

    #[test]
    fn folder_import_adds_to_project_and_library() {
        let dir = std::env::temp_dir().join(format!("sc-pan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("in")).unwrap();
        std::fs::write(dir.join("in/a.PAN"), PAN).unwrap();
        std::fs::write(dir.join("in/b.OND"), OND).unwrap();
        std::fs::write(dir.join("in/bad.pan"), "PVObject_=pvModule\nEnd of PVObject pvModule\n").unwrap();
        let proj = dir.join("p.solarcraft");
        crate::create_project(&proj, "Imp", 4.7, -74.0, None).unwrap();
        let lib = dir.join("lib.sqlite");
        let r = import_files(&dir.join("in"), None, Some(&proj), Some(&lib), None).unwrap();
        assert_eq!(r["items"].as_array().unwrap().len(), 2);
        assert_eq!(r["errors"].as_array().unwrap().len(), 1);
        let p = crate::get_project(&proj).unwrap();
        assert!(p.library.modules.iter().any(|m| m.id == "pan-nordlicht-solar-gmbh-nl-450m-72"));
        assert!(p.library.inverters.iter().any(|m| m.id == "ond-nordlicht-solar-gmbh-nl-inv-5k"));
        assert_eq!(crate::userlib::list(&lib, None, None).unwrap().len(), 2);
        std::fs::remove_dir_all(&dir).ok();
    }
}
