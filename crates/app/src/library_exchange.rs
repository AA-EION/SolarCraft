// SPDX-License-Identifier: GPL-3.0-or-later
//! Bulk exchange of the user equipment library (CAT-009): JSON and CSV export, CSV/JSON import
//! with header mapping and duplicate detection, and a lossless backup/restore that keeps
//! revisions, sources, timestamps and deletions.
//!
//! * **JSON** (`solarcraft-library/1`): `{"schema", "exported_unix", "items": [{kind, id, rev,
//!   source, updated_unix, deleted, record}]}`. With `all_revisions` every revision (and deletion
//!   marker) is written; `import` with `mode = "restore"` puts them back exactly.
//! * **CSV**: one equipment kind per file. Columns are `kind, id, manufacturer, model, version`
//!   followed by the record's other fields as dotted paths (`model_params.r_s`); arrays are JSON
//!   text in one cell. Import maps headers by normalised name, by the alias table below, or by
//!   an explicit `mapping` (`{"Voc [V]": "v_oc"}`); unmapped columns are reported. `;` and tab
//!   separators and decimal commas are accepted.
//! * **Duplicates** are records of the same kind with equal manufacturer + model + version
//!   (case-insensitive). Version is `unverified.version`, else the catalog reference's version.
//!   `on_duplicate`: `skip` (default), `new_revision` (adds a revision to the existing record),
//!   `keep_both` (new id) or `fail` (nothing is written).
use crate::plant_ops::{canonical_equipment_opts, is_library_kind};
use crate::userlib;
use crate::{e, Result};
use rusqlite::params;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub const SCHEMA: &str = "solarcraft-library/1";

fn now() -> i64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) }

/// A record's version for duplicate detection.
pub fn record_version(rec: &Value) -> String {
    let v = &rec["unverified"]["version"];
    if let Some(s) = v.as_str().filter(|s| !s.is_empty()) { return s.to_string(); }
    if v.is_number() { return v.to_string(); }
    rec["catalog_ref"]["version"].as_i64().map(|n| n.to_string()).unwrap_or_default()
}

fn dup_key(kind: &str, rec: &Value) -> (String, String, String, String) {
    let n = |s: &str| s.trim().to_lowercase();
    (kind.into(), n(rec["manufacturer"].as_str().unwrap_or("")), n(rec["model"].as_str().unwrap_or("")), n(&record_version(rec)))
}

struct Row { kind: String, id: String, rev: i64, source: String, updated_unix: i64, deleted: bool, record: Value }

fn rows(lib: &Path, kind: Option<&str>, selection: Option<&[(String, String)]>, all_revisions: bool) -> Result<Vec<Row>> {
    let c = userlib::conn(lib)?;
    let mut sql = "SELECT kind,id,rev,body,source,updated_unix,deleted FROM item i".to_string();
    if !all_revisions { sql.push_str(" WHERE deleted=0 AND rev=(SELECT MAX(r.rev) FROM item r WHERE r.kind=i.kind AND r.id=i.id)"); }
    sql.push_str(" ORDER BY kind,id,rev");
    let mut st = c.prepare(&sql).map_err(|x| e("LIBRARY", x))?;
    let out = st.query_map([], |r| {
        let body: String = r.get(3)?;
        Ok(Row { kind: r.get(0)?, id: r.get(1)?, rev: r.get(2)?, record: serde_json::from_str(&body).unwrap_or(Value::Null), source: r.get(4)?, updated_unix: r.get(5)?, deleted: r.get::<_, i64>(6)? != 0 })
    }).map_err(|x| e("LIBRARY", x))?.filter_map(|x| x.ok())
        .filter(|r| kind.is_none_or(|k| r.kind == k) && selection.is_none_or(|s| s.iter().any(|(k, i)| *k == r.kind && *i == r.id))).collect();
    Ok(out)
}

fn flatten(prefix: &str, v: &Value, out: &mut BTreeMap<String, String>) {
    match v {
        Value::Object(m) if !m.is_empty() => for (k, x) in m { flatten(&if prefix.is_empty() { k.clone() } else { format!("{prefix}.{k}") }, x, out); },
        Value::Null => {}
        Value::String(s) => { out.insert(prefix.into(), s.clone()); }
        Value::Array(_) | Value::Object(_) => { out.insert(prefix.into(), v.to_string()); }
        other => { out.insert(prefix.into(), other.to_string()); }
    }
}

