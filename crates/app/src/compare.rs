// SPDX-License-Identifier: GPL-3.0-or-later
//! Normalized comparison of two to six equipment records of one family (CAT-001).
//!
//! `compare` aligns the records attribute by attribute with a fixed unit per attribute (records in
//! the catalog and in the library are already normalised to SolarCraft's SI-based schema, see
//! `solarcraft_catalog::normalize`) and adds derived values:
//!
//! * module: STC power (nameplate, else Vmp x Imp), area, efficiency at STC (power over area at
//!   1000 W/m2), Pmax at a 60 degC cell temperature (`Pstc x (1 + gamma x (60 - 25))`, gamma in %/K),
//!   Voc per cell, price per Wp when the record carries `price` (and `currency`);
//! * inverter: European and CEC weighted efficiency from the part-load curve (the curve axis is
//!   P_dc/P_dc,nom; the load fractions of the weighting are converted with `pac_max / pdc_nom`;
//!   without a curve the nominal efficiency is used), DC/AC ratio limit, price per kW AC;
//! * battery systems: usable energy `capacity x (soc_max - soc_min)`, round-trip efficiency, price per
//!   usable kWh;
//! * any other family (including the category families of `categories.rs`): the schema fields.
//!
//! The best value of an attribute (highest or lowest as it makes sense) is marked; attributes that
//! are equal in all records are flagged `same`.
use crate::{e, Result};
use serde_json::{json, Value};
use solarcraft_model::equipment::curve_efficiency;
use std::path::Path;

const EURO: [(f64, f64); 6] = [(0.05, 0.03), (0.10, 0.06), (0.20, 0.13), (0.30, 0.10), (0.50, 0.48), (1.00, 0.20)];
const CEC: [(f64, f64); 6] = [(0.10, 0.04), (0.20, 0.05), (0.30, 0.12), (0.50, 0.21), (0.75, 0.53), (1.00, 0.05)];

