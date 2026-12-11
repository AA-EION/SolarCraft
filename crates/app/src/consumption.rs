// SPDX-License-Identifier: GPL-3.0-or-later
//! Consumption database (STO-015): a local library of load profiles outside any project.
//!
//! * **User profiles** are imported from CSV (one value per line, or `timestamp,value`; kW or kWh;
//!   a full non-leap year at 60, 30, 15, 5 or 1-minute intervals, the same rules as `import_load`)
//!   together with metadata: name, description, category, country, tags. They live in a SQLite file
//!   (`consumption.sqlite` next to the equipment library, or the `profiles` path of a call) as kWh per
//!   interval with a SHA-256 of the values.
//! * **Built-in synthetic profiles** (residential, office, retail, flat) are listed by the same calls
//!   with ids `builtin:<name>` and apply as the parametric shapes the engine already has.
//! * **Exchange.** `export` writes a CSV whose `#` header lines carry the metadata and whose rows are
//!   the kWh values in shortest round-trip form; `import` reads those header lines back, so a profile
//!   survives export and import with identical values and metadata. Explicit parameters override
//!   header lines.
//! * **Monthly totals.** `monthly` scales a profile shape (a built-in shape or a stored profile) so that
//!   every calendar month adds up to the entered kWh, keeping the shape within each month, and stores
//!   the result as a new user profile that `apply` then uses like any other.
//! * `apply` puts a profile into a project as its base load, an island's load or a consumer's load.
//!   Applying changes the project (one undoable edit) and nothing else.
use crate::{e, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use solarcraft_model::plant::{LoadProfile, SyntheticProfile};
use std::path::{Path, PathBuf};

pub const SCHEMA: &str = "solarcraft-consumption/1";
pub const CATEGORIES: [&str; 6] = ["residential", "commercial", "industrial", "agriculture", "public", "other"];

/// `consumption.sqlite` next to the user library.
pub fn default_path() -> PathBuf { crate::userlib::default_path().with_file_name("consumption.sqlite") }

fn now() -> i64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) }
fn ce(x: impl std::fmt::Display) -> crate::AppError { e("CONSUMPTION", x) }

fn conn(db: &Path) -> Result<Connection> {
    if let Some(d) = db.parent().filter(|d| !d.as_os_str().is_empty()) { std::fs::create_dir_all(d).map_err(ce)?; }
    let c = Connection::open(db).map_err(ce)?;
    c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;
        CREATE TABLE IF NOT EXISTS profile(id TEXT PRIMARY KEY, name TEXT NOT NULL, description TEXT NOT NULL, category TEXT NOT NULL, country TEXT NOT NULL,
            tags TEXT NOT NULL, source TEXT NOT NULL, step_minutes INTEGER NOT NULL, local_year INTEGER, annual_kwh REAL NOT NULL, peak_kw REAL NOT NULL,
            sha256 TEXT NOT NULL, created_unix INTEGER NOT NULL, vals BLOB NOT NULL);").map_err(ce)?;
    Ok(c)
}

fn encode(values: &[f64]) -> Vec<u8> { values.iter().flat_map(|v| v.to_le_bytes()).collect() }
fn decode(b: &[u8]) -> Vec<f64> { b.as_chunks::<8>().0.iter().map(|c| f64::from_le_bytes(*c)).collect() }

fn builtin(profile: SyntheticProfile) -> (&'static str, &'static str, &'static str) {
    match profile {
        SyntheticProfile::Residential => ("residential", "Residential (synthetic)", "Morning and evening peaks, more use at weekends."),
        SyntheticProfile::Office => ("office", "Office (synthetic)", "Weekday working hours."),
        SyntheticProfile::Retail => ("retail", "Retail (synthetic)", "Opening hours Monday to Saturday."),
        SyntheticProfile::Flat => ("flat", "Flat (synthetic)", "Constant load."),
    }
}
const BUILTINS: [SyntheticProfile; 4] = [SyntheticProfile::Residential, SyntheticProfile::Office, SyntheticProfile::Retail, SyntheticProfile::Flat];

