// SPDX-License-Identifier: GPL-3.0-or-later
//! Catalog operations used by the shells, CLI and MCP: import a catalog backup, search with
//! companies and countries, details with history, pin a resolved revision into a project, and
//! apply catalog tariffs to the project's billing.
use crate::{e, open, save, Result};
use serde_json::{json, Value};
use solarcraft_catalog as cat;
use std::path::{Path, PathBuf};

/// `SOLARCRAFT_CATALOG` or `catalog.sqlite` next to the user library.
pub fn default_catalog() -> PathBuf {
    std::env::var("SOLARCRAFT_CATALOG").map(PathBuf::from).unwrap_or_else(|_| crate::userlib::default_path().with_file_name("catalog.sqlite"))
}

fn ce(m: String) -> crate::AppError { e("CATALOG", m) }

/// Equipment kind in the project library for a catalog family.
pub fn kind_of(family: &str) -> Option<&'static str> {
    match family { "module" => Some("module"), "pvinverter" => Some("inverter"), "batterysystem" => Some("battery"), "batteryinverter" => Some("battery_inverter"), "generator" => Some("generator"), _ => None }
}

pub fn audit(source: &Path) -> Result<Value> { Ok(serde_json::to_value(cat::audit(source).map_err(ce)?).unwrap_or_default()) }
pub fn import(source: &Path, catalog: &Path) -> Result<Value> { Ok(serde_json::to_value(cat::import(source, catalog).map_err(ce)?).unwrap_or_default()) }
pub fn search(catalog: &Path, family: Option<&str>, query: &str, available_only: bool, limit: usize) -> Result<Value> {
    Ok(json!({"hits": cat::search(catalog, family, query, available_only, limit).map_err(ce)?}))
}
pub fn details(catalog: &Path, family: &str, id: &str, version: Option<i64>) -> Result<Value> { cat::details(catalog, family, id, version).map_err(ce) }
pub fn history(catalog: &Path) -> Result<Value> { cat::history(catalog, 50).map_err(ce) }

/// Pin a resolved revision (latest when `version` is None) into the project library.
pub fn pin(catalog: &Path, project: &Path, family: &str, id: &str, version: Option<i64>) -> Result<Value> {
    let kind = kind_of(family).ok_or_else(|| e("INVALID_ARGUMENT", format!("family '{family}' is not equipment; tariffs use catalog_apply_tariff")))?;
    let (mut rec, cref, _) = cat::resolve(catalog, family, id, version).map_err(ce)?;
    rec["catalog_ref"] = serde_json::to_value(&cref).unwrap_or_default();
    let rec = crate::plant_ops::canonical_equipment(kind, &rec)?;
    let (mut s, mut p) = open(project)?;
    crate::plant_ops::insert(&mut p, kind, rec.clone())?;
    solarcraft_model::derive::derive(&mut p);
    save(&mut s, &p, &format!("pin catalog {family} {id} v{}", cref.version))?;
    Ok(json!({"kind": kind, "record": rec, "catalog_ref": cref}))
}

fn tariff_family(f: &str) -> Option<cat::tariff::TariffFamily> {
    match f { "feedintariff" => Some(cat::tariff::TariffFamily::FeedIn), "netmeteringtariff" => Some(cat::tariff::TariffFamily::NetMetering), "demandtariff" => Some(cat::tariff::TariffFamily::Demand), _ => None }
}

/// Apply catalog tariffs to the project: `import` (demand or net-metering family) sets the
/// from-grid side, `export` (feed-in family) the compensation. Tiers use the project's annual
/// consumption and installed kWp.
pub fn apply_tariff(catalog: &Path, project: &Path, import: Option<(&str, &str, Option<i64>)>, export: Option<(&str, &str, Option<i64>)>) -> Result<Value> {
    let (mut s, mut p) = open(project)?;
    let electrical = solarcraft_model::derive::electrical(&p);
    let assigned = solarcraft_model::derive::modules_by_array(&electrical);
    let kwp: f64 = p.arrays.iter().filter_map(|array| {
        let module = p.library.module(&array.module_id.value)?;
        Some(f64::from(*assigned.get(&array.id)?) * module.pmp_stc() / 1000.0)
    }).sum();
    let ctx = cat::tariff::TariffContext { annual_consumption_kwh: p.loads.annual_kwh, installed_kwp: kwp };
    let mut t = p.tariff.clone();
    let mut out = vec![];
    for (side, sel) in [("import", import), ("export", export)] {
        let Some((family, id, ver)) = sel else { continue };
        let fam = tariff_family(family).ok_or_else(|| e("INVALID_ARGUMENT", format!("'{family}' is not a tariff family")))?;
        if (side == "export") != (fam == cat::tariff::TariffFamily::FeedIn) { return Err(e("INVALID_ARGUMENT", format!("{side} side needs a {} tariff", if side == "export" { "feed-in" } else { "demand or net-metering" }))); }
        let d = cat::details(catalog, family, id, ver).map_err(ce)?;
        let cref = solarcraft_model::plant::CatalogRef { family: family.into(), id: id.into(), version: d["version"].as_i64().unwrap_or(0), source_sha256: d["source_sha256"].as_str().unwrap_or("").into(), dataset: d["dataset"].as_str().unwrap_or("").into() };
        let cv = cat::tariff::apply(&mut t, fam, &d["raw"], ctx, cref.clone());
        out.push(json!({"side": side, "catalog_ref": cref, "notes": cv.notes, "not_applied": cv.unsupported}));
    }
    if t.currency.is_empty() || t.currency == "EUR" { t.currency = "source currency (unverified)".into(); }
    p.tariff = t.clone();
    save(&mut s, &p, "apply catalog tariff")?;
    Ok(json!({"tariff": t, "applied": out}))
}

