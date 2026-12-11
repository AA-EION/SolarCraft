// SPDX-License-Identifier: GPL-3.0-or-later
//! Three-way merge of shared-library records (CAT-003).
//!
//! When a record is pulled from a shared or folder library (`shared_library_pull`) or published to
//! the shared library, the personal library stores that version as the record's **base** (table
//! `merge_base`, with the shared revision and time). Later, `merge` compares three versions of
//! the record:
//!
//! * **base**: what both sides started from,
//! * **mine**: the latest personal revision,
//! * **theirs**: the newest version in the shared and folder libraries.
//!
//! The merge is by field. Objects are merged key by key, recursively (the path of a field is its
//! JSON pointer, for example `/model_params/a_ref`); arrays and scalars are compared as a whole.
//! A field changed on one side only, or changed to the same value on both, merges automatically.
//! A field changed differently on both sides is a **conflict**; the report lists base, mine and
//! theirs for each. `resolve` takes a choice per conflict (`mine`, `theirs` or an explicit
//! `{"value": ...}`) and saves the merged record to the personal library as a new revision (source
//! `merged`); the shared version becomes the new base, so the next publish is a plain update.
//! Without a stored base (a record that was never pulled) every difference is reported as a
//! conflict (a two-way comparison). Nothing is changed by `merge` unless `apply` is set and there are
//! no conflicts.
use crate::userlib;
use crate::{e, Result};
use rusqlite::{params, OptionalExtension};
use serde_json::{json, Map, Value};
use std::path::{Path, PathBuf};

fn ensure_table(c: &rusqlite::Connection) -> Result<()> {
    c.execute_batch("CREATE TABLE IF NOT EXISTS merge_base (kind TEXT NOT NULL, id TEXT NOT NULL, body TEXT NOT NULL, source_tag TEXT NOT NULL, source_rev INTEGER NOT NULL, source_updated INTEGER NOT NULL, PRIMARY KEY (kind, id));")
        .map_err(|x| e("LIBRARY", x))
}

/// Remember `record` as the common ancestor of the personal and shared copies.
pub fn record_base(personal: &Path, kind: &str, id: &str, record: &Value, tag: &str, rev: i64, updated: i64) -> Result<()> {
    let c = userlib::conn(personal)?;
    ensure_table(&c)?;
    c.execute("INSERT OR REPLACE INTO merge_base(kind,id,body,source_tag,source_rev,source_updated) VALUES(?1,?2,?3,?4,?5,?6)", params![kind, id, record.to_string(), tag, rev, updated])
        .map_err(|x| e("LIBRARY", x))?;
    Ok(())
}