fn csv_cell(s: &str) -> String { if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s.to_string() } }

/// Export the library (or the selected records) to JSON or CSV. `selection` lists `(kind, id)`.
pub fn export(lib: &Path, output: &Path, format: &str, kind: Option<&str>, selection: Option<&[(String, String)]>, all_revisions: bool) -> Result<Value> {
    if let Some(k) = kind { if !is_library_kind(k) { return Err(e("INVALID_ARGUMENT", format!("unknown kind '{k}'"))); } }
    let rs = rows(lib, kind, selection, all_revisions && format == "json")?;
    let bytes = match format {
        "json" => {
            let items: Vec<Value> = rs.iter().map(|r| json!({"kind": r.kind, "id": r.id, "rev": r.rev, "source": r.source, "updated_unix": r.updated_unix, "deleted": r.deleted, "record": r.record})).collect();
            serde_json::to_vec_pretty(&json!({"schema": SCHEMA, "exported_unix": now(), "all_revisions": all_revisions, "items": items})).map_err(|x| e("EXPORT", x))?
        }
        "csv" => {
            let kinds: BTreeSet<&str> = rs.iter().map(|r| r.kind.as_str()).collect();
            if kinds.len() > 1 { return Err(e("INVALID_ARGUMENT", format!("a CSV file holds one equipment kind; choose kind = one of {}", kinds.into_iter().collect::<Vec<_>>().join(", ")))); }
            let flat: Vec<BTreeMap<String, String>> = rs.iter().map(|r| {
                let mut m = BTreeMap::new();
                flatten("", &r.record, &mut m);
                m.remove("unverified.version");
                m.insert("kind".into(), r.kind.clone());
                m.insert("version".into(), record_version(&r.record));
                m
            }).collect();
            let lead = ["kind", "id", "manufacturer", "model", "version"];
            let mut cols: Vec<String> = lead.iter().map(|s| s.to_string()).collect();
            let rest: BTreeSet<&String> = flat.iter().flat_map(|m| m.keys()).filter(|k| !lead.contains(&k.as_str())).collect();
            cols.extend(rest.into_iter().cloned());
            let mut out = String::from("\u{feff}");
            out.push_str(&cols.iter().map(|c| csv_cell(c)).collect::<Vec<_>>().join(","));
            out.push_str("\r\n");
            for m in &flat { out.push_str(&cols.iter().map(|c| csv_cell(m.get(c).map_or("", String::as_str))).collect::<Vec<_>>().join(",")); out.push_str("\r\n"); }
            out.into_bytes()
        }
        other => return Err(e("INVALID_ARGUMENT", format!("format must be json or csv, not '{other}'"))),
    };
    if let Some(d) = output.parent().filter(|d| !d.as_os_str().is_empty()) { std::fs::create_dir_all(d).map_err(|x| e("FILE_WRITE", x))?; }
    std::fs::write(output, &bytes).map_err(|x| e("FILE_WRITE", format!("{}: {x}", output.display())))?;
    Ok(json!({"file": output, "format": format, "records": rs.len(), "bytes": bytes.len(), "all_revisions": all_revisions && format == "json"}))
}

/// Split CSV text into rows (RFC 4180 quoting).
pub fn parse_csv(text: &str, delim: char) -> Vec<Vec<String>> {
    let (mut rows, mut row, mut cell, mut quoted, mut chars) = (vec![], vec![], String::new(), false, text.chars().peekable());
    while let Some(c) = chars.next() {
        if quoted {
            if c == '"' { if chars.peek() == Some(&'"') { cell.push('"'); chars.next(); } else { quoted = false; } } else { cell.push(c); }
        } else if c == '"' && cell.is_empty() { quoted = true; }
        else if c == delim { row.push(std::mem::take(&mut cell)); }
        else if c == '\n' || c == '\r' {
            if c == '\r' && chars.peek() == Some(&'\n') { chars.next(); }
            row.push(std::mem::take(&mut cell));
            if row.iter().any(|x| !x.is_empty()) { rows.push(std::mem::take(&mut row)); } else { row.clear(); }
        } else { cell.push(c); }
    }
    if !cell.is_empty() || !row.is_empty() { row.push(cell); if row.iter().any(|x| !x.is_empty()) { rows.push(row); } }
    rows
}