fn builtin_by_id(id: &str) -> Option<SyntheticProfile> { BUILTINS.into_iter().find(|p| id.strip_prefix("builtin:") == Some(builtin(*p).0)) }

fn summary(r: &rusqlite::Row) -> rusqlite::Result<Value> {
    let tags: String = r.get(5)?;
    Ok(json!({"id": r.get::<_, String>(0)?, "name": r.get::<_, String>(1)?, "description": r.get::<_, String>(2)?, "category": r.get::<_, String>(3)?, "country": r.get::<_, String>(4)?,
        "tags": serde_json::from_str::<Value>(&tags).unwrap_or(json!([])), "source": r.get::<_, String>(6)?, "step_minutes": r.get::<_, i64>(7)?, "local_year": r.get::<_, Option<i64>>(8)?,
        "annual_kwh": r.get::<_, f64>(9)?, "peak_kw": r.get::<_, f64>(10)?, "sha256": r.get::<_, String>(11)?, "created_unix": r.get::<_, i64>(12)?, "builtin": false}))
}
const COLS: &str = "id,name,description,category,country,tags,source,step_minutes,local_year,annual_kwh,peak_kw,sha256,created_unix";

/// Built-in and user profiles, optionally filtered by `category` and by words of `query` (every word
/// must occur in name, description, category, country or tags).
pub fn list(db: &Path, query: Option<&str>, category: Option<&str>) -> Result<Value> {
    let words: Vec<String> = query.unwrap_or("").split_whitespace().map(str::to_lowercase).collect();
    let hit = |v: &Value| {
        let hay = format!("{} {} {} {} {}", v["name"], v["description"], v["category"], v["country"], v["tags"]).to_lowercase();
        words.iter().all(|w| hay.contains(w)) && category.is_none_or(|c| v["category"].as_str() == Some(c))
    };
    let mut out: Vec<Value> = BUILTINS.iter().map(|p| {
        let (id, name, d) = builtin(*p);
        json!({"id": format!("builtin:{id}"), "name": name, "description": d, "category": if id == "residential" { "residential" } else if id == "flat" { "other" } else { "commercial" }, "country": "", "tags": ["synthetic"],
            "source": "built-in", "builtin": true, "step_minutes": 60, "annual_kwh": Value::Null, "note": "scaled to the annual consumption you give when applying"})
    }).filter(hit).collect();
    if db.is_file() {
        let c = conn(db)?;
        let mut st = c.prepare(&format!("SELECT {COLS} FROM profile ORDER BY created_unix DESC, id")).map_err(ce)?;
        out.extend(st.query_map([], summary).map_err(ce)?.filter_map(|x| x.ok()).filter(hit));
    }
    Ok(json!({"profiles": out, "path": db, "categories": CATEGORIES}))
}

/// Metadata for an import; empty fields fall back to the file's `#` header lines.
#[derive(Debug, Clone, Default)]
pub struct Meta { pub name: Option<String>, pub description: Option<String>, pub category: Option<String>, pub country: Option<String>, pub tags: Option<Vec<String>>, pub unit: Option<String> }

impl Meta {
    pub fn from_params(p: &Value) -> Result<Self> {
        let s = |k: &str| p.get(k).and_then(Value::as_str).map(str::to_string);
        let tags = match p.get("tags") {
            None | Some(Value::Null) => None,
            Some(Value::Array(a)) => Some(a.iter().filter_map(Value::as_str).map(str::to_string).collect()),
            Some(Value::String(t)) => Some(t.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()),
            Some(_) => return Err(e("INVALID_ARGUMENT", "tags must be a list of words")),
        };
        Ok(Meta { name: s("name"), description: s("description"), category: s("category"), country: s("country"), tags, unit: s("unit") })
    }
}