/// The stored base record and where it came from.
pub fn base_of(personal: &Path, kind: &str, id: &str) -> Result<Option<(Value, String, i64)>> {
    let c = userlib::conn(personal)?;
    ensure_table(&c)?;
    let row: Option<(String, String, i64)> = c.query_row("SELECT body, source_tag, source_rev FROM merge_base WHERE kind=?1 AND id=?2", params![kind, id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional().map_err(|x| e("LIBRARY", x))?;
    Ok(row.map(|(b, t, r)| (serde_json::from_str(&b).unwrap_or(Value::Null), t, r)))
}

/// A resolution of one conflict.
#[derive(Debug, Clone, PartialEq)]
pub enum Choice { Mine, Theirs, Value(Value) }

fn pointer(path: &str, key: &str) -> String { format!("{path}/{}", key.replace('~', "~0").replace('/', "~1")) }

/// Merge three optional values; `None` is an absent field. Conflicts are appended to `conflicts`
/// (the returned value then follows `mine`) unless `resolve` supplies a choice.
fn merge_value(path: &str, base: Option<&Value>, mine: Option<&Value>, theirs: Option<&Value>, resolve: &dyn Fn(&str) -> Option<Choice>, auto: &mut Vec<Value>, conflicts: &mut Vec<Value>) -> Option<Value> {
    if mine == theirs { return mine.cloned(); }
    if mine == base { auto.push(json!({"path": path, "from": "theirs", "value": theirs})); return theirs.cloned(); }
    if theirs == base { auto.push(json!({"path": path, "from": "mine", "value": mine})); return mine.cloned(); }
    if let (Some(Value::Object(m)), Some(Value::Object(t))) = (mine, theirs) {
        let empty = Map::new();
        let b = match base { Some(Value::Object(b)) => b, _ => &empty };
        let mut out = Map::new();
        let keys: std::collections::BTreeSet<&String> = m.keys().chain(t.keys()).chain(b.keys()).collect();
        for k in keys {
            if let Some(v) = merge_value(&pointer(path, k), b.get(k), m.get(k), t.get(k), resolve, auto, conflicts) { out.insert(k.clone(), v); }
        }
        return Some(Value::Object(out));
    }
    match resolve(path) {
        Some(Choice::Mine) => mine.cloned(),
        Some(Choice::Theirs) => theirs.cloned(),
        Some(Choice::Value(v)) => Some(v),
        None => { conflicts.push(json!({"path": path, "base": base, "mine": mine, "theirs": theirs})); mine.cloned() }
    }
}

/// Three-way merge of whole records. Returns the merged record, the automatically merged fields and the open conflicts.
pub fn merge_records(base: Option<&Value>, mine: &Value, theirs: &Value, resolve: &dyn Fn(&str) -> Option<Choice>) -> (Value, Vec<Value>, Vec<Value>) {
    let (mut auto, mut conflicts) = (vec![], vec![]);
    let merged = merge_value("", base, Some(mine), Some(theirs), resolve, &mut auto, &mut conflicts).unwrap_or(Value::Null);
    (merged, auto, conflicts)
}

/// The newest version of `kind`/`id` among `libs` (tag, library file), latest `updated_unix` first.
fn newest_theirs(libs: &[(String, PathBuf)], kind: &str, id: &str) -> Result<Option<(String, userlib::Item)>> {
    let mut best: Option<(String, userlib::Item)> = None;
    for (tag, path) in libs {
        if let Some(it) = crate::shared_library::list_readonly(path, Some(kind), Some(id), 10_000)?.into_iter().find(|x| x.id == id) {
            if best.as_ref().is_none_or(|b| it.updated_unix > b.1.updated_unix) { best = Some((tag.clone(), it)); }
        }
    }
    Ok(best)
}

fn parse_choices(choices: &Value) -> Result<std::collections::BTreeMap<String, Choice>> {
    let mut out = std::collections::BTreeMap::new();
    for (path, c) in choices.as_object().into_iter().flatten() {
        let choice = match c {
            Value::String(s) if s == "mine" => Choice::Mine,
            Value::String(s) if s == "theirs" => Choice::Theirs,
            Value::Object(o) if o.contains_key("value") => Choice::Value(o["value"].clone()),
            _ => return Err(e("INVALID_ARGUMENT", format!("choice for '{path}' must be \"mine\", \"theirs\" or {{\"value\": ...}}"))),
        };
        out.insert(path.clone(), choice);
    }
    Ok(out)
}

/// Compare and merge `kind`/`id` against the shared and folder libraries `libs`.
///
/// `choices` maps a conflict path to a resolution; with `apply` and no open conflict the merged
/// record is saved to the personal library (a new revision, source `merged`) and the shared version
/// becomes the base. `state` is `up_to_date`, `fast_forward` (only theirs changed; applying takes
/// their version), `local_only` (only mine changed), `merged` (both changed without conflict),
/// `conflicts`, or `no_shared_copy`.
pub fn merge(personal: &Path, libs: &[(String, PathBuf)], kind: &str, id: &str, choices: &Value, apply: bool) -> Result<Value> {
    let mine = userlib::get(personal, kind, id)?;
    let Some((tag, theirs)) = newest_theirs(libs, kind, id)? else { return Ok(json!({"state": "no_shared_copy", "kind": kind, "id": id, "conflicts": [], "auto_merged": []})); };
    let base = base_of(personal, kind, id)?;
    let picks = parse_choices(choices)?;
    let resolver = |p: &str| picks.get(p).cloned();
    // Fitted model parameters are computed from the datasheet fields: they are left out of the merge
    // and refitted when the merged module is saved.
    let strip = |v: &Value| { let mut v = v.clone(); if kind == "module" { if let Some(o) = v.as_object_mut() { o.remove("model_params"); } } v };
    let (base_rec, mine_rec, theirs_rec) = (base.as_ref().map(|b| strip(&b.0)), strip(&mine.record), strip(&theirs.record));
    let (mut merged, auto, conflicts) = merge_records(base_rec.as_ref(), &mine_rec, &theirs_rec, &resolver);
    if kind == "module" { if let Some(o) = merged.as_object_mut() { o.insert("model_params".into(), Value::Null); } }
    let state = if mine_rec == theirs_rec { "up_to_date" }
        else if !conflicts.is_empty() { "conflicts" }
        else if base_rec.as_ref() == Some(&mine_rec) { "fast_forward" }
        else if base_rec.as_ref() == Some(&theirs_rec) { "local_only" }
        else { "merged" };
    let mut saved = Value::Null;
    if apply {
        if !conflicts.is_empty() { return Err(e("CONFLICT", format!("{} conflicting field(s) need a choice: {}", conflicts.len(), conflicts.iter().filter_map(|c| c["path"].as_str()).collect::<Vec<_>>().join(", ")))); }
        if state != "up_to_date" && state != "local_only" {
            let it = userlib::put(personal, kind, &merged, "merged")?;
            saved = json!({"rev": it.rev});
        }
        record_base(personal, kind, id, &theirs.record, &tag, theirs.rev, theirs.updated_unix)?;
    }
    Ok(json!({"state": state, "kind": kind, "id": id, "has_base": base.is_some(), "base_from": base.as_ref().map(|b| json!({"library": b.1, "rev": b.2})),
        "theirs_from": {"library": tag, "rev": theirs.rev}, "mine_rev": mine.rev, "auto_merged": auto, "conflicts": conflicts, "merged": merged, "applied": apply && conflicts.is_empty(), "saved": saved}))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(model: &str, voc: f64, imp: f64) -> Value {
        json!({"id": "m-a", "manufacturer": "Acme", "model": model, "technology": "mono", "cells_in_series": 60, "length_m": 1.7, "width_m": 1.0,
            "v_oc": voc, "i_sc": 10.0, "v_mp": 31.0, "i_mp": imp, "alpha_sc": 0.0005, "beta_voc": -0.003, "gamma_pmp": -0.0035})
    }

    #[test]
    fn field_level_merge_rules() {
        let base = json!({"a": 1, "b": 2, "c": {"x": 1, "y": 2}, "d": [1, 2]});
        let mine = json!({"a": 5, "b": 2, "c": {"x": 9, "y": 2}, "d": [1, 2, 3]});
        let theirs = json!({"a": 1, "b": 7, "c": {"x": 1, "y": 8}, "d": [1, 2, 4]});
        let (m, auto, conflicts) = merge_records(Some(&base), &mine, &theirs, &|_| None);
        assert_eq!((m["a"].clone(), m["b"].clone(), m["c"]["x"].clone(), m["c"]["y"].clone()), (json!(5), json!(7), json!(9), json!(8)));
        assert_eq!(auto.len(), 4);
        assert_eq!(conflicts.len(), 1, "{conflicts:?}");
        assert_eq!(conflicts[0]["path"], "/d");
        assert_eq!((conflicts[0]["base"].clone(), conflicts[0]["mine"].clone(), conflicts[0]["theirs"].clone()), (json!([1, 2]), json!([1, 2, 3]), json!([1, 2, 4])));
        // Same change on both sides is no conflict; a field removed on one side only is removed.
        let (m, _, c) = merge_records(Some(&json!({"a": 1, "z": 1})), &json!({"a": 2}), &json!({"a": 2, "z": 1}), &|_| None);
        assert!(c.is_empty() && m == json!({"a": 2}), "{m}");
        // No base: every difference conflicts.
        let (_, _, c) = merge_records(None, &json!({"a": 1, "b": 1}), &json!({"a": 2, "b": 1}), &|_| None);
        assert_eq!(c.len(), 1);
    }

    #[test]
    fn two_users_edit_offline_then_merge_resolve_and_publish() {
        let dir = std::env::temp_dir().join(format!("sc-merge3-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (mine_lib, team) = (dir.join("mine.sqlite"), dir.join("team.sqlite"));
        let libs = vec![("shared".to_string(), team.clone())];
        // The team library has the original record; I pull it, which stores the base.
        let first = userlib::put(&team, "module", &module("A 400", 38.0, 9.5), "user").unwrap();
        let pulled = userlib::put(&mine_lib, "module", &first.record, "shared").unwrap();
        record_base(&mine_lib, "module", "m-a", &first.record, "shared", first.rev, first.updated_unix).unwrap();
        assert_eq!(merge(&mine_lib, &libs, "module", "m-a", &json!({}), false).unwrap()["state"], "up_to_date");
        let _ = pulled;
        // I edit the model name offline; a colleague edits Voc in the team library (newer).
        userlib::put(&mine_lib, "module", &module("A 400 (my note)", 38.0, 9.5), "user").unwrap();
        userlib::put(&team, "module", &module("A 400", 38.4, 9.5), "user").unwrap();
        let c = rusqlite::Connection::open(&team).unwrap();
        c.execute("UPDATE item SET updated_unix = updated_unix + 100 WHERE rev = 2", []).unwrap();
        drop(c);
        let r = merge(&mine_lib, &libs, "module", "m-a", &json!({}), false).unwrap();
        assert_eq!(r["state"], "merged", "{r}");
        assert_eq!(r["merged"]["model"], "A 400 (my note)");
        assert_eq!(r["merged"]["v_oc"], 38.4);
        assert!(r["conflicts"].as_array().unwrap().is_empty());
        // Nothing saved yet; applying saves a merged revision and moves the base.
        assert_eq!(userlib::get(&mine_lib, "module", "m-a").unwrap().rev, 2);
        let applied = merge(&mine_lib, &libs, "module", "m-a", &json!({}), true).unwrap();
        assert_eq!(applied["saved"]["rev"], 3);
        assert_eq!(userlib::get(&mine_lib, "module", "m-a").unwrap().record["v_oc"], 38.4);
        assert_eq!(base_of(&mine_lib, "module", "m-a").unwrap().unwrap().0["v_oc"], 38.4);
        // Both edit the same field differently: conflict with both values; apply is refused until resolved.
        userlib::put(&mine_lib, "module", &module("A 400 (my note)", 38.4, 9.8), "user").unwrap();
        userlib::put(&team, "module", &module("A 400", 38.4, 9.2), "user").unwrap();
        let c = rusqlite::Connection::open(&team).unwrap();
        c.execute("UPDATE item SET updated_unix = updated_unix + 200 WHERE rev = 3", []).unwrap();
        drop(c);
        let r = merge(&mine_lib, &libs, "module", "m-a", &json!({}), false).unwrap();
        assert_eq!(r["state"], "conflicts", "{r}");
        let conflict = &r["conflicts"][0];
        assert_eq!((conflict["path"].clone(), conflict["mine"].clone(), conflict["theirs"].clone(), conflict["base"].clone()), (json!("/i_mp"), json!(9.8), json!(9.2), json!(9.5)));
        assert_eq!(merge(&mine_lib, &libs, "module", "m-a", &json!({}), true).unwrap_err().code, "CONFLICT");
        assert!(merge(&mine_lib, &libs, "module", "m-a", &json!({"/i_mp": "sideways"}), true).is_err());
        let done = merge(&mine_lib, &libs, "module", "m-a", &json!({"/i_mp": {"value": 9.5}}), true).unwrap();
        assert_eq!(done["applied"], true);
        let now = userlib::get(&mine_lib, "module", "m-a").unwrap();
        assert_eq!((now.record["i_mp"].clone(), now.source.clone()), (json!(9.5), "merged".to_string()));
        assert_eq!(merge(&mine_lib, &libs, "module", "m-a", &json!({}), false).unwrap()["state"], "local_only");
        // A record that exists only locally reports no shared copy.
        userlib::put(&mine_lib, "module", &{ let mut m = module("B", 38.0, 9.5); m["id"] = json!("m-b"); m }, "user").unwrap();
        assert_eq!(merge(&mine_lib, &libs, "module", "m-b", &json!({}), false).unwrap()["state"], "no_shared_copy");
        std::fs::remove_dir_all(&dir).ok();
    }
}