fn norm_header(h: &str) -> String {
    let mut s = String::new();
    let mut depth = 0;
    for c in h.trim().trim_start_matches('\u{feff}').chars() {
        match c { '(' | '[' => depth += 1, ')' | ']' => depth = (depth - 1).max(0), c if depth == 0 => s.push(c.to_ascii_lowercase()), _ => {} }
    }
    let t: String = s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' { c } else { '_' }).collect();
    t.split('_').filter(|x| !x.is_empty()).collect::<Vec<_>>().join("_")
}

const ALIASES: &[(&str, &str)] = &[
    ("make", "manufacturer"), ("brand", "manufacturer"), ("company", "manufacturer"), ("maker", "manufacturer"),
    ("type", "model"), ("name", "model"), ("model_name", "model"), ("product", "model"),
    ("revision", "version"), ("rev", "version"), ("sku", "id"),
    ("voc", "v_oc"), ("open_circuit_voltage", "v_oc"), ("isc", "i_sc"), ("short_circuit_current", "i_sc"),
    ("vmp", "v_mp"), ("vmpp", "v_mp"), ("imp", "i_mp"), ("impp", "i_mp"),
    ("pmax", "nameplate_w"), ("pnom", "nameplate_w"), ("power", "nameplate_w"), ("stc_power", "nameplate_w"),
    ("cells", "cells_in_series"), ("ncels", "cells_in_series"), ("length", "length_m"), ("width", "width_m"),
    ("alpha", "alpha_sc"), ("muisc", "alpha_sc"), ("beta", "beta_voc"), ("muvoc", "beta_voc"), ("gamma", "gamma_pmp"), ("mupmp", "gamma_pmp"),
    ("pac", "pac_max_w"), ("ac_power", "pac_max_w"), ("ac_power_w", "pac_max_w"), ("efficiency", "eta_nominal"), ("eta", "eta_nominal"),
    ("mppt_min", "mppt_v_min"), ("mppt_max", "mppt_v_max"), ("vdc_max", "v_dc_max"), ("mppts", "mppt_count"), ("imax_per_mppt", "i_max_per_mppt"),
    ("capacity", "capacity_kwh"), ("voltage", "nominal_voltage_v"),
];
const STRING_PATHS: [&str; 8] = ["id", "manufacturer", "model", "technology", "datasheet_ref", "description", "version", "unverified.version"];

fn set_path(root: &mut Value, path: &str, v: Value) {
    let mut cur = root;
    let parts: Vec<&str> = path.split('.').collect();
    for (i, p) in parts.iter().enumerate() {
        if i + 1 == parts.len() { cur[*p] = v; return; }
        if !cur[*p].is_object() { cur[*p] = Value::Object(Map::new()); }
        cur = &mut cur[*p];
    }
}

fn cell_value(path: &str, raw: &str, decimal_comma_ok: bool) -> Option<Value> {
    let t = raw.trim();
    if t.is_empty() { return None; }
    if STRING_PATHS.contains(&path) || crate::categories::is_text_field(path) { return Some(Value::String(t.to_string())); }
    if t.starts_with('[') || t.starts_with('{') { return serde_json::from_str(t).ok().or_else(|| Some(Value::String(t.into()))); }
    match t { "true" | "TRUE" | "True" => return Some(json!(true)), "false" | "FALSE" | "False" => return Some(json!(false)), _ => {} }
    let n = if decimal_comma_ok && t.matches(',').count() == 1 && !t.contains('.') { t.replace(',', ".") } else { t.to_string() };
    if let Ok(x) = n.parse::<i64>() { return Some(json!(x)); }
    if let Ok(x) = n.parse::<f64>() { if x.is_finite() { return Some(json!(x)); } }
    Some(Value::String(t.to_string()))
}

