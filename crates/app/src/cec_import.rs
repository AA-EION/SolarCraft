// SPDX-License-Identifier: GPL-3.0-or-later
//! Import of inverters from a CEC/Sandia inverter database in CSV form (ELEC-007), the layout
//! used by the public SAM and pvlib inverter libraries: a header row with `Name`, `Vac`, `Pso`,
//! `Paco`, `Pdco`, `Vdco`, `C0`..`C3`, `Pnt`, `Vdcmax`, `Idcmax`, `Mppt_low`, `Mppt_high`, then
//! optional `Units` and `[0]` rows, then one inverter per row.
//!
//! Each row's Sandia parameters (King et al. 2007, SAND2007-5036) are evaluated with
//! [`solarcraft_pv::inverter::Sandia`] to part-load curves at the MPP window minimum, the
//! nominal DC voltage `Vdco` and the window maximum (`voltage_efficiency`); the curve at `Vdco`
//! is also the record's `efficiency_curve`. `eta_nominal` is the CEC weighted efficiency at
//! `Vdco`, `Pso` is the start power and `Pnt` the night consumption. The database carries no
//! tracker count, so every record has one MPP tracker with the full `Idcmax`.
use crate::equipment_import::Imported;
use crate::{e, Result};
use serde_json::{json, Value};
use solarcraft_model::equipment::{VoltageCurve, VoltageEfficiency};
use solarcraft_pv::inverter::Sandia;

/// Load fractions of `Pdco` at which the curves are sampled.
const LOAD: [f64; 10] = [0.02, 0.05, 0.1, 0.2, 0.3, 0.5, 0.75, 1.0, 1.1, 1.2];
/// CEC weighting: (fraction of rated power, weight).
const CEC_WEIGHTS: [(f64, f64); 6] = [(0.1, 0.04), (0.2, 0.05), (0.3, 0.12), (0.5, 0.21), (0.75, 0.53), (1.0, 0.05)];

/// True when the text looks like a CEC/Sandia inverter table.
pub fn looks_like_cec(text: &str) -> bool {
    text.lines().next().map(split_csv).is_some_and(|h| ["Name", "Paco", "Pdco", "Vdco", "C0"].iter().all(|k| h.iter().any(|c| c.eq_ignore_ascii_case(k))))
}

fn split_csv(line: &str) -> Vec<String> {
    let (mut out, mut cell, mut quoted, mut chars) = (vec![], String::new(), false, line.trim_end_matches(['\r', '\n']).chars().peekable());
    while let Some(c) = chars.next() {
        match c {
            '"' if quoted && chars.peek() == Some(&'"') => { cell.push('"'); chars.next(); }
            '"' => quoted = !quoted,
            ',' if !quoted => out.push(std::mem::take(&mut cell).trim().to_string()),
            _ => cell.push(c),
        }
    }
    out.push(cell.trim().to_string());
    out
}

fn slug(s: &str) -> String {
    let t: String = s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect();
    t.split('-').filter(|x| !x.is_empty()).collect::<Vec<_>>().join("-")
}

/// Part-load curve `(P_dc / Pdco, P_ac / P_dc)` at one DC voltage, up to the AC limit.
fn curve(s: &Sandia, v_dc: f64) -> Vec<[f64; 2]> {
    let mut out: Vec<[f64; 2]> = vec![];
    for f in LOAD {
        let p_dc = f * s.pdco;
        if p_dc <= s.pso { continue; }
        let ac = s.ac_power(v_dc, p_dc);
        // Points stop below the AC limit: clipping is applied separately.
        if ac.is_nan() || ac <= 0.0 || ac >= s.paco { break; }
        out.push([f, (ac / p_dc).min(1.0)]);
    }
    out
}