/// (key, label, unit, higher is better: Some(true), lower: Some(false), neutral: None)
type Attr = (&'static str, &'static str, &'static str, Option<bool>);

const MODULE: &[Attr] = &[
    ("technology", "Technology", "", None), ("cells_in_series", "Cells in series", "", None), ("length_m", "Length", "m", None), ("width_m", "Width", "m", None),
    ("v_oc", "Voc", "V", None), ("i_sc", "Isc", "A", None), ("v_mp", "Vmp", "V", None), ("i_mp", "Imp", "A", None),
    ("alpha_sc", "Isc temperature coefficient", "A/K", None), ("beta_voc", "Voc temperature coefficient", "V/K", None), ("gamma_pmp", "Pmax temperature coefficient", "%/K", Some(true)),
    ("max_system_voltage_v", "Maximum system voltage", "V", Some(true)), ("weight_kg", "Weight", "kg", Some(false)), ("bifaciality", "Bifaciality", "", Some(true)),
];
const INVERTER: &[Attr] = &[
    ("pac_max_w", "AC power", "W", None), ("pdc_nominal_w", "Nominal DC power", "W", None), ("eta_nominal", "Nominal efficiency", "", Some(true)),
    ("mppt_count", "MPP trackers", "", Some(true)), ("mppt_v_min", "MPPT voltage min", "V", None), ("mppt_v_max", "MPPT voltage max", "V", None), ("v_dc_max", "Maximum DC voltage", "V", Some(true)),
    ("i_max_per_mppt", "Current per MPPT", "A", Some(true)), ("night_w", "Night consumption", "W", Some(false)), ("phases", "AC phases", "", None),
];
const BATTERY: &[Attr] = &[
    ("chemistry", "Chemistry", "", None), ("capacity_kwh", "Nominal capacity", "kWh", Some(true)), ("nominal_voltage_v", "Nominal voltage", "V", None),
    ("soc_min_pct", "Minimum SOC", "%", None), ("soc_max_pct", "Maximum SOC", "%", None), ("p_charge_max_kw", "Charge power", "kW", Some(true)), ("p_discharge_max_kw", "Discharge power", "kW", Some(true)),
    ("roundtrip_efficiency", "Round-trip efficiency", "", Some(true)), ("self_discharge_pct_per_month", "Self-discharge", "%/month", Some(false)), ("cycle_life", "Cycle life", "cycles", Some(true)),
];
const BATTERY_INVERTER: &[Attr] = &[("p_ac_max_w", "AC power", "W", Some(true)), ("standby_w", "Standby consumption", "W", Some(false)), ("battery_v_min", "Battery voltage min", "V", None), ("battery_v_max", "Battery voltage max", "V", None), ("battery_i_max", "Battery current max", "A", Some(true))];
const GENERATOR: &[Attr] = &[("rated_va", "Rated power", "VA", Some(true))];

/// The library kind of a catalog family name or a library kind.
fn kind_for(family: &str) -> &str {
    match family { "pvinverter" => "inverter", "batterysystem" => "battery", "batteryinverter" => "battery_inverter", other => other }
}

fn attrs_of(kind: &str) -> Vec<Attr> {
    match kind {
        "module" => MODULE.to_vec(), "inverter" => INVERTER.to_vec(), "battery" => BATTERY.to_vec(), "battery_inverter" => BATTERY_INVERTER.to_vec(), "generator" => GENERATOR.to_vec(),
        other => crate::categories::category(other).map(|c| c.fields.iter().map(|f| {
            let a: Attr = (f.name, f.name, f.unit, None);
            a
        }).collect()).unwrap_or_default(),
    }
}

fn num(r: &Value, k: &str) -> Option<f64> { r.get(k).and_then(Value::as_f64).filter(|x| x.is_finite()) }
fn round(x: f64, digits: i32) -> f64 { let m = 10f64.powi(digits); (x * m).round() / m }

fn weighted(curve: &[[f64; 2]], weights: &[(f64, f64)], pac: f64, pdc_nom: f64) -> Option<f64> {
    if curve.is_empty() || pdc_nom <= 0.0 { return None; }
    let total: f64 = weights.iter().map(|w| w.1).sum();
    Some(weights.iter().map(|&(load, w)| w * curve_efficiency(curve, load * pac / pdc_nom)).sum::<f64>() / total)
}

/// One derived row: key, label, unit, formula text, values per record.
struct Derived { key: &'static str, label: &'static str, unit: &'static str, formula: &'static str, higher_better: Option<bool>, values: Vec<Option<f64>> }

fn derived_rows(kind: &str, recs: &[Value]) -> Vec<Derived> {
    let col = |f: &dyn Fn(&Value) -> Option<f64>| recs.iter().map(f).collect::<Vec<_>>();
    let price = |r: &Value| num(r, "price").filter(|p| *p > 0.0);
    match kind {
        "module" => {
            let pstc = |r: &Value| num(r, "nameplate_w").or_else(|| Some(num(r, "v_mp")? * num(r, "i_mp")?));
            let area = |r: &Value| Some(num(r, "length_m")? * num(r, "width_m")?);
            let mut v = vec![
                Derived { key: "pmax_stc_w", label: "Pmax at STC", unit: "W", formula: "nameplate power, else Vmp x Imp", higher_better: Some(true), values: col(&pstc) },
                Derived { key: "area_m2", label: "Module area", unit: "m2", formula: "length x width", higher_better: None, values: col(&area) },
                Derived { key: "efficiency_pct", label: "Efficiency at STC", unit: "%", formula: "Pmax / (area x 1000 W/m2)", higher_better: Some(true), values: col(&|r| Some(pstc(r)? / area(r)? / 10.0)) },
                Derived { key: "pmax_60c_w", label: "Pmax at 60 degC cell temperature", unit: "W", formula: "Pstc x (1 + gamma x (60 - 25) / 100)", higher_better: Some(true), values: col(&|r| Some(pstc(r)? * (1.0 + num(r, "gamma_pmp")? / 100.0 * 35.0))) },
                Derived { key: "voc_per_cell_v", label: "Voc per cell", unit: "V", formula: "Voc / cells in series", higher_better: None, values: col(&|r| { let n = num(r, "cells_in_series")?; (n > 0.0).then(|| num(r, "v_oc").map(|v| v / n))? }) },
            ];
            if recs.iter().any(|r| price(r).is_some()) {
                v.push(Derived { key: "price_per_wp", label: "Price per Wp", unit: "currency/Wp", formula: "price / Pmax at STC (price in the record's currency)", higher_better: Some(false), values: col(&|r| Some(price(r)? / pstc(r)?)) });
            }
            v
        }
        "inverter" => {
            let pdc_nom = |r: &Value| num(r, "pdc_nominal_w").or_else(|| Some(num(r, "pac_max_w")? / num(r, "eta_nominal").filter(|e| *e > 0.0)?));
            let curve = |r: &Value| -> Vec<[f64; 2]> { serde_json::from_value(r.get("efficiency_curve").cloned().unwrap_or(Value::Null)).unwrap_or_default() };
            let eff = |r: &Value, w: &[(f64, f64)]| { let c = curve(r); if c.is_empty() { num(r, "eta_nominal") } else { weighted(&c, w, num(r, "pac_max_w")?, pdc_nom(r)?) } };
            let mut v = vec![
                Derived { key: "euro_efficiency", label: "European efficiency", unit: "", formula: "weights 3/6/13/10/48/20 % at 5/10/20/30/50/100 % load", higher_better: Some(true), values: col(&|r| eff(r, &EURO)) },
                Derived { key: "cec_efficiency", label: "CEC efficiency", unit: "", formula: "weights 4/5/12/21/53/5 % at 10/20/30/50/75/100 % load", higher_better: Some(true), values: col(&|r| eff(r, &CEC)) },
                Derived { key: "dc_ac_limit", label: "DC to AC power ratio", unit: "", formula: "nominal DC power / AC power", higher_better: None, values: col(&|r| Some(pdc_nom(r)? / num(r, "pac_max_w")?)) },
            ];
            if recs.iter().any(|r| price(r).is_some()) {
                v.push(Derived { key: "price_per_kw", label: "Price per kW AC", unit: "currency/kW", formula: "price / (AC power / 1000)", higher_better: Some(false), values: col(&|r| Some(price(r)? / (num(r, "pac_max_w")? / 1000.0))) });
            }
            v
        }
        "battery" => {
            let usable = |r: &Value| Some(num(r, "capacity_kwh")? * (num(r, "soc_max_pct")? - num(r, "soc_min_pct")?) / 100.0);
            let mut v = vec![Derived { key: "usable_kwh", label: "Usable energy", unit: "kWh", formula: "capacity x (SOC max - SOC min)", higher_better: Some(true), values: col(&usable) }];
            if recs.iter().any(|r| price(r).is_some()) {
                v.push(Derived { key: "price_per_usable_kwh", label: "Price per usable kWh", unit: "currency/kWh", formula: "price / usable energy", higher_better: Some(false), values: col(&|r| Some(price(r)? / usable(r)?)) });
            }
            v
        }
        _ => vec![],
    }
}

fn best_index(values: &[Value], higher: Option<bool>) -> Option<usize> {
    let h = higher?;
    let nums: Vec<(usize, f64)> = values.iter().enumerate().filter_map(|(i, v)| v.as_f64().map(|x| (i, x))).collect();
    if nums.len() < 2 || nums.iter().all(|n| (n.1 - nums[0].1).abs() < 1e-12) { return None; }
    nums.iter().copied().max_by(|a, b| { let o = a.1.total_cmp(&b.1); if h { o } else { o.reverse() } }).map(|x| x.0)
}

/// Compare already resolved records (SolarCraft schema). `labels` name the columns.
pub fn compare_records(kind: &str, labels: &[Value], recs: &[Value]) -> Result<Value> {
    if !(2..=6).contains(&recs.len()) { return Err(e("INVALID_ARGUMENT", "compare needs 2 to 6 records")); }
    let attrs = attrs_of(kind);
    if attrs.is_empty() { return Err(e("INVALID_ARGUMENT", format!("'{kind}' has no comparable attributes"))); }
    let attributes: Vec<Value> = attrs.iter().filter(|a| recs.iter().any(|r| r.get(a.0).is_some_and(|v| !v.is_null()))).map(|&(key, label, unit, higher)| {
        let values: Vec<Value> = recs.iter().map(|r| r.get(key).cloned().filter(|v| !v.is_null()).unwrap_or(Value::Null)).collect();
        let same = values.windows(2).all(|w| w[0] == w[1]);
        json!({"key": key, "label": label, "unit": unit, "values": values, "same": same, "best": best_index(&values, higher)})
    }).collect();
    let derived: Vec<Value> = derived_rows(kind, recs).into_iter().map(|d| {
        let values: Vec<Value> = d.values.iter().map(|v| v.map_or(Value::Null, |x| json!(round(x, if d.unit.is_empty() { 4 } else { 3 })))).collect();
        json!({"key": d.key, "label": d.label, "unit": d.unit, "formula": d.formula, "values": values, "best": best_index(&values, d.higher_better), "same": values.windows(2).all(|w| w[0] == w[1])})
    }).collect();
    Ok(json!({"kind": kind, "records": labels, "attributes": attributes, "derived": derived}))
}

/// Compare catalog records (`source = "catalog"`) or user-library records (`"library"`) of one family.
/// `items` are `(id, optional version)`; versions apply to the catalog only.
pub fn compare(source: &str, catalog: &Path, library: &Path, family: &str, items: &[(String, Option<i64>)]) -> Result<Value> {
    if !(2..=6).contains(&items.len()) { return Err(e("INVALID_ARGUMENT", "compare needs 2 to 6 records")); }
    let kind = kind_for(family);
    let (mut recs, mut labels) = (vec![], vec![]);
    for (id, version) in items {
        let (rec, label) = match source {
            "catalog" => {
                let (rec, cref, _) = solarcraft_catalog::resolve(catalog, family, id, *version).map_err(|m| e("CATALOG", m))?;
                let label = json!({"id": id, "version": cref.version, "manufacturer": rec["manufacturer"], "model": rec["model"], "source": "catalog"});
                (rec, label)
            }
            "library" => {
                let it = crate::userlib::get(library, kind, id)?;
                let label = json!({"id": id, "rev": it.rev, "manufacturer": it.record["manufacturer"], "model": it.record["model"], "source": "library"});
                (it.record, label)
            }
            other => return Err(e("INVALID_ARGUMENT", format!("source must be catalog or library, not '{other}'"))),
        };
        recs.push(rec);
        labels.push(label);
    }
    let mut out = compare_records(kind, &labels, &recs)?;
    out["family"] = json!(family);
    out["source"] = json!(source);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(id: &str, vmp: f64, imp: f64, gamma: f64, price: Option<f64>) -> Value {
        let mut r = json!({"id": id, "manufacturer": "Acme", "model": id, "technology": "mono", "cells_in_series": 60, "length_m": 1.7, "width_m": 1.0,
            "v_oc": 38.0, "i_sc": 10.0, "v_mp": vmp, "i_mp": imp, "alpha_sc": 0.0005, "beta_voc": -0.003, "gamma_pmp": gamma});
        if let Some(p) = price { r["price"] = json!(p); }
        r
    }

    #[test]
    fn modules_align_with_efficiency_temperature_corrected_power_and_price_per_wp() {
        let labels = vec![json!({"id": "a"}), json!({"id": "b"})];
        let r = compare_records("module", &labels, &[module("a", 31.0, 10.0, -0.35, Some(93.0)), module("b", 32.0, 10.0, -0.30, Some(112.0))]).unwrap();
        let d = |k: &str| r["derived"].as_array().unwrap().iter().find(|x| x["key"] == k).unwrap().clone();
        assert_eq!(d("pmax_stc_w")["values"], json!([310.0, 320.0]));
        assert_eq!(d("efficiency_pct")["values"], json!([18.235, 18.824]));
        // 310 x (1 - 0.0035 x 35) = 272.025; 320 x (1 - 0.003 x 35) = 286.4
        assert_eq!(d("pmax_60c_w")["values"], json!([272.025, 286.4]));
        assert_eq!(d("pmax_60c_w")["best"], 1);
        assert_eq!(d("price_per_wp")["values"], json!([0.3, 0.35]));
        assert_eq!(d("price_per_wp")["best"], 0, "the lower price per Wp is best");
        let attrs = r["attributes"].as_array().unwrap();
        let get = |k: &str| attrs.iter().find(|x| x["key"] == k).unwrap();
        assert_eq!(get("v_mp")["unit"], "V");
        assert_eq!(get("v_oc")["same"], true);
        assert_eq!(get("gamma_pmp")["best"], 1);
        // Without prices there is no price row.
        let r = compare_records("module", &labels, &[module("a", 31.0, 10.0, -0.35, None), module("b", 32.0, 10.0, -0.30, None)]).unwrap();
        assert!(r["derived"].as_array().unwrap().iter().all(|x| x["key"] != "price_per_wp"));
        assert!(compare_records("module", &labels[..1], &[module("a", 31.0, 10.0, -0.35, None)]).is_err());
    }

    #[test]
    fn inverter_euro_and_cec_efficiency_and_battery_usable_energy() {
        let inv = |id: &str, eff: f64| json!({"id": id, "manufacturer": "A", "model": id, "pac_max_w": 10000.0, "eta_nominal": eff, "pdc_nominal_w": 10000.0 / eff,
            "efficiency_curve": [[0.05, eff - 0.02], [0.1, eff - 0.01], [0.2, eff], [0.5, eff], [1.0, eff]]});
        let labels = vec![json!({"id": "a"}), json!({"id": "b"})];
        let r = compare_records("inverter", &labels, &[inv("a", 0.97), inv("b", 0.96)]).unwrap();
        let eu = r["derived"].as_array().unwrap().iter().find(|x| x["key"] == "euro_efficiency").unwrap().clone();
        let (a, b) = (eu["values"][0].as_f64().unwrap(), eu["values"][1].as_f64().unwrap());
        assert!(a > b && a > 0.955 && a < 0.975, "{a} {b}");
        assert_eq!(eu["best"], 0);
        let bat = |id: &str, kwh: f64, lo: f64| json!({"id": id, "manufacturer": "A", "model": id, "capacity_kwh": kwh, "soc_min_pct": lo, "soc_max_pct": 100.0, "chemistry": "lfp", "price": 4000.0});
        let r = compare_records("battery", &labels, &[bat("a", 10.0, 10.0), bat("b", 10.0, 0.0)]).unwrap();
        let u = r["derived"].as_array().unwrap().iter().find(|x| x["key"] == "usable_kwh").unwrap().clone();
        assert_eq!(u["values"], json!([9.0, 10.0]));
        let p = r["derived"].as_array().unwrap().iter().find(|x| x["key"] == "price_per_usable_kwh").unwrap().clone();
        assert_eq!(p["best"], 1);
    }

    #[test]
    fn library_records_of_any_category_compare_by_their_schema() {
        let dir = std::env::temp_dir().join(format!("sc-compare-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let lib = dir.join("lib.sqlite");
        for (id, a) in [("cb-1", 16.0), ("cb-2", 32.0)] {
            crate::userlib::put(&lib, "circuit_breaker", &json!({"id": id, "manufacturer": "A", "model": id, "rated_current_a": a, "rated_voltage_v": 400, "poles": 3}), "user").unwrap();
        }
        let items = vec![("cb-1".to_string(), None), ("cb-2".to_string(), None)];
        let r = compare("library", &dir.join("none.sqlite"), &lib, "circuit_breaker", &items).unwrap();
        let cur = r["attributes"].as_array().unwrap().iter().find(|x| x["key"] == "rated_current_a").unwrap().clone();
        assert_eq!(cur["values"], json!([16.0, 32.0]));
        assert_eq!(cur["unit"], "A");
        assert_eq!(cur["same"], false);
        assert!(compare("bogus", &dir, &lib, "module", &items).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }
}