#[derive(Debug, Clone)]
pub struct ImportOptions {
    pub format: Option<String>,
    pub kind: Option<String>,
    pub mapping: BTreeMap<String, String>,
    pub on_duplicate: String,
    pub dry_run: bool,
    pub restore: bool,
    pub source: String,
}
impl Default for ImportOptions {
    fn default() -> Self { ImportOptions { format: None, kind: None, mapping: BTreeMap::new(), on_duplicate: "skip".into(), dry_run: false, restore: false, source: "imported".into() } }
}
impl ImportOptions {
    pub fn from_params(p: &Value) -> Result<Self> {
        let mut o = ImportOptions::default();
        let bad = |m: &str| e("INVALID_ARGUMENT", m.to_string());
        o.format = p.get("format").and_then(Value::as_str).map(str::to_string);
        o.kind = p.get("kind").and_then(Value::as_str).map(str::to_string);
        if let Some(m) = p.get("mapping") {
            for (k, v) in m.as_object().ok_or_else(|| bad("mapping must be an object {header: field path}"))? { o.mapping.insert(k.clone(), v.as_str().ok_or_else(|| bad("mapping values must be strings"))?.to_string()); }
        }
        if let Some(d) = p.get("on_duplicate").and_then(Value::as_str) { o.on_duplicate = d.into(); }
        if !["skip", "new_revision", "keep_both", "fail"].contains(&o.on_duplicate.as_str()) { return Err(bad("on_duplicate must be skip, new_revision, keep_both or fail")); }
        o.dry_run = p.get("dry_run").and_then(Value::as_bool).unwrap_or(false);
        o.restore = p.get("mode").and_then(Value::as_str) == Some("restore");
        if let Some(s) = p.get("source_kind").and_then(Value::as_str) { o.source = s.into(); }
        Ok(o)
    }
}

fn slug(s: &str) -> String { s.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).collect::<String>().split('-').filter(|x| !x.is_empty()).collect::<Vec<_>>().join("-") }

/// Candidate records parsed from a file: `(row number, kind, record)`, plus per-row errors and mapping info.
struct Parsed { candidates: Vec<(usize, String, Value)>, errors: Vec<Value>, mapping: BTreeMap<String, String>, unmapped: Vec<String>, rows: usize }

fn from_csv(text: &str, o: &ImportOptions) -> Result<Parsed> {
    let first = text.lines().next().unwrap_or("");
    let delim = [';', '\t', ','].into_iter().max_by_key(|d| first.matches(*d).count()).unwrap_or(',');
    let table = parse_csv(text.trim_start_matches('\u{feff}'), delim);
    let (header, body) = table.split_first().ok_or_else(|| e("PARSE", "the CSV file is empty"))?;
    let mut mapping = BTreeMap::new();
    let mut unmapped = vec![];
    let mut targets: Vec<Option<String>> = vec![];
    for h in header {
        let path = o.mapping.get(h).cloned().or_else(|| {
            let n = norm_header(h);
            let n = ALIASES.iter().find(|(a, _)| *a == n).map_or(n, |(_, t)| t.to_string());
            (!n.is_empty()).then_some(n)
        });
        match path {
            Some(p) if p == "kind" || p == "id" || p == "version" || p == "manufacturer" || p == "model" || p.contains('.') || known_field(&p) => { mapping.insert(h.clone(), p.clone()); targets.push(Some(p)); }
            _ => { unmapped.push(h.clone()); targets.push(None); }
        }
    }
    let mut candidates = vec![];
    let mut errors = vec![];
    for (n, row) in body.iter().enumerate() {
        let line = n + 2;
        let mut rec = json!({});
        let mut kind = o.kind.clone();
        let mut version = None;
        for (cell, t) in row.iter().zip(&targets) {
            let Some(path) = t else { continue };
            if path == "kind" { if !cell.trim().is_empty() { kind = Some(cell.trim().to_string()); } continue; }
            if path == "version" { if !cell.trim().is_empty() { version = Some(cell.trim().to_string()); } continue; }
            if let Some(v) = cell_value(path, cell, delim != ',') { set_path(&mut rec, path, v); }
        }
        let Some(kind) = kind else { errors.push(json!({"row": line, "message": "no kind: add a kind column or pass kind"})); continue };
        if !is_library_kind(&kind) { errors.push(json!({"row": line, "message": format!("unknown kind '{kind}'")})); continue; }
        if let Some(v) = version { if rec.get("catalog_ref").is_none() && has_unverified(&kind) { set_path(&mut rec, "unverified.version", json!(v)); } }
        if rec["id"].as_str().is_none_or(str::is_empty) {
            let id = slug(&format!("{kind} {} {} {}", rec["manufacturer"].as_str().unwrap_or(""), rec["model"].as_str().unwrap_or(""), record_version(&rec)));
            if rec["model"].as_str().is_none_or(str::is_empty) { errors.push(json!({"row": line, "message": "model is required"})); continue; }
            rec["id"] = json!(id);
        }
        if rec["manufacturer"].is_null() { rec["manufacturer"] = json!(""); }
        if kind == "module" && rec["technology"].is_null() { rec["technology"] = json!("unknown"); }
        candidates.push((line, kind, rec));
    }
    Ok(Parsed { candidates, errors, mapping, unmapped, rows: body.len() })
}

