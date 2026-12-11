// SPDX-License-Identifier: GPL-3.0-or-later
//! Library folders and the company-shared user library (CAT-003).
//!
//! The options (`ui_settings`) name extra *library folders* and one *shared library* path. A folder
//! holds user-library files (`*.sqlite`, the format of `userlib`); a path to a single `.sqlite` file
//! is accepted too. Teams share one folder (a network drive or a synchronised folder); nothing here
//! needs a server and everything works offline.
//!
//! * Shared and extra libraries are opened **read-only**. Only `shared_publish` writes to the shared
//!   library, and only when the options say `shared_library_writable` (file `library.sqlite` inside
//!   the shared folder).
//! * `merged_list` gives one list over the personal library (tag `local`), the shared library
//!   (`shared`) and the extra folders (`folder:<name>`). Records are matched by kind and id.
//!
//! **Conflict rule.** When the same kind and id exist in several libraries with different content,
//! the newest revision (largest `updated_unix`) is shown; on a tie the order local, shared, folders
//! decides. The entry carries `conflict: true` and `alternatives` with every other differing
//! version, so nothing is hidden. Identical copies are one entry listing all `sources`. Publishing
//! (`shared_publish`) refuses to overwrite a shared record that differs and is newer than the local
//! one (`CONFLICT`) unless `force` is set; `shared_pull` takes the shared version into the personal
//! library as a new revision and remembers it as the base of a later three-way field merge
//! (`library_merge`: `shared_library_merge`, `shared_library_resolve`). Revisions are only ever appended, so a forced publish can be undone by
//! publishing the earlier revision again.
use crate::userlib::{self, Item};
use crate::{e, Result};
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

type Candidate = (usize, String, Item);

/// One library file with the tag shown on its records.
#[derive(Debug, Clone)]
pub struct Lib { pub tag: String, pub path: PathBuf }

/// `*.sqlite` files of a folder, or the file itself.
fn files_of(path: &Path) -> Vec<PathBuf> {
    if path.is_file() { return vec![path.to_path_buf()]; }
    let mut v: Vec<PathBuf> = std::fs::read_dir(path).into_iter().flatten().flatten().map(|d| d.path())
        .filter(|p| p.is_file() && p.extension().and_then(|x| x.to_str()).is_some_and(|x| x.eq_ignore_ascii_case("sqlite"))).collect();
    v.sort();
    v
}

fn name_of(p: &Path) -> String { p.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_else(|| p.display().to_string()) }

/// Libraries named by the options: the shared library first, then the extra folders.
pub fn configured_libraries() -> Vec<Lib> {
    let mut out = vec![];
    if let Some((shared, _)) = crate::report_ops::shared_library() {
        for f in files_of(&shared) { out.push(Lib { tag: "shared".into(), path: f }); }
    }
    for folder in crate::report_ops::library_folders() {
        let multi = folder.is_dir();
        for f in files_of(&folder) {
            let tag = if multi { format!("folder:{}/{}", name_of(&folder), name_of(&f)) } else { format!("folder:{}", name_of(&f)) };
            out.push(Lib { tag, path: f });
        }
    }
    out
}

/// Latest records of a library opened read-only; a missing file or table reads as empty.
pub fn list_readonly(lib: &Path, kind: Option<&str>, query: Option<&str>, limit: usize) -> Result<Vec<Item>> {
    if !lib.is_file() { return Ok(vec![]); }
    let c = Connection::open_with_flags(lib, OpenFlags::SQLITE_OPEN_READ_ONLY).map_err(|x| e("LIBRARY_OPEN", format!("{}: {x}", lib.display())))?;
    let has_table: bool = c.query_row("SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='item')", [], |r| r.get(0)).map_err(|x| e("LIBRARY_OPEN", format!("{}: {x}", lib.display())))?;
    if !has_table { return Ok(vec![]); }
    userlib::query_items(&c, kind, query, limit)
}

fn order(tag: &str) -> usize { if tag == "local" { 0 } else if tag == "shared" { 1 } else { 2 } }

/// Personal library plus the configured shared library and folders, merged by kind and id.
pub fn merged_list(personal: &Path, kind: Option<&str>, query: Option<&str>, limit: usize) -> Result<Value> {
    let mut sources: Vec<(String, PathBuf)> = vec![("local".into(), personal.to_path_buf())];
    sources.extend(configured_libraries().into_iter().map(|l| (l.tag, l.path)));
    merge_sources(&sources, kind, query, limit)
}

