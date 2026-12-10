// SPDX-License-Identifier: GPL-3.0-or-later
//! Autosave and crash recovery (PRJ-007).
//!
//! Every edit is already a durable SQLite transaction (`solarcraft_store`), so a project file always
//! opens at its last committed state; there is no unsaved buffer to lose. This module adds what a
//! user expects to see around that guarantee:
//!
//! * a **session marker** per open project (`session_open` / `session_close`) in the configuration
//!   folder. A marker whose process is gone means the previous run ended without closing the project
//!   (crash, power loss, kill);
//! * **autosave snapshots**: every `autosave_interval_s` (options, 0 = off) the shell calls
//!   `autosave_tick`; when the project changed since the last snapshot a consistent copy is written
//!   (`VACUUM INTO`) and only the newest `MAX_SNAPSHOTS` are kept. Snapshots let a user go back to an
//!   earlier state than the last commit, for example after an unwanted bulk edit;
//! * `recovery_list` reports the unclean sessions with the last committed change, an integrity
//!   verdict and the available snapshots; `recovery_restore` confirms the committed state or writes a
//!   chosen snapshot to a new file, and `recovery_discard` dismisses an entry.
//!
//! A clean close removes the marker and the project's snapshots (the file itself is the truth).
use crate::projects_ops::config_dir;
use crate::{e, Result};
use serde_json::{json, Value};
use solarcraft_store::{sha256_hex, Store};
use std::path::{Path, PathBuf};

pub const MAX_SNAPSHOTS: usize = 5;

fn now() -> i64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) }
fn sessions_dir() -> PathBuf { config_dir().join("sessions") }
fn autosave_dir() -> PathBuf { config_dir().join("autosave") }

fn canon(p: &Path) -> PathBuf { p.canonicalize().unwrap_or_else(|_| p.to_path_buf()) }
fn project_key(p: &Path) -> String { sha256_hex(canon(p).to_string_lossy().as_bytes())[..16].to_string() }
fn read(p: &Path) -> Option<Value> { std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str(&t).ok()) }
fn write(p: &Path, v: &Value) -> Result<()> {
    if let Some(d) = p.parent() { std::fs::create_dir_all(d).map_err(|x| e("FILE_WRITE", format!("{}: {x}", d.display())))?; }
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(v).unwrap_or_default()).map_err(|x| e("FILE_WRITE", format!("{}: {x}", tmp.display())))?;
    std::fs::rename(&tmp, p).map_err(|x| e("FILE_WRITE", format!("{}: {x}", p.display())))
}

/// Whether process `pid` still exists. Where `/proc` is not available the heartbeat decides instead.
fn pid_alive(pid: u32) -> Option<bool> {
    if pid == std::process::id() { return Some(true); }
    if Path::new("/proc/self").exists() { return Some(Path::new(&format!("/proc/{pid}")).exists()); }
    None
}

fn session_alive(marker: &Value, stale_after_s: i64) -> bool {
    let pid = marker["pid"].as_u64().unwrap_or(0) as u32;
    let fresh = now() - marker["heartbeat_unix"].as_i64().unwrap_or(0) <= stale_after_s;
    pid_alive(pid).unwrap_or(fresh)
}

fn last_change(project: &Path) -> Value {
    match Store::open(project).and_then(|s| s.history(1)) {
        Ok(h) => h.first().map_or(Value::Null, |c| json!({"seq": c.seq, "op": c.op, "at_unix": c.at_unix})),
        Err(_) => Value::Null,
    }
}

/// Note that `project` is open. Returns the session id and the autosave interval from the options.
pub fn session_open(project: &Path) -> Result<Value> {
    if !project.is_file() { return Err(e("PROJECT_OPEN", format!("{} does not exist", project.display()))); }
    let pid = std::process::id();
    let path = canon(project);
    let id = sha256_hex(format!("{}|{pid}", path.display()).as_bytes())[..16].to_string();
    write(&sessions_dir().join(format!("{id}.json")), &json!({"session": id, "project": path, "pid": pid, "started_unix": now(), "heartbeat_unix": now()}))?;
    Ok(json!({"session": id, "autosave_interval_s": crate::report_ops::autosave_interval_s()}))
}