fn header_meta(text: &str) -> std::collections::BTreeMap<String, String> {
    text.trim_start_matches('\u{feff}').lines().take_while(|l| l.trim().is_empty() || l.trim_start().starts_with('#'))
        .filter_map(|l| l.trim_start().trim_start_matches('#').trim().split_once(':').map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))).collect()
}

/// Import a CSV file as a user profile. `utc_offset_h` is the standard-time offset used to check
/// timestamps (default 0). Returns the stored summary.
pub fn import(db: &Path, file: &Path, meta: &Meta, utc_offset_h: f64) -> Result<Value> {
    let text = std::fs::read_to_string(file).map_err(|x| e("FILE_READ", format!("{}: {x}", file.display())))?;
    import_text(db, &text, &file.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default(), meta, utc_offset_h)
}

fn import_text(db: &Path, text: &str, file_name: &str, meta: &Meta, utc_offset_h: f64) -> Result<Value> {
    let head = header_meta(text);
    let get = |explicit: &Option<String>, key: &str| explicit.clone().or_else(|| head.get(key).cloned());
    let unit = get(&meta.unit, "unit").unwrap_or_else(|| "kwh".into());
    let mut series = crate::load_import::parse(text, &unit, utc_offset_h)?;
    if series.local_year.is_none() { series.local_year = head.get("local_year").and_then(|y| y.parse().ok()); }
    let name = get(&meta.name, "name").map(|n| n.trim().to_string()).filter(|n| !n.is_empty())
        .or_else(|| Path::new(file_name).file_stem().map(|s| s.to_string_lossy().to_string())).ok_or_else(|| e("INVALID_ARGUMENT", "a profile needs a name"))?;
    let category = get(&meta.category, "category").unwrap_or_else(|| "other".into()).to_lowercase();
    if !CATEGORIES.contains(&category.as_str()) { return Err(e("INVALID_ARGUMENT", format!("category must be one of {}", CATEGORIES.join(", ")))); }
    let tags: Vec<String> = meta.tags.clone().unwrap_or_else(|| head.get("tags").map(|t| t.split(',').map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()).unwrap_or_default());
    let annual: f64 = series.values.iter().sum();
    let peak = series.values.iter().copied().fold(0.0_f64, f64::max) * 60.0 / f64::from(series.step_minutes);
    let sha = solarcraft_store::sha256_hex(&encode(&series.values));
    let c = conn(db)?;
    // The id is derived from the content and the name, so importing the same file twice is one profile.
    let id = format!("up-{}", &solarcraft_store::sha256_hex(format!("{name}|{sha}").as_bytes())[..12]);
    let existed: Option<i64> = c.query_row("SELECT created_unix FROM profile WHERE id=?1", [&id], |r| r.get(0)).optional().map_err(ce)?;
    c.execute("INSERT OR REPLACE INTO profile(id,name,description,category,country,tags,source,step_minutes,local_year,annual_kwh,peak_kw,sha256,created_unix,vals) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)",
        params![id, name, get(&meta.description, "description").unwrap_or_default(), category, get(&meta.country, "country").unwrap_or_default(), json!(tags).to_string(),
            file_name, series.step_minutes, series.local_year, annual, peak, sha, existed.unwrap_or_else(now), encode(&series.values)]).map_err(ce)?;
    let mut s = c.query_row(&format!("SELECT {COLS} FROM profile WHERE id=?1"), [&id], summary).map_err(ce)?;
    s["replaced"] = json!(existed.is_some());
    Ok(s)
}

fn load(db: &Path, id: &str) -> Result<(Value, Vec<f64>)> {
    if !db.is_file() { return Err(e("NOT_FOUND", format!("no consumption profile '{id}'"))); }
    let c = conn(db)?;
    c.query_row(&format!("SELECT {COLS},vals FROM profile WHERE id=?1"), [id], |r| Ok((summary(r)?, decode(&r.get::<_, Vec<u8>>(13)?))))
        .optional().map_err(ce)?.ok_or_else(|| e("NOT_FOUND", format!("no consumption profile '{id}'")))
}