/// The merge behind [`merged_list`] for an explicit list of tagged library files (tests, other callers).
pub fn merge_sources(sources: &[(String, PathBuf)], kind: Option<&str>, query: Option<&str>, limit: usize) -> Result<Value> {
    let mut unreadable = vec![];
    let mut groups: std::collections::BTreeMap<(String, String), Vec<Candidate>> = Default::default();
    for (i, (tag, path)) in sources.iter().enumerate() {
        let items = if tag == "local" { userlib::list_limited(path, kind, query, 100_000) } else { list_readonly(path, kind, query, 100_000) };
        match items {
            Ok(items) => for it in items { groups.entry((it.kind.clone(), it.id.clone())).or_default().push((i, tag.clone(), it)); },
            Err(x) => unreadable.push(json!({"library": tag, "path": path, "error": x.message})),
        }
    }
    let mut out: Vec<Value> = vec![];
    for (_, mut cands) in groups {
        cands.sort_by(|a, b| b.2.updated_unix.cmp(&a.2.updated_unix).then(order(&a.1).cmp(&order(&b.1))).then(a.0.cmp(&b.0)));
        let (_, win_tag, win) = cands[0].clone();
        let mut entry = serde_json::to_value(&win).unwrap_or_default();
        let mut tags = vec![win_tag.clone()];
        let mut alternatives = vec![];
        for (_, tag, it) in cands.iter().skip(1) {
            if it.record == win.record { tags.push(tag.clone()); } else { alternatives.push(json!({"source_tag": tag, "rev": it.rev, "updated_unix": it.updated_unix, "record": it.record})); }
        }
        entry["source_tag"] = json!(win_tag);
        entry["sources"] = json!(tags);
        entry["conflict"] = json!(!alternatives.is_empty());
        if !alternatives.is_empty() { entry["alternatives"] = json!(alternatives); }
        out.push(entry);
    }
    out.sort_by(|a, b| b["updated_unix"].as_i64().cmp(&a["updated_unix"].as_i64()).then(a["kind"].as_str().cmp(&b["kind"].as_str())).then(a["id"].as_str().cmp(&b["id"].as_str())));
    let total = out.len();
    out.truncate(limit.clamp(1, 1000));
    Ok(json!({"items": out, "total": total, "conflicts": out.iter().filter(|x| x["conflict"] == json!(true)).count(), "unreadable": unreadable,
        "libraries": sources.iter().map(|(t, p)| json!({"tag": t, "path": p})).collect::<Vec<_>>()}))
}

fn shared_file(shared: &Path) -> PathBuf {
    if shared.extension().is_some_and(|x| x.eq_ignore_ascii_case("sqlite")) { shared.to_path_buf() } else { shared.join("library.sqlite") }
}

/// What the options configure and what can be reached right now.
pub fn status(personal: &Path) -> Result<Value> {
    let shared = crate::report_ops::shared_library().map(|(path, writable)| {
        let files: Vec<Value> = files_of(&path).iter().map(|f| json!({"file": f, "records": list_readonly(f, None, None, 1_000_000).map(|v| v.len()).ok()})).collect();
        json!({"path": path, "writable": writable, "reachable": path.exists(), "libraries": files})
    });
    let folders: Vec<Value> = crate::report_ops::library_folders().iter().map(|f| json!({"path": f, "reachable": f.exists(), "libraries": files_of(f).len()})).collect();
    Ok(json!({"personal": personal, "shared": shared, "folders": folders}))
}

/// Publish the personal record `kind`/`id` to the shared library as a new revision. Needs
/// `shared_library_writable`. Refuses when the shared library holds a different, newer version
/// (conflict) unless `force`.
pub fn publish(personal: &Path, kind: &str, id: &str, force: bool) -> Result<Value> {
    let (shared, writable) = crate::report_ops::shared_library().ok_or_else(|| e("SHARED_NOT_CONFIGURED", "no shared library path is set in the options"))?;
    if !writable { return Err(e("SHARED_READ_ONLY", "the shared library is configured read-only; enable shared_library_writable in the options")); }
    let mine = userlib::get(personal, kind, id)?;
    let file = shared_file(&shared);
    if let Some(theirs) = list_readonly(&file, Some(kind), Some(id), 10_000)?.into_iter().find(|x| x.id == id) {
        if theirs.record == mine.record { return Ok(json!({"published": false, "reason": "the shared library already has this version", "rev": theirs.rev})); }
        if theirs.updated_unix > mine.updated_unix && !force {
            return Err(e("CONFLICT", format!("{kind} '{id}' in the shared library (rev {}) is newer and differs from your copy; use shared_pull to take it, or publish with force", theirs.rev)));
        }
    }
    let it = userlib::put(&file, kind, &mine.record, "published")?;
    // What both sides now hold is the base of the next three-way merge.
    crate::library_merge::record_base(personal, kind, id, &mine.record, "shared", it.rev, it.updated_unix)?;
    Ok(json!({"published": true, "file": file, "rev": it.rev, "forced": force}))
}

/// Copy the winning shared or folder version of a record into the personal library (new revision, source `shared`).
pub fn pull(personal: &Path, kind: &str, id: &str) -> Result<Value> {
    let libs: Vec<(String, PathBuf)> = configured_libraries().into_iter().map(|l| (l.tag, l.path)).collect();
    pull_from(personal, &libs, kind, id)
}