/// Coverage report of the field reference against the importer and the application.
pub fn coverage(tsv: &Path, catalog: Option<&Path>, out: Option<&Path>) -> Result<Value> {
    let rows = cat::coverage::report(tsv, catalog).map_err(ce)?;
    if let Some(o) = out { std::fs::write(o, cat::coverage::to_tsv(&rows)).map_err(|x| e("FILE_WRITE", x))?; }
    let mut by: std::collections::BTreeMap<String, std::collections::BTreeMap<String, usize>> = Default::default();
    for r in &rows { *by.entry(r.source.clone()).or_default().entry(format!("{:?}", r.role)).or_default() += 1; }
    let open: Vec<Value> = rows.iter().filter(|r| !r.open.is_empty() && r.source.starts_with("Online")).map(|r| json!({"dataset": r.dataset, "path": r.path, "role": r.role, "open": r.open})).collect();
    Ok(json!({"entries": rows.len(), "by_source_and_role": by, "open_items": open.len(), "open": open, "written": out.map(|o| o.display().to_string())}))
}

// ---------------------------------------------------------------- equipment updates (CAT-006)

/// Leaf-level differences between two equipment records (objects recurse; arrays and scalars are
/// compared whole). `id` and `catalog_ref` are bookkeeping, not data, and are skipped. Fields
/// computed from the others (the fitted model parameters) are marked `derived`.
pub fn record_diff(old: &Value, new: &Value) -> Vec<Value> {
    fn walk(path: &str, a: &Value, b: &Value, out: &mut Vec<Value>) {
        if let (Value::Object(x), Value::Object(y)) = (a, b) {
            let keys: std::collections::BTreeSet<&String> = x.keys().chain(y.keys()).collect();
            for k in keys {
                if path.is_empty() && (k == "id" || k == "catalog_ref") { continue; }
                walk(&if path.is_empty() { k.clone() } else { format!("{path}.{k}") }, x.get(k).unwrap_or(&Value::Null), y.get(k).unwrap_or(&Value::Null), out);
            }
        } else if a != b {
            out.push(json!({"path": path, "old": a, "new": b, "derived": path.starts_with("model_params")}));
        }
    }
    let mut out = vec![];
    walk("", old, new, &mut out);
    out
}

fn library_records(p: &solarcraft_model::Project) -> Vec<(&'static str, Value)> {
    let l = serde_json::to_value(&p.library).unwrap_or_default();
    [("module", "modules"), ("inverter", "inverters"), ("battery", "batteries"), ("battery_inverter", "battery_inverters"), ("generator", "generators")].into_iter()
        .flat_map(|(kind, key)| l[key].as_array().cloned().unwrap_or_default().into_iter().map(move |r| (kind, r))).collect()
}

/// JSON pointers of every non-library place that names the record `id`.
fn used_by(p: &solarcraft_model::Project, id: &str) -> Vec<String> {
    fn walk(path: &str, v: &Value, id: &str, out: &mut Vec<String>) {
        match v {
            Value::String(s) if s == id => out.push(path.to_string()),
            Value::Array(a) => for (i, x) in a.iter().enumerate() { walk(&format!("{path}/{i}"), x, id, out); },
            Value::Object(m) => for (k, x) in m { walk(&format!("{path}/{k}"), x, id, out); },
            _ => {}
        }
    }
    let mut doc = serde_json::to_value(p).unwrap_or_default();
    if let Some(o) = doc.as_object_mut() { o.remove("library"); o.remove("variants"); }
    let mut out = vec![];
    walk("", &doc, id, &mut out);
    out
}