pub fn get(db: &Path, id: &str) -> Result<Value> {
    if let Some(p) = builtin_by_id(id) { let (i, n, d) = builtin(p); return Ok(json!({"id": id, "name": n, "description": d, "builtin": true, "shape": i})); }
    Ok(load(db, id)?.0)
}

pub fn delete(db: &Path, id: &str) -> Result<Value> {
    if id.starts_with("builtin:") { return Err(e("INVALID_ARGUMENT", "built-in profiles cannot be deleted")); }
    if !db.is_file() { return Err(e("NOT_FOUND", format!("no consumption profile '{id}'"))); }
    let n = conn(db)?.execute("DELETE FROM profile WHERE id=?1", [id]).map_err(ce)?;
    if n == 0 { return Err(e("NOT_FOUND", format!("no consumption profile '{id}'"))); }
    Ok(json!({"deleted": true}))
}

/// Write a profile as CSV with metadata header lines (user profiles only).
pub fn export(db: &Path, id: &str, output: &Path) -> Result<Value> {
    if id.starts_with("builtin:") { return Err(e("INVALID_ARGUMENT", "built-in profiles are shapes without stored values; apply one to a project instead")); }
    let (m, values) = load(db, id)?;
    let mut out = format!("# {SCHEMA}\n# name: {}\n# description: {}\n# category: {}\n# country: {}\n# tags: {}\n# unit: kWh\n# step_minutes: {}\n",
        m["name"].as_str().unwrap_or(""), m["description"].as_str().unwrap_or("").replace('\n', " "), m["category"].as_str().unwrap_or(""), m["country"].as_str().unwrap_or(""),
        m["tags"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", ")).unwrap_or_default(), m["step_minutes"]);
    if let Some(y) = m["local_year"].as_i64() { out.push_str(&format!("# local_year: {y}\n")); }
    for v in &values { out.push_str(&format!("{v}\n")); }
    if let Some(d) = output.parent().filter(|d| !d.as_os_str().is_empty()) { std::fs::create_dir_all(d).map_err(|x| e("FILE_WRITE", x))?; }
    std::fs::write(output, out.as_bytes()).map_err(|x| e("FILE_WRITE", format!("{}: {x}", output.display())))?;
    Ok(json!({"file": output, "values": values.len(), "sha256": m["sha256"]}))
}

/// Days per month of the non-leap reference year.
const MONTH_DAYS: [usize; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];

/// Scale `values` (kWh per interval of `step_minutes`, a full non-leap year) so that every month sums to
/// its entry of `monthly_kwh`. The shape inside a month is kept; a month with a target but no shape energy
/// is an error.
pub fn scale_to_monthly(values: &[f64], step_minutes: u32, monthly_kwh: &[f64]) -> Result<Vec<f64>> {
    if monthly_kwh.len() != 12 || monthly_kwh.iter().any(|v| !v.is_finite() || *v < 0.0) {
        return Err(e("INVALID_ARGUMENT", "monthly_kwh must hold 12 non-negative numbers (January to December)"));
    }
    let per_hour = (60 / step_minutes.max(1)) as usize;
    if values.len() != 8760 * per_hour { return Err(e("INVALID_ARGUMENT", "the profile must cover a full non-leap year")); }
    let mut month_end = [0usize; 12];
    let mut hours = 0;
    for (m, d) in MONTH_DAYS.iter().enumerate() { hours += d * 24; month_end[m] = hours * per_hour; }
    let month_of = |i: usize| month_end.iter().position(|end| i < *end).unwrap_or(11);
    let mut sums = [0.0; 12];
    for (i, v) in values.iter().enumerate() { sums[month_of(i)] += v; }
    for (m, target) in monthly_kwh.iter().enumerate() {
        if *target > 0.0 && sums[m] <= 0.0 { return Err(e("INVALID_ARGUMENT", format!("month {} has no consumption in the shape, so it cannot be scaled to {target} kWh", m + 1))); }
    }
    Ok(values.iter().enumerate().map(|(i, v)| { let m = month_of(i); if sums[m] > 0.0 { v * monthly_kwh[m] / sums[m] } else { 0.0 } }).collect())
}