/// [`pull`] over an explicit list of tagged libraries. The pulled version is stored as the base of
/// later three-way merges (`library_merge`).
pub fn pull_from(personal: &Path, libs: &[(String, PathBuf)], kind: &str, id: &str) -> Result<Value> {
    for (tag, path) in libs {
        if let Some(it) = list_readonly(path, Some(kind), Some(id), 10_000)?.into_iter().find(|x| x.id == id) {
            let saved = userlib::put(personal, kind, &it.record, "shared")?;
            crate::library_merge::record_base(personal, kind, id, &it.record, tag, it.rev, it.updated_unix)?;
            return Ok(json!({"pulled_from": tag, "rev": saved.rev, "base_recorded": true}));
        }
    }
    Err(e("NOT_FOUND", format!("{kind} '{id}' is not in a shared or folder library")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn module(id: &str, model: &str) -> Value {
        json!({"id": id, "manufacturer": "Acme", "model": model, "technology": "mono", "cells_in_series": 60, "length_m": 1.7, "width_m": 1.0,
            "v_oc": 38.0, "i_sc": 10.0, "v_mp": 31.0, "i_mp": 9.5, "alpha_sc": 0.0005, "beta_voc": -0.003, "gamma_pmp": -0.0035})
    }

    #[test]
    fn two_folders_merge_with_source_tags_and_flag_conflicts() {
        let dir = std::env::temp_dir().join(format!("sc-shared-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (mine, team) = (dir.join("mine.sqlite"), dir.join("team/library.sqlite"));
        userlib::put(&mine, "module", &module("m-a", "A 400"), "user").unwrap();
        userlib::put(&mine, "module", &module("m-same", "Same 410"), "user").unwrap();
        userlib::put(&team, "module", &module("m-same", "Same 410"), "user").unwrap();
        userlib::put(&team, "module", &module("m-team", "Team 420"), "user").unwrap();
        // A second colleague edited m-a offline: same id, different content, newer.
        userlib::put(&team, "module", &module("m-a", "A 405 revised"), "user").unwrap();
        let c = Connection::open(&team).unwrap();
        c.execute("UPDATE item SET updated_unix = updated_unix + 100 WHERE id='m-a'", []).unwrap();
        drop(c);
        let sources = vec![("local".to_string(), mine.clone()), ("shared".to_string(), team.clone())];
        let r = merge_sources(&sources, Some("module"), None, 100).unwrap();
        let items = r["items"].as_array().unwrap();
        assert_eq!(items.len(), 3, "{r}");
        let by = |id: &str| items.iter().find(|x| x["id"] == id).unwrap();
        assert_eq!(by("m-team")["source_tag"], "shared");
        assert_eq!(by("m-same")["conflict"], false);
        let mut same: Vec<&str> = by("m-same")["sources"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        same.sort();
        assert_eq!(same, ["local", "shared"]);
        let a = by("m-a");
        assert_eq!(a["conflict"], true);
        assert_eq!(a["source_tag"], "shared", "the newer revision wins");
        assert_eq!(a["alternatives"][0]["source_tag"], "local");
        assert_eq!(r["conflicts"], 1);
        // Search words apply across libraries.
        let r = merge_sources(&sources, None, Some("team"), 100).unwrap();
        assert_eq!(r["items"].as_array().unwrap().len(), 1);
        // Equal timestamps: the personal copy wins the tie.
        let c = Connection::open(&team).unwrap();
        c.execute("UPDATE item SET updated_unix = (SELECT updated_unix FROM item WHERE id='m-a' LIMIT 1) WHERE id='m-a'", []).unwrap();
        c.execute("UPDATE item SET updated_unix = 5", []).unwrap();
        drop(c);
        let c = Connection::open(&mine).unwrap();
        c.execute("UPDATE item SET updated_unix = 5", []).unwrap();
        drop(c);
        let r = merge_sources(&sources, Some("module"), None, 100).unwrap();
        assert_eq!(r["items"].as_array().unwrap().iter().find(|x| x["id"] == "m-a").unwrap()["source_tag"], "local");
        // A missing library is skipped, not an error.
        let r = merge_sources(&[("local".to_string(), mine.clone()), ("shared".to_string(), dir.join("nowhere.sqlite"))], None, None, 10).unwrap();
        assert_eq!(r["items"].as_array().unwrap().len(), 2);
        // Pulling records the base for the three-way merge.
        let pulled = pull_from(&mine, &[("shared".to_string(), team.clone())], "module", "m-team").unwrap();
        assert_eq!(pulled["base_recorded"], true);
        assert!(crate::library_merge::base_of(&mine, "module", "m-team").unwrap().is_some());
        std::fs::remove_dir_all(&dir).ok();
    }
}