/// The project id a catalog revision gets: `cat-<id>-v<version>` (as pinning names it).
fn scoped_id(catalog_id: &str, version: i64) -> String { format!("cat-{catalog_id}-v{version}") }

/// The id the updated record takes: records named after their revision move to the new revision's
/// name (references follow); any other id is kept.
fn updated_id(old_id: &str, cref: &solarcraft_model::plant::CatalogRef, new_version: i64) -> String {
    if old_id == scoped_id(&cref.id, cref.version) { scoped_id(&cref.id, new_version) } else { old_id.to_string() }
}

struct Candidate { kind: &'static str, old: Value, cref: solarcraft_model::plant::CatalogRef, latest: i64, new: Value, local_changes: Vec<Value> }

/// Differences between a record and the revision it was pinned from, without catalog provenance text.
fn local_edits(pinned: &Value, current: &Value) -> Vec<Value> {
    record_diff(pinned, current).into_iter().filter(|c| !(c["path"] == "datasheet_ref" && c["new"].as_str().is_some_and(|t| t.starts_with("catalog:")))).collect()
}

fn build_revision(catalog: &Path, kind: &'static str, cref: &solarcraft_model::plant::CatalogRef, version: i64, id: &str) -> Result<Value> {
    let (mut rec, new_ref, _) = cat::resolve(catalog, &cref.family, &cref.id, Some(version)).map_err(ce)?;
    rec["catalog_ref"] = serde_json::to_value(&new_ref).unwrap_or_default();
    rec["id"] = json!(id);
    crate::plant_ops::canonical_equipment(kind, &rec)
}

fn candidate(catalog: &Path, kind: &'static str, old: Value) -> Result<Option<Candidate>> {
    let Some(cref) = old.get("catalog_ref").filter(|c| !c.is_null()).and_then(|c| serde_json::from_value::<solarcraft_model::plant::CatalogRef>(c.clone()).ok()) else { return Ok(None) };
    let latest = cat::details(catalog, &cref.family, &cref.id, None).map_err(ce)?["version"].as_i64().unwrap_or(0);
    if latest <= cref.version { return Ok(None); }
    let old_id = old["id"].as_str().unwrap_or("").to_string();
    let new = build_revision(catalog, kind, &cref, latest, &updated_id(&old_id, &cref, latest))?;
    // Edits made in the project since pinning: the project's record against the revision it was pinned from.
    let local_changes = match build_revision(catalog, kind, &cref, cref.version, &old_id) { Ok(pinned) => local_edits(&pinned, &old), Err(_) => vec![] };
    Ok(Some(Candidate { kind, old, cref, latest, new, local_changes }))
}

/// Records pinned from the catalog whose catalog entry has a newer revision, with the field-by-field
/// difference to that revision. Nothing is changed.
pub fn equipment_updates(catalog: &Path, project: &Path) -> Result<Value> {
    let (_, p) = open(project)?;
    let (mut updates, mut current, mut errors) = (vec![], 0usize, vec![]);
    for (kind, rec) in library_records(&p) {
        if rec.get("catalog_ref").is_none_or(Value::is_null) { continue; }
        let (id, label) = (rec["id"].as_str().unwrap_or("").to_string(), format!("{} {}", rec["manufacturer"].as_str().unwrap_or(""), rec["model"].as_str().unwrap_or("")));
        match candidate(catalog, kind, rec) {
            Ok(None) => current += 1,
            Ok(Some(c)) => {
                let changes = record_diff(&c.old, &c.new);
                updates.push(json!({"kind": c.kind, "id": id, "new_id": c.new["id"], "name": label.trim(), "family": c.cref.family, "catalog_id": c.cref.id, "pinned_version": c.cref.version, "latest_version": c.latest,
                    "changes": changes, "changed_fields": changes.len(), "locally_modified": !c.local_changes.is_empty(), "local_changes": c.local_changes, "used_by": used_by(&p, &id)}));
            }
            Err(x) => errors.push(json!({"kind": kind, "id": id, "code": x.code, "message": x.message})),
        }
    }
    Ok(json!({"updates": updates, "up_to_date": current, "errors": errors}))
}

fn remove_record(p: &mut solarcraft_model::Project, kind: &str, id: &str) {
    let l = &mut p.library;
    match kind {
        "module" => l.modules.retain(|x| x.id != id),
        "inverter" => l.inverters.retain(|x| x.id != id),
        "battery" => l.batteries.retain(|x| x.id != id),
        "battery_inverter" => l.battery_inverters.retain(|x| x.id != id),
        "generator" => l.generators.retain(|x| x.id != id),
        _ => {}
    }
}

/// Replace a pinned record with the newest catalog revision (or `to_version`). A record named after its
/// revision (`cat-<id>-v<n>`) becomes the new revision's record and every reference (arrays, stringing,
/// storage, scene) follows; other ids are kept. Refuses when the record was edited in the project unless
/// `force`. One undoable step named `equipment update …`; stored results no longer match the design afterwards.
pub fn apply_equipment_update(catalog: &Path, project: &Path, kind: &str, id: &str, to_version: Option<i64>, force: bool) -> Result<Value> {
    let kind: &'static str = crate::plant_ops::KINDS.iter().find(|k| **k == kind).copied().ok_or_else(|| e("INVALID_ARGUMENT", format!("unknown equipment kind '{kind}'")))?;
    let (mut s, mut p) = open(project)?;
    let old = library_records(&p).into_iter().find(|(k, r)| *k == kind && r["id"].as_str() == Some(id)).map(|x| x.1)
        .ok_or_else(|| e("NOT_FOUND", format!("{kind} '{id}' is not in the project library")))?;
    let cref: solarcraft_model::plant::CatalogRef = old.get("catalog_ref").filter(|c| !c.is_null()).and_then(|c| serde_json::from_value(c.clone()).ok())
        .ok_or_else(|| e("NOT_FROM_CATALOG", format!("{kind} '{id}' was not pinned from a catalog")))?;
    let latest = cat::details(catalog, &cref.family, &cref.id, None).map_err(ce)?["version"].as_i64().unwrap_or(0);
    let target = to_version.unwrap_or(latest);
    if target == cref.version { return Err(e("UP_TO_DATE", format!("{kind} '{id}' already uses catalog revision {target}"))); }
    let new_id = updated_id(id, &cref, target);
    let new = build_revision(catalog, kind, &cref, target, &new_id)?;
    let local = build_revision(catalog, kind, &cref, cref.version, id).map(|pinned| local_edits(&pinned, &old)).unwrap_or_default();
    if !local.is_empty() && !force {
        return Err(e("LOCAL_EDITS", format!("{kind} '{id}' was edited in this project ({}); pass force=true to replace those edits", local.iter().filter_map(|c| c["path"].as_str()).collect::<Vec<_>>().join(", "))));
    }
    let changes = record_diff(&old, &new);
    let references = if new_id != id { used_by(&p, id) } else { vec![] };
    crate::plant_ops::insert(&mut p, kind, new.clone())?;
    if new_id != id {
        remove_record(&mut p, kind, id);
        let mut doc = serde_json::to_value(&p).map_err(|x| e("PROJECT_SAVE", x))?;
        for ptr in &references { if let Some(t) = doc.pointer_mut(ptr) { *t = json!(new_id); } }
        p = serde_json::from_value(doc).map_err(|x| e("PROJECT_SAVE", format!("updating references: {x}")))?;
    }
    solarcraft_model::derive::derive(&mut p);
    let op = format!("equipment update {kind} {id} v{} -> v{} ({} fields)", cref.version, target, changes.len());
    save(&mut s, &p, &op)?;
    Ok(json!({"kind": kind, "id": id, "new_id": new_id, "from_version": cref.version, "to_version": target, "changes": changes, "repointed": references, "replaced_local_edits": local, "history": op, "results_invalidated": true}))
}

// ---------------------------------------------------------------- update notification (CAT-007)

/// `catalog_notifications`: changelog events of `catalog` newer than the user's cursor (the last
/// event they acknowledged), optionally marked with the pinned records of `project` they concern.
/// With `acknowledge` the cursor moves to the newest event, so the next call reports only later ones.
/// The cursor is per catalog file and lives in the configuration folder.
pub fn notifications(catalog: &Path, project: Option<&Path>, acknowledge: bool) -> Result<Value> {
    notifications_with(catalog, &crate::projects_ops::config_dir().join("catalog_cursor.json"), project, acknowledge)
}

pub(crate) fn notifications_with(catalog: &Path, cursor_file: &Path, project: Option<&Path>, acknowledge: bool) -> Result<Value> {
    let key = catalog.canonicalize().unwrap_or_else(|_| catalog.to_path_buf()).display().to_string();
    let mut doc: Value = std::fs::read_to_string(cursor_file).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_else(|| json!({}));
    let cursor = doc[&key].as_i64().unwrap_or(0);
    if !catalog.is_file() { return Err(e("NOT_FOUND", format!("no catalog at {}", catalog.display()))); }
    let c = rusqlite::Connection::open_with_flags(catalog, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|x| e("CATALOG", x))?;
    let mut st = c.prepare("SELECT event_id, family_code, guid, version, entry_tag, publish_date, name, company_name FROM changelog WHERE event_id > ?1 ORDER BY event_id").map_err(|x| e("CATALOG", x))?;
    let events: Vec<Value> = st.query_map([cursor], |r| Ok(json!({"event_id": r.get::<_, i64>(0)?, "family_code": r.get::<_, Option<i64>>(1)?, "guid": r.get::<_, Option<String>>(2)?,
        "version": r.get::<_, Option<i64>>(3)?, "entry_tag": r.get::<_, Option<i64>>(4)?, "publish_date": r.get::<_, Option<String>>(5)?, "name": r.get::<_, Option<String>>(6)?, "company_name": r.get::<_, Option<String>>(7)?})))
        .map_err(|x| e("CATALOG", x))?.filter_map(|x| x.ok()).collect();
    let latest = events.iter().filter_map(|x| x["event_id"].as_i64()).max().unwrap_or(cursor);
    let mut out = events;
    if let Some(project) = project {
        let p = crate::get_project(project)?;
        let pinned: Vec<(String, i64)> = library_records(&p).into_iter().filter_map(|(_, r)| Some((r["catalog_ref"]["id"].as_str()?.to_string(), r["catalog_ref"]["version"].as_i64()?))).collect();
        for ev in &mut out {
            let hit = pinned.iter().any(|(id, v)| ev["guid"].as_str() == Some(id.as_str()) && ev["version"].as_i64().is_some_and(|n| n > *v));
            ev["affects_project"] = json!(hit);
        }
    }
    let total = out.len();
    let affected = out.iter().filter(|x| x["affects_project"] == json!(true)).count();
    out.truncate(200);
    if acknowledge && latest > cursor {
        doc[&key] = json!(latest);
        if let Some(d) = cursor_file.parent() { let _ = std::fs::create_dir_all(d); }
        std::fs::write(cursor_file, serde_json::to_vec_pretty(&doc).unwrap_or_default()).map_err(|x| e("FILE_WRITE", x))?;
    }
    Ok(json!({"new_events": total, "affects_project": affected, "events": out, "cursor": if acknowledge { latest } else { cursor }, "latest_event_id": latest, "acknowledged": acknowledge}))
}

#[cfg(test)]
mod notification_tests {
    use super::*;