/// Parse a CEC/Sandia inverter table. `filter` keeps rows whose name contains it (case-insensitive).
pub fn parse(bytes: &[u8], file: &str, filter: Option<&str>) -> Result<(Vec<Imported>, Vec<Value>)> {
    let (text, encoding) = crate::equipment_import::decode_text(bytes);
    let mut lines = text.lines();
    let header = split_csv(lines.next().unwrap_or(""));
    let col = |k: &str| header.iter().position(|c| c.eq_ignore_ascii_case(k));
    for k in ["Name", "Paco", "Pdco", "Vdco", "Pso", "C0", "C1", "C2", "C3"] {
        if col(k).is_none() { return Err(e("EQUIPMENT_IMPORT", format!("{file}: not a CEC/Sandia inverter table (column {k} is missing)"))); }
    }
    let filter = filter.map(str::to_lowercase);
    let (mut items, mut errors) = (vec![], vec![]);
    for (n, line) in lines.enumerate() {
        let row = split_csv(line);
        let name = row.get(col("Name").unwrap()).cloned().unwrap_or_default();
        if name.is_empty() || name.eq_ignore_ascii_case("units") || name.starts_with('[') { continue; }
        if filter.as_ref().is_some_and(|f| !name.to_lowercase().contains(f)) { continue; }
        let get = |k: &str| col(k).and_then(|i| row.get(i)).and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite());
        let row_no = n + 2;
        let need = |k: &str| get(k).ok_or_else(|| format!("row {row_no} ({name}): {k} is missing"));
        let parsed = (|| -> std::result::Result<(Value, Vec<String>), String> {
            let s = Sandia { paco: need("Paco")?, pdco: need("Pdco")?, vdco: need("Vdco")?, pso: need("Pso")?, c0: need("C0")?, c1: need("C1")?, c2: need("C2")?, c3: need("C3")?, pnt: get("Pnt").unwrap_or(0.0) };
            if !(s.paco > 0.0 && s.pdco > s.pso && s.vdco > 0.0) { return Err(format!("row {row_no} ({name}): Paco, Pdco and Vdco must be positive and Pdco above Pso")); }
            let mut warnings = vec![];
            let (lo, hi) = match (get("Mppt_low"), get("Mppt_high")) {
                (Some(lo), Some(hi)) if lo > 0.0 && lo < s.vdco && hi > s.vdco => (lo, hi),
                _ => { warnings.push("no usable MPP window (Mppt_low < Vdco < Mppt_high); 0.8 and 1.2 times Vdco are used".to_string()); (0.8 * s.vdco, 1.2 * s.vdco) }
            };
            let v_max = get("Vdcmax").filter(|v| *v >= hi).unwrap_or(hi);
            let i_max = get("Idcmax").filter(|v| *v > 0.0).unwrap_or_else(|| { warnings.push("Idcmax missing; estimated from Pdco and the MPP window minimum".into()); s.pdco / lo });
            let nominal = curve(&s, s.vdco);
            if nominal.len() < 2 { return Err(format!("row {row_no} ({name}): the Sandia parameters give no usable efficiency curve")); }
            let eta = CEC_WEIGHTS.iter().map(|(f, w)| { let p_dc = f * s.pdco; w * (s.ac_power(s.vdco, p_dc).max(0.0) / p_dc) }).sum::<f64>();
            let (manufacturer, model) = name.split_once(':').map(|(m, rest)| (m.trim().to_string(), rest.trim().to_string())).unwrap_or_else(|| (String::new(), name.clone()));
            let mut rec = json!({
                "id": format!("cec-{}", slug(&name)), "manufacturer": manufacturer, "model": model, "provenance": "imported",
                "pac_max_w": s.paco, "eta_nominal": eta.clamp(0.5, 0.999), "mppt_v_min": lo, "mppt_v_max": hi, "v_dc_max": v_max, "mppt_count": 1, "i_max_per_mppt": i_max,
                "night_w": s.pnt.abs(), "start_power_w": s.pso, "pdc_nominal_w": s.pdco, "v_dc_nominal": s.vdco, "i_dc_max": i_max,
                "efficiency_curve": nominal,
                "datasheet_ref": format!("CEC/Sandia inverter table {file}, row {row_no}"),
                "unverified": {"sandia": {"paco": s.paco, "pdco": s.pdco, "vdco": s.vdco, "pso": s.pso, "c0": s.c0, "c1": s.c1, "c2": s.c2, "c3": s.c3, "pnt": s.pnt}},
            });
            if let Some(v) = get("Vac").filter(|v| *v > 0.0) { rec["v_ac"] = json!(v); }
            let ve = VoltageEfficiency { curves: [lo, s.vdco, hi].iter().map(|&v_dc| VoltageCurve { v_dc, curve: curve(&s, v_dc) }).collect() };
            if ve.valid() { rec["voltage_efficiency"] = json!(ve); } else { warnings.push("the curves at the MPP window limits are not valid; only the curve at Vdco is used".into()); }
            let record = crate::plant_ops::canonical_equipment("inverter", &rec).map_err(|x| format!("row {row_no} ({name}): {}", x.message))?;
            Ok((record, warnings))
        })();
        match parsed {
            Ok((record, warnings)) => items.push(Imported { kind: "inverter", record, file: file.into(), encoding, decimal_comma: false, warnings, ignored_keys: vec![] }),
            Err(message) => errors.push(json!({"file": file, "code": "EQUIPMENT_IMPORT", "message": message})),
        }
    }
    Ok((items, errors))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Synthetic parameters in the public table layout; not a real product.
    const CSV: &str = "Name,Vac,Pso,Paco,Pdco,Vdco,C0,C1,C2,C3,Pnt,Vdcmax,Idcmax,Mppt_low,Mppt_high,CEC_Date,CEC_Type\n\
Units,V,W,W,W,V,1/W,1/V,1/V,1/V,W,V,A,V,V,,\n\
[0],[1],[2],[3],[4],[5],[6],[7],[8],[9],[10],[11],[12],[13],[14],[15],[16]\n\
\"Example Power: EP-5000 [240V]\",240,30.0,5000,5200,380,-6.0e-6,4.0e-5,1.5e-3,-1.0e-3,1.5,600,14.0,200,550,,Utility Interactive\n\
\"Example Power: EP-3000, \"\"US\"\" [208V]\",208,20.0,3000,3120,350,-8.0e-6,3.0e-5,1.0e-3,-8.0e-4,1.0,500,9.0,0,0,,Utility Interactive\n\
Broken Row,240,30,abc,5200,380,0,0,0,0,1,600,14,200,550,,\n";

    #[test]
    fn maps_sandia_rows_to_inverter_records() {
        assert!(looks_like_cec(CSV));
        let (items, errors) = parse(CSV.as_bytes(), "t.csv", None).unwrap();
        assert_eq!(items.len(), 2);
        assert_eq!(errors.len(), 1, "{errors:?}");
        let r = &items[0].record;
        assert_eq!(r["manufacturer"], "Example Power");
        assert_eq!(r["model"], "EP-5000 [240V]");
        assert_eq!(r["pac_max_w"], 5000.0);
        assert_eq!(r["start_power_w"], 30.0);
        assert_eq!(r["mppt_v_min"], 200.0);
        let spec: solarcraft_model::equipment::InverterSpec = serde_json::from_value(r.clone()).unwrap();
        let s = Sandia { paco: 5000.0, pdco: 5200.0, vdco: 380.0, pso: 30.0, c0: -6.0e-6, c1: 4.0e-5, c2: 1.5e-3, c3: -1.0e-3, pnt: 1.5 };
        // The sampled curves reproduce the Sandia model at the sampled loads and voltages.
        let ve = spec.voltage_efficiency.as_ref().unwrap();
        for v in [200.0, 380.0, 550.0] {
            let eta = ve.efficiency(0.5, v);
            assert!((eta - s.ac_power(v, 2600.0) / 2600.0).abs() < 1e-9, "{v}: {eta}");
        }
        assert!(spec.eta_nominal > 0.9 && spec.eta_nominal < 0.99, "{}", spec.eta_nominal);
        // The second row has no MPP window: a warning and 0.8/1.2 × Vdco.
        assert_eq!(items[1].record["model"], "EP-3000, \"US\" [208V]");
        assert_eq!(items[1].record["mppt_v_min"], 280.0);
        assert!(items[1].warnings.iter().any(|w| w.contains("MPP window")));
        let (filtered, _) = parse(CSV.as_bytes(), "t.csv", Some("ep-3000")).unwrap();
        assert_eq!(filtered.len(), 1);
    }

    #[test]
    fn rejects_other_tables() {
        assert!(!looks_like_cec("a,b,c\n1,2,3\n"));
        assert!(parse(b"Name,Paco\nx,1\n", "x.csv", None).is_err());
    }
}