fn has_unverified(kind: &str) -> bool { matches!(kind, "module" | "inverter" | "battery") }

/// Field names accepted as plain (undotted) headers: the top-level fields of every equipment kind.
fn known_field(p: &str) -> bool {
    use std::sync::OnceLock;
    static FIELDS: OnceLock<BTreeSet<String>> = OnceLock::new();
    FIELDS.get_or_init(|| {
        use solarcraft_model::equipment::{BatteryInverterSpec, BatterySpec, InverterSpec, Library};
        let lib = Library::generic();
        let samples = [serde_json::to_value(&lib.modules[0]), serde_json::to_value(InverterSpec::generic(5.0)), serde_json::to_value(BatterySpec::generic_lfp(10.0)), serde_json::to_value(BatteryInverterSpec::generic(5.0))];
        let mut set: BTreeSet<String> = samples.into_iter().flatten().filter_map(|v| v.as_object().map(|m| m.keys().cloned().collect::<Vec<_>>())).flatten().collect();
        set.extend(["unverified", "phases", "rated_va", "max_va", "voltage_v", "fuel_unit", "fuel_curve"].map(String::from));
        set.extend(crate::categories::field_names().map(String::from));
        set.insert("provenance".into());
        set
    }).contains(p)
}

fn from_json(v: &Value, o: &ImportOptions) -> Result<Parsed> {
    let arr = v.get("items").unwrap_or(v).as_array().ok_or_else(|| e("PARSE", "expected an array of {kind, record} or a solarcraft-library file"))?;
    let (mut candidates, mut errors) = (vec![], vec![]);
    for (n, x) in arr.iter().enumerate() {
        let kind = x.get("kind").and_then(Value::as_str).or(o.kind.as_deref());
        match (kind, x.get("record")) {
            (Some(k), Some(r)) if is_library_kind(k) => candidates.push((n + 1, k.to_string(), r.clone())),
            _ => errors.push(json!({"row": n + 1, "message": "item needs a valid kind and a record"})),
        }
    }
    Ok(Parsed { candidates, errors, mapping: BTreeMap::new(), unmapped: vec![], rows: arr.len() })
}

/// Import a JSON or CSV file into the library.
pub fn import(lib: &Path, source: &Path, o: &ImportOptions) -> Result<Value> {
    let bytes = std::fs::read(source).map_err(|x| e("FILE_READ", format!("{}: {x}", source.display())))?;
    let (text, _) = crate::equipment_import::decode_text(&bytes);
    let fmt = o.format.clone().unwrap_or_else(|| match source.extension().and_then(|x| x.to_str()).map(str::to_ascii_lowercase).as_deref() { Some("csv" | "tsv" | "txt") => "csv".into(), _ => "json".into() });
    if o.restore { return restore(lib, &text, o); }
    let parsed = match fmt.as_str() {
        "csv" => from_csv(&text, o)?,
        "json" => from_json(&serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|x| e("PARSE", x))?, o)?,
        other => return Err(e("INVALID_ARGUMENT", format!("format must be json or csv, not '{other}'"))),
    };
    let Parsed { candidates, mut errors, mapping, unmapped, rows } = parsed;
    let existing: BTreeMap<(String, String, String, String), (String, String)> = rows_latest(lib)?;
    let mut seen: BTreeMap<(String, String, String, String), usize> = BTreeMap::new();
    let (mut to_write, mut dups): (Vec<(String, Value)>, Vec<Value>) = (vec![], vec![]);
    let mut ids: BTreeSet<(String, String)> = existing.values().map(|(k, i)| (k.clone(), i.clone())).collect();
    for (row, kind, rec) in candidates {
        let mut canon = match canonical_equipment_opts(&kind, &rec, false) { Ok(c) => c, Err(x) => { errors.push(json!({"row": row, "message": x.message})); continue; } };
        let key = dup_key(&kind, &canon);
        let info = |existing_id: &str, why: &str| json!({"row": row, "kind": kind, "manufacturer": canon["manufacturer"], "model": canon["model"], "version": record_version(&canon), "existing_id": existing_id, "matched": why});
        if let Some(first) = seen.get(&key) { dups.push(info(&format!("row {first}"), "earlier row in the file")); continue; }
        seen.insert(key.clone(), row);
        if let Some((_, existing_id)) = existing.get(&key) {
            match o.on_duplicate.as_str() {
                "skip" => { dups.push(info(existing_id, "library")); continue; }
                "fail" => return Err(e("DUPLICATE", format!("row {row}: {} {} (version '{}') is already in the library as {existing_id}", canon["manufacturer"].as_str().unwrap_or(""), canon["model"].as_str().unwrap_or(""), record_version(&canon)))),
                "new_revision" => { canon["id"] = json!(existing_id); }
                _ => {}
            }
        }
        if !(o.on_duplicate == "new_revision" && existing.contains_key(&key)) {
            // A fresh id when the id is taken by a different product.
            let base = canon["id"].as_str().unwrap_or("").to_string();
            let mut id = base.clone();
            let mut k = 2;
            while ids.contains(&(kind.clone(), id.clone())) { id = format!("{base}-{k}"); k += 1; }
            canon["id"] = json!(id);
            ids.insert((kind.clone(), id));
        }
        to_write.push((kind, canon));
    }
    let imported = to_write.len();
    if !o.dry_run && imported > 0 { userlib::put_many(lib, &to_write, &o.source)?; }
    Ok(json!({"format": fmt, "rows": rows, "imported": imported, "skipped_duplicates": dups, "errors": errors, "mapping": mapping, "unmapped_columns": unmapped, "dry_run": o.dry_run,
        "ids": to_write.iter().map(|(k, r)| json!({"kind": k, "id": r["id"]})).collect::<Vec<_>>()}))
}