/// Store a profile shape scaled to 12 monthly totals as a new user profile. `shape` is a built-in id
/// (`builtin:residential`) or the id of a stored profile.
pub fn monthly(db: &Path, shape: &str, monthly_kwh: &[f64], meta: &Meta) -> Result<Value> {
    let (values, step, shape_name, local_year) = if let Some(kind) = builtin_by_id(shape) {
        // Wh per hour of a 1000 kWh year; only the shape matters.
        let hourly = solarcraft_engine::loads::synthetic(kind, 1000.0, 47.0);
        (hourly.iter().map(|w| w / 1000.0).collect::<Vec<_>>(), 60u32, builtin(kind).1.to_string(), None)
    } else {
        let (m, v) = load(db, shape)?;
        (v, m["step_minutes"].as_u64().unwrap_or(60) as u32, m["name"].as_str().unwrap_or(shape).to_string(), m["local_year"].as_i64())
    };
    let scaled = scale_to_monthly(&values, step, monthly_kwh)?;
    let name = meta.name.clone().unwrap_or_else(|| format!("{shape_name} scaled to monthly totals"));
    let mut text = format!("# {SCHEMA}\n# unit: kWh\n# step_minutes: {step}\n");
    if let Some(y) = local_year { text.push_str(&format!("# local_year: {y}\n")); }
    for v in &scaled { text.push_str(&format!("{v}\n")); }
    let mut meta = meta.clone();
    meta.name = Some(name.clone());
    meta.unit = Some("kwh".into());
    if meta.description.is_none() { meta.description = Some(format!("Shape of {shape_name}; monthly totals {}", monthly_kwh.iter().map(|v| format!("{v}")).collect::<Vec<_>>().join(", "))); }
    if meta.tags.is_none() { meta.tags = Some(vec!["monthly-totals".into()]); }
    import_text(db, &text, &format!("{name}.csv"), &meta, 0.0)
}