    #[test]
    fn events_after_the_cursor_are_reported_until_acknowledged() {
        let dir = std::env::temp_dir().join(format!("sc-catnote-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cat = dir.join("catalog.sqlite");
        let c = rusqlite::Connection::open(&cat).unwrap();
        c.execute_batch("CREATE TABLE changelog(event_id INTEGER, family_code INTEGER, guid TEXT, version INTEGER, entry_tag INTEGER, publish_date TEXT, name TEXT, company_name TEXT, raw_json TEXT, PRIMARY KEY(event_id));
            INSERT INTO changelog VALUES(1, 1, 'g-a', 2, 1, '2026-01-01', 'Module A', 'Acme', '{}'), (2, 1, 'g-b', 1, 1, '2026-01-02', 'Module B', 'Acme', '{}');").unwrap();
        drop(c);
        let cursor = dir.join("cursor.json");
        let r = notifications_with(&cat, &cursor, None, false).unwrap();
        assert_eq!((r["new_events"].as_u64(), r["latest_event_id"].as_i64()), (Some(2), Some(2)));
        assert_eq!(notifications_with(&cat, &cursor, None, false).unwrap()["new_events"], 2, "looking does not acknowledge");
        assert_eq!(notifications_with(&cat, &cursor, None, true).unwrap()["cursor"], 2);
        assert_eq!(notifications_with(&cat, &cursor, None, false).unwrap()["new_events"], 0);
        rusqlite::Connection::open(&cat).unwrap().execute("INSERT INTO changelog VALUES(3, 1, 'g-a', 3, 2, '2026-02-01', 'Module A', 'Acme', '{}')", []).unwrap();
        let r = notifications_with(&cat, &cursor, None, false).unwrap();
        assert_eq!((r["new_events"].as_u64(), r["events"][0]["guid"].as_str()), (Some(1), Some("g-a")));
        assert_eq!(notifications_with(&dir.join("nope.sqlite"), &cursor, None, false).unwrap_err().code, "NOT_FOUND");
        std::fs::remove_dir_all(&dir).ok();
    }
}