type DupKey = (String, String, String, String);

fn rows_latest(lib: &Path) -> Result<BTreeMap<DupKey, (String, String)>> {
    Ok(rows(lib, None, None, false)?.into_iter().map(|r| (dup_key(&r.kind, &r.record), (r.kind, r.id))).collect())
}

/// Put exported rows back with their revision numbers (existing revisions are kept).
fn restore(lib: &Path, text: &str, o: &ImportOptions) -> Result<Value> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|x| e("PARSE", x))?;
    if v["schema"].as_str() != Some(SCHEMA) { return Err(e("PARSE", format!("not a {SCHEMA} backup"))); }
    let items = v["items"].as_array().ok_or_else(|| e("PARSE", "backup has no items"))?;
    let mut c = userlib::conn(lib)?;
    let tx = c.transaction().map_err(|x| e("LIBRARY", x))?;
    let (mut written, mut present) = (0, 0);
    for it in items {
        let (Some(kind), Some(id), Some(rev)) = (it["kind"].as_str(), it["id"].as_str(), it["rev"].as_i64()) else { return Err(e("PARSE", "backup item without kind, id and rev")); };
        if !is_library_kind(kind) { return Err(e("PARSE", format!("unknown kind '{kind}'"))); }
        if o.dry_run { continue; }
        let n = tx.execute("INSERT OR IGNORE INTO item(kind,id,rev,body,source,updated_unix,deleted) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![kind, id, rev, it["record"].to_string(), it["source"].as_str().unwrap_or("imported"), it["updated_unix"].as_i64().unwrap_or_else(now), i64::from(it["deleted"].as_bool().unwrap_or(false))]).map_err(|x| e("LIBRARY", x))?;
        if n == 1 { written += 1; } else { present += 1; }
    }
    tx.commit().map_err(|x| e("LIBRARY", x))?;
    Ok(json!({"mode": "restore", "revisions_in_file": items.len(), "restored": written, "already_present": present, "dry_run": o.dry_run}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> std::path::PathBuf { let d = std::env::temp_dir().join(format!("sc-libx-{tag}-{}", std::process::id())); let _ = std::fs::remove_dir_all(&d); std::fs::create_dir_all(&d).unwrap(); d }

    fn module(id: &str, model: &str, voc: f64) -> Value {
        json!({"id": id, "manufacturer": "Nordlicht Solar GmbH", "model": model, "provenance": "user", "technology": "mono-c-Si", "cells_in_series": 72, "length_m": 1.76, "width_m": 1.13,
            "v_oc": voc, "i_sc": 11.6, "v_mp": 41.4, "i_mp": 10.87, "alpha_sc": 0.0058, "beta_voc": -0.134, "gamma_pmp": -0.35, "unverified": {"version": "A", "note": "x, \"quoted\""}})
    }
    fn inverter(id: &str) -> Value {
        json!({"id": id, "manufacturer": "Nordlicht Solar GmbH", "model": "NL-INV-5K", "pac_max_w": 5000, "eta_nominal": 0.97, "mppt_v_min": 120, "mppt_v_max": 500, "v_dc_max": 600, "mppt_count": 2, "i_max_per_mppt": 26, "night_w": 2,
            "efficiency_curve": [[0.1, 0.94], [0.5, 0.972], [1.0, 0.967]]})
    }

    #[test]
    fn json_backup_round_trip_is_lossless_including_revisions_and_deletions() {
        let d = tmp("json");
        let a = d.join("a.sqlite");
        userlib::put(&a, "module", &module("m1", "NL-450", 49.6), "user").unwrap();
        userlib::put(&a, "module", &module("m1", "NL-450", 49.7), "user").unwrap();
        userlib::put(&a, "module", &module("m2", "NL-460", 50.0), "imported").unwrap();
        userlib::put(&a, "inverter", &inverter("i1"), "user").unwrap();
        userlib::delete(&a, "module", "m2").unwrap();
        let out = d.join("backup.json");
        let r = export(&a, &out, "json", None, None, true).unwrap();
        assert_eq!(r["records"], 5);
        let b = d.join("b.sqlite");
        let r = import(&b, &out, &ImportOptions { restore: true, ..Default::default() }).unwrap();
        assert_eq!(r["restored"], 5);
        for (k, id) in [("module", "m1"), ("module", "m2"), ("inverter", "i1")] {
            let (ha, hb) = (userlib::history(&a, k, id).unwrap(), userlib::history(&b, k, id).unwrap());
            assert_eq!(ha.len(), hb.len());
            for (x, y) in ha.iter().zip(&hb) { assert_eq!((x.rev, &x.source, x.updated_unix, &x.record), (y.rev, &y.source, y.updated_unix, &y.record)); }
        }
        let live = |l: &Path| userlib::list(l, None, None).unwrap().into_iter().map(|i| (i.kind, i.id, i.rev)).collect::<BTreeSet<_>>();
        assert_eq!(live(&a), live(&b), "deleted records stay deleted");
        // Restoring again changes nothing.
        let again = import(&b, &out, &ImportOptions { restore: true, ..Default::default() }).unwrap();
        assert_eq!(again["restored"], 0);
        // A selection exports only those records.
        let sel = export(&a, &d.join("sel.json"), "json", None, Some(&[("inverter".into(), "i1".into())]), false).unwrap();
        assert_eq!(sel["records"], 1);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn csv_round_trip_reproduces_records() {
        let d = tmp("csv");
        let a = d.join("a.sqlite");
        userlib::put(&a, "module", &module("m1", "NL-450", 49.6), "user").unwrap();
        userlib::put(&a, "module", &module("m2", "NL-460, \"Pro\"", 50.0), "user").unwrap();
        userlib::put(&a, "inverter", &inverter("i1"), "user").unwrap();
        assert_eq!(export(&a, &d.join("all.csv"), "csv", None, None, false).unwrap_err().code, "INVALID_ARGUMENT", "mixed kinds");
        let out = d.join("m.csv");
        export(&a, &out, "csv", Some("module"), None, false).unwrap();
        let b = d.join("b.sqlite");
        let r = import(&b, &out, &ImportOptions::default()).unwrap();
        assert_eq!(r["imported"], 2, "{r}");
        for id in ["m1", "m2"] {
            assert_eq!(userlib::get(&a, "module", id).unwrap().record, userlib::get(&b, "module", id).unwrap().record, "{id}");
        }
        let ci = d.join("i.csv");
        export(&a, &ci, "csv", Some("inverter"), None, false).unwrap();
        import(&b, &ci, &ImportOptions::default()).unwrap();
        assert_eq!(userlib::get(&a, "inverter", "i1").unwrap().record, userlib::get(&b, "inverter", "i1").unwrap().record);
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn csv_header_mapping_decimal_commas_and_duplicate_detection() {
        let d = tmp("map");
        let lib = d.join("l.sqlite");
        userlib::put(&lib, "module", &module("m1", "NL-450", 49.6), "user").unwrap();
        // Semicolon CSV with decimal commas, vendor-style headers, a duplicate of m1 (same maker+model+version) and a new version of it.
        let csv = "Make;Model;Version;Voc [V];Isc (A);Vmp;Imp;Cells;Length;Width;alpha_sc;beta_voc;gamma_pmp;Colour\n\
            nordlicht solar gmbh;nl-450;A;49,6;11,6;41,4;10,87;72;1,76;1,13;0,0058;-0,134;-0,35;black\n\
            Nordlicht Solar GmbH;NL-450;B;49,8;11,6;41,4;10,87;72;1,76;1,13;0,0058;-0,134;-0,35;black\n\
            Nordlicht Solar GmbH;NL-470;A;51,0;11,8;42,4;11,09;72;1,76;1,13;0,0058;-0,134;-0,35;white\n\
            Nordlicht Solar GmbH;NL-470;A;51,0;11,8;42,4;11,09;72;1,76;1,13;0,0058;-0,134;-0,35;white\n\
            Nordlicht Solar GmbH;;A;1;1;1;1;1;1;1;1;1;1;x\n";
        let f = d.join("v.csv");
        std::fs::write(&f, csv).unwrap();
        let o = ImportOptions { kind: Some("module".into()), ..Default::default() };
        let dry = import(&lib, &f, &ImportOptions { dry_run: true, ..o.clone() }).unwrap();
        assert_eq!(dry["imported"], 2);
        assert_eq!(userlib::count(&lib).unwrap(), vec![("module".to_string(), 1)], "dry run writes nothing");
        let r = import(&lib, &f, &o).unwrap();
        assert_eq!(r["imported"], 2, "{r}");
        assert_eq!(r["skipped_duplicates"].as_array().unwrap().len(), 2, "{r}");
        assert_eq!(r["skipped_duplicates"][0]["existing_id"], "m1");
        assert_eq!(r["errors"].as_array().unwrap().len(), 1, "model is required: {r}");
        assert_eq!(r["unmapped_columns"], json!(["Colour"]));
        assert_eq!(r["mapping"]["Voc [V]"], "v_oc");
        let b = userlib::list(&lib, Some("module"), Some("NL-450")).unwrap();
        assert_eq!(b.len(), 2, "version B is a different product");
        let imported = b.iter().find(|i| i.id != "m1").unwrap();
        assert!((imported.record["v_oc"].as_f64().unwrap() - 49.8).abs() < 1e-12);
        assert!((imported.record["length_m"].as_f64().unwrap() - 1.76).abs() < 1e-12);
        assert_eq!(record_version(&imported.record), "B");
        // fail and new_revision policies.
        assert_eq!(import(&lib, &f, &ImportOptions { on_duplicate: "fail".into(), ..o.clone() }).unwrap_err().code, "DUPLICATE");
        let r = import(&lib, &f, &ImportOptions { on_duplicate: "new_revision".into(), ..o.clone() }).unwrap();
        assert_eq!(r["imported"], 3, "{r}");
        assert_eq!(userlib::history(&lib, "module", "m1").unwrap().len(), 2);
        // Explicit mapping for an unknown header.
        let g = d.join("g.csv");
        std::fs::write(&g, "Hersteller,Typ,Leerlaufspannung\nZeta,Z-1,50\n").unwrap();
        let r = import(&lib, &g, &ImportOptions { kind: Some("module".into()), mapping: [("Hersteller".to_string(), "manufacturer".to_string()), ("Typ".to_string(), "model".to_string()), ("Leerlaufspannung".to_string(), "v_oc".to_string())].into(), ..Default::default() }).unwrap();
        assert_eq!(r["mapping"]["Leerlaufspannung"], "v_oc");
        assert_eq!(r["errors"].as_array().unwrap().len(), 1, "missing electrical data is reported per row: {r}");
        std::fs::remove_dir_all(&d).ok();
    }

    #[test]
    fn csv_parser_handles_quotes_and_newlines() {
        let t = parse_csv("a,b\r\n\"x,1\",\"he said \"\"hi\"\"\nline2\"\r\n\r\n", ',');
        assert_eq!(t, vec![vec!["a".to_string(), "b".into()], vec!["x,1".into(), "he said \"hi\"\nline2".into()]]);
    }
}