/// Apply a profile to a project. Built-in shapes set the project's synthetic profile (`annual_kwh`
/// optional, base load only); user profiles store the series as the base load, `island` load or
/// `consumer` load.
pub fn apply(db: &Path, project: &Path, id: &str, annual_kwh: Option<f64>, island: Option<&str>, consumer: Option<&str>) -> Result<Value> {
    if let Some(shape) = builtin_by_id(id) {
        if island.is_some() || consumer.is_some() { return Err(e("INVALID_ARGUMENT", "built-in profiles apply to the project's base load; import a series for islands or consumers")); }
        if let Some(a) = annual_kwh { if !(a.is_finite() && a > 0.0) { return Err(e("INVALID_ARGUMENT", "annual_kwh must be positive")); } }
        let (mut s, mut p) = crate::open(project)?;
        p.loads.profile = LoadProfile::Synthetic { profile: shape };
        if let Some(a) = annual_kwh { p.loads.annual_kwh = a; }
        crate::save(&mut s, &p, &format!("consumption profile {id}"))?;
        return Ok(json!({"applied": id, "annual_kwh": p.loads.annual_kwh, "kind": "synthetic"}));
    }
    let (meta, values) = load(db, id)?;
    let series = crate::load_import::Series { values, step_minutes: meta["step_minutes"].as_u64().unwrap_or(60) as u32, local_year: meta["local_year"].as_i64().map(|y| y as i32), leap: None, dst: None };
    let mut r = crate::plant_ops::apply_series(project, series, meta["name"].as_str().unwrap_or(id), island, consumer)?;
    r["applied"] = json!(id);
    Ok(r)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monthly_totals_scale_the_shape_month_by_month() {
        let dir = std::env::temp_dir().join(format!("sc-consumption-monthly-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let db = dir.join("m.sqlite");
        let totals = [500.0, 450.0, 400.0, 350.0, 300.0, 250.0, 250.0, 260.0, 300.0, 350.0, 420.0, 520.0];
        let s = monthly(&db, "builtin:residential", &totals, &Meta { name: Some("Bills".into()), ..Meta::default() }).unwrap();
        assert!((s["annual_kwh"].as_f64().unwrap() - totals.iter().sum::<f64>()).abs() < 1e-6);
        assert_eq!(s["name"], "Bills");
        let (_, values) = load(&db, s["id"].as_str().unwrap()).unwrap();
        let mut start = 0;
        for (m, days) in MONTH_DAYS.iter().enumerate() {
            let sum: f64 = values[start..start + days * 24].iter().sum();
            assert!((sum - totals[m]).abs() < 1e-6, "month {m}: {sum}");
            start += days * 24;
        }
        // A stored profile works as the shape too, at its own resolution; the shape inside a month is kept.
        let again = monthly(&db, s["id"].as_str().unwrap(), &[100.0; 12], &Meta::default()).unwrap();
        let (_, scaled) = load(&db, again["id"].as_str().unwrap()).unwrap();
        assert!((scaled[0] / values[0] - 100.0 / totals[0]).abs() < 1e-9);
        assert!(monthly(&db, "builtin:flat", &[1.0; 11], &Meta::default()).is_err());
        assert!(scale_to_monthly(&[0.0; 8760], 60, &[1.0; 12]).is_err());
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn csv_round_trip_is_lossless_and_search_finds_metadata() {
        let dir = std::env::temp_dir().join(format!("sc-consumption-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("c.sqlite");
        let src = dir.join("house.csv");
        let values: Vec<f64> = (0..8760).map(|h| 0.1 + ((h * 7919) % 1000) as f64 / 1333.0).collect();
        std::fs::write(&src, values.iter().map(|v| format!("{v}\n")).collect::<String>()).unwrap();
        let meta = Meta { name: Some("Family house".into()), category: Some("residential".into()), country: Some("DE".into()), tags: Some(vec!["metered".into(), "winter-peak".into()]), description: Some("Two adults, two children".into()), ..Default::default() };
        let s = import(&db, &src, &meta, 0.0).unwrap();
        assert_eq!(s["step_minutes"], 60);
        let annual: f64 = values.iter().sum();
        assert!((s["annual_kwh"].as_f64().unwrap() - annual).abs() < 1e-9);
        let id = s["id"].as_str().unwrap().to_string();
        // Importing the same file again replaces rather than duplicates.
        assert_eq!(import(&db, &src, &meta, 0.0).unwrap()["replaced"], true);
        // Export and re-import into a second database: same values and metadata.
        let out = dir.join("export.csv");
        export(&db, &id, &out).unwrap();
        let db2 = dir.join("d.sqlite");
        let s2 = import(&db2, &out, &Meta::default(), 0.0).unwrap();
        assert_eq!(s2["sha256"], s["sha256"], "identical values");
        assert_eq!(s2["id"], s["id"]);
        for k in ["name", "description", "category", "country", "tags", "annual_kwh", "peak_kw", "step_minutes"] { assert_eq!(s2[k], s[k], "{k}"); }
        // List and search: built-ins and user profiles through one call.
        let all = list(&db, None, None).unwrap();
        assert_eq!(all["profiles"].as_array().unwrap().len(), 5);
        assert_eq!(list(&db, Some("winter-peak DE"), None).unwrap()["profiles"].as_array().unwrap().len(), 1);
        assert_eq!(list(&db, Some("synthetic"), Some("commercial")).unwrap()["profiles"].as_array().unwrap().len(), 2);
        assert!(import(&db, &src, &Meta { category: Some("nope".into()), ..Meta::default() }, 0.0).is_err());
        assert_eq!(delete(&db, &id).unwrap()["deleted"], true);
        assert_eq!(delete(&db, &id).unwrap_err().code, "NOT_FOUND");
        std::fs::remove_dir_all(&dir).ok();
    }
}