/// The project was closed normally: forget the session and its snapshots.
pub fn session_close(session: &str) -> Result<Value> {
    let f = marker_file(session)?;
    if let Some(m) = read(&f) { if let Some(p) = m["project"].as_str() { remove_snapshots(Path::new(p)); } }
    let _ = std::fs::remove_file(&f);
    Ok(json!({"closed": true}))
}

fn marker_file(session: &str) -> Result<PathBuf> {
    if session.is_empty() || !session.chars().all(|c| c.is_ascii_hexdigit()) { return Err(e("INVALID_ARGUMENT", "session must be an id returned by autosave_session_open")); }
    Ok(sessions_dir().join(format!("{session}.json")))
}

fn snapshot_dir(project: &Path) -> PathBuf { autosave_dir().join(project_key(project)) }
fn remove_snapshots(project: &Path) { let _ = std::fs::remove_dir_all(snapshot_dir(project)); }

fn snapshots(project: &Path) -> Vec<Value> {
    let mut v: Vec<Value> = std::fs::read_dir(snapshot_dir(project)).into_iter().flatten().flatten()
        .filter(|d| d.path().extension().is_some_and(|x| x == "json"))
        .filter_map(|d| read(&d.path()))
        .filter(|m| m["file"].as_str().is_some_and(|f| Path::new(f).is_file())).collect();
    v.sort_by(|a, b| b["at_unix"].as_i64().cmp(&a["at_unix"].as_i64()).then(b["seq"].as_i64().cmp(&a["seq"].as_i64())));
    v
}

/// Heartbeat and, when the interval has passed and the project changed, an autosave snapshot.
/// `force` snapshots regardless of the interval (still skipping an unchanged project).
pub fn tick(session: &str, force: bool) -> Result<Value> {
    let f = marker_file(session)?;
    let mut marker = read(&f).ok_or_else(|| e("NOT_FOUND", "unknown autosave session"))?;
    marker["heartbeat_unix"] = json!(now());
    let project = PathBuf::from(marker["project"].as_str().unwrap_or(""));
    let interval = crate::report_ops::autosave_interval_s() as i64;
    let due = force || (interval > 0 && now() - marker["last_snapshot_unix"].as_i64().unwrap_or(0) >= interval);
    let mut taken = Value::Null;
    if due {
        let store = Store::open(&project).map_err(|x| e("PROJECT_OPEN", x))?;
        let change = store.history(1).map_err(|x| e("PROJECT_LOAD", x))?.into_iter().next();
        let seq = change.as_ref().map_or(0, |c| c.seq);
        let unchanged = snapshots(&project).first().is_some_and(|s| s["seq"].as_i64() == Some(seq));
        marker["last_snapshot_unix"] = json!(now());
        if !unchanged {
            let dir = snapshot_dir(&project);
            std::fs::create_dir_all(&dir).map_err(|x| e("FILE_WRITE", format!("{}: {x}", dir.display())))?;
            let at = now();
            let file = dir.join(format!("{at}-{seq}.solarcraft"));
            let _ = std::fs::remove_file(&file);
            store.export_copy(&file).map_err(|x| e("EXPORT", x))?;
            let meta = json!({"id": format!("{at}-{seq}"), "file": file, "at_unix": at, "seq": seq, "last_op": change.map(|c| c.op), "project": project});
            write(&dir.join(format!("{at}-{seq}.json")), &meta)?;
            taken = meta;
            // Keep the newest few.
            for old in snapshots(&project).into_iter().skip(MAX_SNAPSHOTS) {
                if let Some(f) = old["file"].as_str() { let _ = std::fs::remove_file(f); let _ = std::fs::remove_file(Path::new(f).with_extension("json")); }
            }
        }
    }
    write(&f, &marker)?;
    Ok(json!({"snapshot": taken, "interval_s": interval, "snapshots": snapshots(&project).len()}))
}

/// Unclean sessions: projects that were open when SolarCraft last stopped abnormally.
/// `stale_after_s` (default 180) is how old a heartbeat may be before a session on a platform
/// without process lookup counts as gone.
pub fn recovery_list(stale_after_s: Option<i64>) -> Result<Value> {
    let stale = stale_after_s.unwrap_or(180).max(1);
    let mut out = vec![];
    for d in std::fs::read_dir(sessions_dir()).into_iter().flatten().flatten() {
        let Some(m) = read(&d.path()) else { continue };
        if session_alive(&m, stale) { continue; }
        let project = PathBuf::from(m["project"].as_str().unwrap_or(""));
        let exists = project.is_file();
        let (integrity, schema_ok) = if exists {
            match Store::open(&project) {
                Ok(s) => (s.integrity_check().map(|_| "ok".to_string()).unwrap_or_else(|x| x.to_string()), s.load().is_ok()),
                Err(x) => (x.to_string(), false),
            }
        } else { ("file missing".into(), false) };
        out.push(json!({"session": m["session"], "project": project, "exists": exists, "started_unix": m["started_unix"], "last_seen_unix": m["heartbeat_unix"],
            "last_change": if exists { last_change(&project) } else { Value::Null }, "integrity": integrity, "opens": schema_ok, "snapshots": snapshots(&project)}));
    }
    out.sort_by(|a, b| b["last_seen_unix"].as_i64().cmp(&a["last_seen_unix"].as_i64()));
    Ok(json!({"recoverable": out}))
}

/// Resolve one unclean session. Without `snapshot` the project file is confirmed as it is (its last
/// committed state, checked for integrity). With a snapshot id the snapshot is written to `dest`
/// (default: next to the project, named "... (recovered)") and the project file stays untouched.
pub fn recovery_restore(session: &str, snapshot: Option<&str>, dest: Option<&Path>, overwrite: bool) -> Result<Value> {
    let f = marker_file(session)?;
    let m = read(&f).ok_or_else(|| e("NOT_FOUND", "no such recoverable session"))?;
    let project = PathBuf::from(m["project"].as_str().unwrap_or(""));
    let result = match snapshot {
        None => {
            if !project.is_file() { return Err(e("PROJECT_OPEN", format!("{} no longer exists; restore a snapshot instead", project.display()))); }
            let s = Store::open(&project).map_err(|x| e("PROJECT_OPEN", x))?;
            s.integrity_check().map_err(|x| e("PROJECT_CORRUPT", x))?;
            s.load().map_err(|x| e("PROJECT_LOAD", x))?;
            json!({"restored": "committed", "project": project, "last_change": last_change(&project)})
        }
        Some(id) => {
            let snap = snapshots(&project).into_iter().find(|s| s["id"].as_str() == Some(id)).ok_or_else(|| e("NOT_FOUND", format!("no snapshot '{id}' for this project")))?;
            let dest = dest.map(Path::to_path_buf).unwrap_or_else(|| {
                let stem = project.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_else(|| "project".into());
                project.with_file_name(format!("{stem} (recovered).solarcraft"))
            });
            let r = crate::projects_ops::restore_backup(Path::new(snap["file"].as_str().unwrap_or("")), &dest, overwrite)?;
            json!({"restored": "snapshot", "snapshot": id, "file": dest, "check": r})
        }
    };
    remove_snapshots(&project);
    let _ = std::fs::remove_file(&f);
    Ok(result)
}

/// Dismiss an unclean session without restoring anything.
pub fn recovery_discard(session: &str) -> Result<Value> {
    let f = marker_file(session)?;
    if let Some(m) = read(&f) { if let Some(p) = m["project"].as_str() { remove_snapshots(Path::new(p)); } }
    let existed = std::fs::remove_file(&f).is_ok();
    Ok(json!({"discarded": existed}))
}
